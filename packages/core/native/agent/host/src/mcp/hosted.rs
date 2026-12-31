//! Servers that client applications run themselves, reached over a WebSocket they open to this service.
//! Behaves as `attach` in `packages/core/src/mcp/index.ts`.
use super::{
    Servers, Tool,
    ask::Desk,
    client::{self, Client, End, Kind, Protocol},
    tool,
};
use crate::{
    Failure, Reply, Shared, events::Feed, failure, invalid, shell::locked, terminal, unavailable,
};
use arccode_server::conversation::id;
use axum::{
    extract::{
        Query, Request, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode},
    response::Response,
};
use rmcp::{
    RoleClient,
    service::{RxJsonRpcMessage, TxJsonRpcMessage},
    transport::Transport,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Error, ErrorKind},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    sync::{Notify, mpsc, watch},
    time::timeout,
};

pub const PATH: &str = "/api/experimental/client-mcp";
const GREETING: Duration = Duration::from_secs(30);
/// A stalled client keeps the tools it listed before.
const REFRESH: Duration = Duration::from_secs(5);
/// Its tools can wait for the user.
pub const EXECUTION: Duration = Duration::from_secs(10 * 60);
/// Screenshots are large.
const FRAME: usize = 64 * 1024 * 1024;
const TICKET: Duration = Duration::from_secs(terminal::TTL);

struct Entry {
    client: Arc<Client>,
    tools: Mutex<Arc<Vec<Tool>>>,
    /// Rings when it serves its name again, as it may have changed meanwhile.
    turn: Notify,
}

/// The servers of a folder that clients run. They stay when the folder is read again.
pub struct Clients {
    /// The last one to come serves the name until it leaves.
    names: Mutex<BTreeMap<String, Vec<Arc<Entry>>>>,
    tickets: Mutex<BTreeMap<String, (String, Instant)>>,
    closing: watch::Sender<bool>,
}

impl Default for Clients {
    fn default() -> Self {
        Self {
            names: Mutex::default(),
            tickets: Mutex::default(),
            closing: watch::Sender::new(false),
        }
    }
}

/// What the client running a server offers.
pub struct Offered {
    pub server: String,
    pub tools: Arc<Vec<Tool>>,
    pub instructions: Option<String>,
}

impl Clients {
    /// Ends the connections of a folder that is closed.
    pub fn close(&self) {
        self.closing.send_replace(true);
    }

    fn last(&self, name: &str) -> Option<Arc<Entry>> {
        locked(&self.names).get(name)?.last().cloned()
    }

    pub fn offered(&self) -> Vec<Offered> {
        let names = locked(&self.names);
        let last = names.iter().filter_map(|(name, stack)| {
            let entry = stack.last()?;
            Some(Offered {
                server: name.clone(),
                tools: locked(&entry.tools).clone(),
                instructions: entry.client.instructions.clone(),
            })
        });
        last.collect()
    }

    /// Who runs a tool. A client owns those it lists, and its whole name when no configured server
    /// has it.
    pub fn owner(&self, server: &str, tool: &str, configured: bool) -> Option<Arc<Client>> {
        let entry = self.last(server)?;
        let lists = locked(&entry.tools).iter().any(|own| own.own == tool);
        (lists || !configured).then(|| entry.client.clone())
    }
}

/// Serves a name until it is dropped.
struct Held<'a> {
    clients: &'a Clients,
    feed: &'a Feed,
    name: &'a str,
    entry: Arc<Entry>,
}

impl<'a> Held<'a> {
    fn new(clients: &'a Clients, feed: &'a Feed, name: &'a str, entry: Arc<Entry>) -> Self {
        let mut names = locked(&clients.names);
        names.entry(name.into()).or_default().push(entry.clone());
        drop(names);
        let held = Self {
            clients,
            feed,
            name,
            entry,
        };
        held.tell();
        held
    }

    fn tell(&self) {
        // Nobody asks again for the tools of a service that stops.
        if !*self.feed.stop.borrow() {
            self.feed
                .send("mcp.tools.changed", &json!({"server":self.name}));
        }
    }

    fn serves(&self) -> bool {
        let last = self.clients.last(self.name);
        last.is_some_and(|last| Arc::ptr_eq(&last, &self.entry))
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let served = self.serves();
        let mut names = locked(&self.clients.names);
        let Some(stack) = names.get_mut(self.name) else {
            return;
        };
        stack.retain(|entry| !Arc::ptr_eq(entry, &self.entry));
        let next = stack.last().cloned();
        if next.is_none() {
            names.remove(self.name);
        }
        drop(names);
        if served {
            self.tell();
            if let Some(next) = next {
                next.turn.notify_one();
            }
        }
    }
}

/// Messages of the protocol, one for each frame.
struct Wire {
    out: mpsc::UnboundedSender<String>,
    frames: mpsc::UnboundedReceiver<String>,
}

impl Transport<RoleClient> for Wire {
    type Error = Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<(), Error>> + Send + 'static {
        let text = serde_json::to_string(&item).map_err(Error::from);
        let sent = text.and_then(|text| {
            let sent = self.out.send(text);
            sent.map_err(|_| Error::from(ErrorKind::BrokenPipe))
        });
        std::future::ready(sent)
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
        loop {
            // What is not a message is skipped.
            if let Ok(message) = serde_json::from_str(&self.frames.recv().await?) {
                return Some(message);
            }
        }
    }

    async fn close(&mut self) -> Result<(), Error> {
        self.frames.close();
        Ok(())
    }
}

/// Carries frames until the client leaves.
async fn carry(
    socket: &mut WebSocket,
    frames: &mpsc::UnboundedSender<String>,
    out: &mut mpsc::UnboundedReceiver<String>,
) {
    loop {
        tokio::select! {
            Some(text) = out.recv() => {
                if socket.send(Message::Text(text.into())).await.is_err() {
                    return;
                }
            }
            frame = socket.recv() => {
                let text = match frame {
                    Some(Ok(Message::Text(text))) => text.to_string(),
                    Some(Ok(Message::Binary(bytes))) => String::from_utf8_lossy(&bytes).into(),
                    Some(Err(_)) | None => return,
                    // The next read answers a goodbye, and ends.
                    Some(Ok(_)) => continue,
                };
                let _ = frames.send(text);
            }
        }
    }
}

/// Serves the client's tools for as long as this runs. It only returns when they cannot be.
async fn attach(
    clients: &Clients,
    feed: &Feed,
    name: &str,
    desk: Desk,
    wire: Wire,
    ended: watch::Receiver<Option<End>>,
) -> Result<(), String> {
    let greeting = async {
        let (mode, _) = client::lifecycle(Protocol::Legacy);
        let (service, changed, changes) = client::serve(wire, Arc::new(desk), mode).await?;
        let client = client::adopt(&service, changed, ended, None)?;
        let listed = client.tools(GREETING).await?;
        Ok::<_, String>((service, client, changes, listed))
    };
    let late = |_| "It did not answer in time".to_owned();
    let (_service, client, mut changes, listed) =
        timeout(GREETING, greeting).await.map_err(late)??;
    let offered = |listed: &[Value]| {
        let tools = listed.iter().filter_map(|item| tool(name, item));
        Arc::new(tools.collect::<Vec<_>>())
    };
    let entry = Arc::new(Entry {
        client: Arc::new(client),
        tools: Mutex::new(offered(&listed)),
        turn: Notify::new(),
    });
    let held = Held::new(clients, feed, name, entry.clone());
    loop {
        tokio::select! {
            kind = changes.recv() => match kind {
                Some(Kind::Tools) => {}
                Some(_) => continue,
                None => return Err("The connection ended".into()),
            },
            () = entry.turn.notified() => {}
        }
        while changes.try_recv().is_ok() {}
        // Another one serves the name. This one is asked again when its turn comes.
        if !held.serves() {
            continue;
        }
        if let Ok(listed) = entry.client.tools(REFRESH).await {
            *locked(&entry.tools) = offered(&listed);
            held.tell();
        }
    }
}

async fn run(servers: Arc<Servers>, name: String, mut socket: WebSocket) {
    let (feed, clients) = (&servers.feed, &servers.clients);
    let (mut stop, mut closing) = (feed.stop.subscribe(), clients.closing.subscribe());
    let (out, mut waiting) = mpsc::unbounded_channel();
    let (deliver, frames) = mpsc::unbounded_channel();
    let (over, ended) = watch::channel(None);
    let desk = Desk::new(name.clone(), servers.root(), servers.forms.clone());
    let wire = Wire { out, frames };
    let (code, reason) = tokio::select! {
        () = carry(&mut socket, &deliver, &mut waiting) => {
            // Calls under way say so.
            over.send_replace(Some(End { reason: "the client left".into(), login: false }));
            return;
        }
        failed = attach(clients, feed, &name, desk, wire, ended) => {
            let reason = failed.err().unwrap_or_default();
            eprintln!("ArcCode could not use the MCP server of client {name}: {reason}");
            (1011, "attach failed")
        }
        _ = stop.wait_for(|stop| *stop) => (1012, "location shut down"),
        _ = closing.wait_for(|closing| *closing) => (1012, "location shut down"),
    };
    crate::persistent::goodbye(&mut socket, code, reason).await;
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Named {
    #[serde(rename = "location[directory]")]
    directory: Option<PathBuf>,
    name: String,
    ticket: Option<String>,
}

impl Named {
    async fn servers(&self, host: &Shared) -> Result<(Shared, Arc<Servers>), Failure> {
        let own = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
        if self.name.is_empty() || !self.name.bytes().all(own) {
            return Err(invalid());
        }
        let host = host.at(self.directory.as_deref()).await?;
        let servers = host.mcp.clone().ok_or_else(invalid)?;
        if servers.direct.is_some() {
            return Err(invalid());
        }
        Ok((host, servers))
    }
}

/// A ticket for browsers, which cannot send the password with a WebSocket.
pub async fn token(
    State(host): State<Shared>,
    Query(named): Query<Named>,
    headers: HeaderMap,
) -> Reply {
    if headers
        .get("x-opencode-ticket")
        .is_none_or(|own| own != "1")
    {
        let text = "Invalid client MCP connect token request";
        return Err(failure(StatusCode::FORBIDDEN, "ForbiddenError", text));
    }
    let (host, servers) = named.servers(&host).await?;
    let ticket = id("ticket").map_err(|_| unavailable())?;
    let mut tickets = locked(&servers.clients.tickets);
    let now = Instant::now();
    tickets.retain(|_, (_, until)| *until > now);
    if tickets.len() >= 256 {
        return Err(unavailable());
    }
    tickets.insert(ticket.clone(), (named.name, now + TICKET));
    let life = TICKET.as_secs();
    terminal::reply(&host, json!({"ticket":ticket,"expires_in":life}))
}

/// Whether a request brings a ticket that lets it in, or nothing when it brings none.
pub fn admitted(host: &Shared, request: &Request) -> Option<bool> {
    if request.method() != axum::http::Method::GET || request.uri().path() != PATH {
        return None;
    }
    let Query(named) = Query::<Named>::try_from_uri(request.uri()).ok()?;
    let ticket = named.ticket?;
    // Nothing is opened for someone who has not shown who they are.
    let host = host.opened(named.directory.as_deref());
    let servers = host.and_then(|host| host.mcp.clone());
    let taken = servers.and_then(|servers| locked(&servers.clients.tickets).remove(&ticket));
    Some(taken.is_some_and(|(name, until)| name == named.name && until > Instant::now()))
}

pub async fn connect(
    State(host): State<Shared>,
    Query(named): Query<Named>,
    socket: WebSocketUpgrade,
) -> Result<Response, Failure> {
    let (_, servers) = named.servers(&host).await?;
    let socket = socket.max_message_size(FRAME).max_frame_size(FRAME);
    Ok(socket.on_upgrade(move |socket| run(servers, named.name, socket)))
}
