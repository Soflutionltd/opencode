//! The terminals of the conversations. They run in a program of their own, so they outlast the clients
//! and a restart of this service. Behaves as `packages/core/src/persistent-pty`.
mod daemon;

use super::{
    Failure, Reply, Shared, failure, invalid,
    shell::{locked, now},
    terminal::TTL,
    unavailable,
};
use arccode_server::conversation::id;
use axum::{
    Json,
    extract::{
        Path, Query, Request, State,
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode},
    response::Response,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use daemon::{Attachment, Daemon, Event, Handoff, Kind, Trouble};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    num::NonZeroU16,
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

const PREFIX: &str = "pty_persistent_";
const ROUTE: &str = "/api/experimental/persistent-pty/";
/// How long a prepared handoff is given again to who asks.
const PREPARED: u64 = 120_000;
/// A proxy drops a connection that carries nothing for a minute.
const KEEPALIVE: Duration = Duration::from_secs(20);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Launch {
    /// The `opencode-pty` program.
    executable: PathBuf,
    /// Where the running ones write themselves down, `pty` of the data folder otherwise.
    directory: Option<PathBuf>,
    /// What the service before this one answered to `handoff`.
    handoff: Option<Handoff>,
}

pub struct Terminals {
    daemon: Daemon,
    /// The terminal each conversation used last. Watching one does not count.
    current: Mutex<BTreeMap<String, String>>,
    tickets: Mutex<BTreeMap<String, (String, Instant)>>,
    /// The last handoff, and until when it is given again.
    prepared: tokio::sync::Mutex<Option<(Option<Handoff>, u64)>>,
}

impl From<Trouble> for Failure {
    fn from(failed: Trouble) -> Self {
        let tag = "ServiceUnavailableError";
        let mut refused = failure(StatusCode::SERVICE_UNAVAILABLE, tag, &failed.message);
        refused.1["service"] = json!("opencode-pty");
        refused
    }
}

fn missing(key: &str) -> Failure {
    let text = format!("PTY session not found: {key}");
    let mut failed = failure(StatusCode::NOT_FOUND, "PtyNotFoundError", &text);
    failed.1["ptyID"] = json!(key);
    failed
}

fn number(key: &str) -> Result<u64, Failure> {
    let own = key
        .strip_prefix(PREFIX)
        .and_then(|own| own.parse::<u64>().ok());
    own.filter(|own| *own > 0).ok_or_else(|| missing(key))
}

fn info(process: &Value) -> Value {
    let (command, terminal) = (&process["command"], &process["pty"]);
    let lifecycle = &process["lifecycle"];
    let args = command.as_array().and_then(|own| own.get(1..));
    let running = lifecycle["status"] == "running";
    let mut info = json!({
        "id":format!("{PREFIX}{}", process["id"]),"title":terminal["title"],
        "command":command[0].as_str().unwrap_or_default(),"args":args.unwrap_or_default(),
        "cwd":process["cwd"],"status":if running {"running"} else {"exited"},
        "pid":process["pid"].as_u64().unwrap_or_default(),"sessionID":process["group_id"],
        "userTitle":terminal["user_title"],"foregroundProcess":terminal["foreground_process"],
        "size":{"cols":terminal["cols"],"rows":terminal["rows"]},
        "output":{"head":process["output_head"],"tail":process["output_tail"]}});
    if let Some(code) = lifecycle["exit_code"].as_i64() {
        info["exitCode"] = json!(code);
    }
    info
}

fn done(reply: &Value) -> Result<(), Failure> {
    if reply["type"] != "ok" {
        return Err(Trouble::unexpected(reply).into());
    }
    Ok(())
}

/// The part of a reply that is there when it is of the kind asked for.
fn part<'a>(reply: &'a Value, kind: &str, name: &str) -> Result<&'a Value, Failure> {
    if reply["type"] != kind {
        return Err(Trouble::unexpected(reply).into());
    }
    Ok(&reply[name])
}

impl Terminals {
    pub async fn open(launch: Launch, data: &std::path::Path) -> Result<Self, &'static str> {
        let root = launch.directory.unwrap_or_else(|| data.join("pty"));
        if !launch.executable.is_absolute() || !root.is_absolute() {
            return Err("terminals");
        }
        let daemon = Daemon::new(launch.executable, root).map_err(|_| "terminals")?;
        if let Some(handoff) = launch.handoff
            && let Err(failed) = daemon.inherit(&handoff, now()).await
        {
            eprintln!("ArcCode starts its terminals afresh: {}", failed.message);
        }
        Ok(Self {
            daemon,
            current: Mutex::default(),
            tickets: Mutex::default(),
            prepared: Default::default(),
        })
    }

    async fn list(&self, sid: &str) -> Result<Vec<Value>, Failure> {
        let asked = json!({"op":"list","mode":"pty"});
        let Some(reply) = self.daemon.running(&asked).await? else {
            return Ok(vec![]);
        };
        let processes = part(&reply, "processes", "processes")?.as_array();
        let own = processes.into_iter().flatten();
        Ok(own
            .filter(|process| process["group_id"] == sid)
            .map(info)
            .collect())
    }

    async fn get(&self, key: &str) -> Result<Value, Failure> {
        let asked = json!({"op":"get","id":number(key)?});
        let reply = match self.daemon.running(&asked).await {
            // It only refuses a number it does not know.
            Err(failed) if failed.kind == Kind::Request => None,
            reply => reply?,
        };
        let reply = reply.ok_or_else(|| missing(key))?;
        let process = part(&reply, "process", "process")?;
        if process["mode"] != "pty" {
            return Err(missing(key));
        }
        Ok(info(process))
    }

    /// Something the user does in a terminal, which becomes the one its conversation uses.
    async fn command(&self, key: &str, mut request: Value) -> Result<(), Failure> {
        let terminal = self.get(key).await?;
        request["id"] = json!(number(key)?);
        done(&self.daemon.request(&request, false).await?)?;
        self.select(&terminal);
        Ok(())
    }

    fn select(&self, terminal: &Value) {
        if let (Some(sid), Some(key)) = (terminal["sessionID"].as_str(), terminal["id"].as_str()) {
            locked(&self.current).insert(sid.into(), key.into());
        }
    }

    async fn remove(&self, host: &Shared, key: &str) -> Result<(), Failure> {
        let terminal = self.get(key).await?;
        let asked = json!({"op":"terminate","id":number(key)?});
        done(&self.daemon.request(&asked, false).await?)?;
        let sid = terminal["sessionID"].as_str().unwrap_or_default();
        let mut current = locked(&self.current);
        if current.get(sid).is_some_and(|own| own == key) {
            current.remove(sid);
        }
        drop(current);
        let gone = json!({"sessionID":sid,"ptyID":key});
        host.feed.send("persistent-pty.removed", &gone);
        Ok(())
    }

    /// Ends the terminals of a conversation that is deleted.
    pub async fn leave(&self, host: &Shared, sid: &str) {
        let terminals = self.list(sid).await.unwrap_or_else(|failed| {
            eprintln!(
                "ArcCode kept the terminals of {sid}: {}",
                failed.1["message"]
            );
            vec![]
        });
        for terminal in terminals {
            let key = terminal["id"].as_str().unwrap_or_default();
            if let Err(Failure(status, reason)) = self.remove(host, key).await
                && status != StatusCode::NOT_FOUND
            {
                eprintln!("ArcCode kept the terminal {key}: {}", reason["message"]);
            }
        }
        locked(&self.current).remove(sid);
    }
}

impl super::Host {
    fn persistent(&self) -> Result<&Terminals, Failure> {
        self.persistent.as_deref().ok_or_else(|| {
            let text = "This service was started without terminals";
            Trouble::new(Kind::Spawn, text).into()
        })
    }
}

fn answer(data: Value) -> Reply {
    Ok(Json(json!({"data":data})))
}

/// Conversations are named without being looked for, as the main server does.
fn conversation(sid: &str) -> Result<(), Failure> {
    sid.starts_with("ses").then_some(()).ok_or_else(invalid)
}

pub async fn list(State(host): State<Shared>, Path(sid): Path<String>) -> Reply {
    conversation(&sid)?;
    answer(host.persistent()?.list(&sid).await?.into())
}

#[derive(Deserialize)]
struct Size {
    cols: NonZeroU16,
    rows: NonZeroU16,
}

#[derive(Deserialize)]
pub struct Create {
    command: Option<String>,
    args: Vec<String>,
    cwd: Option<PathBuf>,
    title: String,
    env: BTreeMap<String, String>,
    size: Option<Size>,
}

/// The shell of new terminals: the one of the configuration, else of the user, else of the system.
async fn usual(host: &Shared, sid: &str) -> PathBuf {
    let owner = host.owner(sid).await;
    let configured = owner.as_ref().unwrap_or(host).setup.shell.clone();
    let asked = configured.or_else(|| std::env::var("SHELL").ok());
    let places = std::env::var_os("PATH").unwrap_or_default();
    let found = asked.filter(|own| !own.is_empty()).and_then(|own| {
        let named = PathBuf::from(own);
        if named.is_absolute() {
            return Some(named).filter(|file| file.is_file());
        }
        let mut places = std::env::split_paths(&places);
        places.find_map(|place| Some(place.join(&named)).filter(|file| file.is_file()))
    });
    let system = if cfg!(target_os = "macos") {
        "/bin/zsh"
    } else {
        "/bin/sh"
    };
    found.unwrap_or_else(|| system.into())
}

pub async fn create(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Create>,
) -> Reply {
    conversation(&sid)?;
    let terminals = host.persistent()?;
    let cwd = PathBuf::from("/").join(input.cwd.unwrap_or_default());
    // It would quietly open the home folder instead.
    if !tokio::fs::metadata(&cwd)
        .await
        .is_ok_and(|found| found.is_dir())
    {
        let text = format!("cwd is not a directory: {}", cwd.display());
        let mut wrong = failure(StatusCode::BAD_REQUEST, "InvalidRequestError", &text);
        wrong.1["kind"] = json!("invalid_cwd");
        wrong.1["field"] = json!("cwd");
        return Err(wrong);
    }
    let program = match input.command {
        Some(own) => own.into(),
        None => usual(&host, &sid).await,
    };
    let (cols, rows) = input
        .size
        .map_or((80, 24), |size| (size.cols.get(), size.rows.get()));
    let asked = json!({"op":"create_pty","program":program,"args":input.args,"cwd":cwd,
        "title":input.title,"group_id":sid,"env":input.env,"cols":cols,"rows":rows});
    let reply = terminals.daemon.request(&asked, true).await?;
    let terminal = info(part(&reply, "created", "process")?);
    let added = json!({"sessionID":sid,"terminal":terminal});
    host.feed.send("persistent-pty.added", &added);
    answer(terminal)
}

#[derive(Deserialize)]
pub struct Rows {
    lines: Option<NonZeroU16>,
}

/// The last rows of the terminal the conversation used last.
pub async fn read(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Query(rows): Query<Rows>,
) -> Reply {
    conversation(&sid)?;
    let terminals = host.persistent()?;
    let current = locked(&terminals.current).get(&sid).cloned();
    let Some(key) = current else {
        return answer(Value::Null);
    };
    match terminals.get(&key).await {
        Ok(_) => {}
        Err(Failure(StatusCode::NOT_FOUND, _)) => {
            locked(&terminals.current).remove(&sid);
            return answer(Value::Null);
        }
        Err(failed) => return Err(failed),
    }
    let mut asked = json!({"op":"read_rows","id":number(&key)?});
    if let Some(lines) = rows.lines {
        asked["rows"] = json!(lines);
    }
    let reply = terminals.daemon.request(&asked, false).await?;
    let lines = part(&reply, "rows", "lines")?.as_array();
    let lines = lines.into_iter().flatten().filter_map(Value::as_str);
    let text = lines.collect::<Vec<_>>().join("\n");
    let about = info(&reply["process"]);
    answer(
        json!({"ptyID":about["id"],"title":about["title"],"cwd":about["cwd"],
        "foregroundProcess":about["foregroundProcess"],
        "screen":{"text":text,"cols":about["size"]["cols"],"rows":about["size"]["rows"],
            "cursor":{"x":reply["cursor_x"],"y":reply["cursor_y"]}}}),
    )
}

pub async fn get(State(host): State<Shared>, Path(key): Path<String>) -> Reply {
    answer(host.persistent()?.get(&key).await?)
}

fn given<'de, D: Deserializer<'de>>(source: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(source).map(Some)
}

#[derive(Deserialize)]
pub struct Update {
    #[serde(rename = "attachmentID")]
    attachment: Option<String>,
    size: Option<Size>,
    /// Nothing gives back the title of the shell.
    #[serde(default, deserialize_with = "given")]
    title: Option<Option<String>>,
}

pub async fn update(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Json(input): Json<Update>,
) -> Reply {
    let terminals = host.persistent()?;
    if let Some(Size { cols, rows }) = input.size {
        let asked = json!({"op":"resize","attachment_id":input.attachment,"cols":cols,"rows":rows});
        terminals.command(&key, asked).await?;
    }
    let Some(title) = input.title else {
        return answer(terminals.get(&key).await?);
    };
    terminals.get(&key).await?;
    let asked = json!({"op":"rename","id":number(&key)?,"title":title});
    done(&terminals.daemon.request(&asked, false).await?)?;
    let terminal = terminals.get(&key).await?;
    let changed = json!({"sessionID":terminal["sessionID"],"terminal":terminal});
    host.feed.send("persistent-pty.updated", &changed);
    answer(terminal)
}

pub async fn snapshot(State(host): State<Shared>, Path(key): Path<String>) -> Reply {
    let terminals = host.persistent()?;
    terminals.get(&key).await?;
    let asked = json!({"op":"snapshot","id":number(&key)?});
    let reply = terminals.daemon.request(&asked, false).await?;
    let process = part(&reply, "snapshot", "process")?;
    answer(
        json!({"info":info(process),"text":reply["text"],"checkpoint":reply["checkpoint_base64"],
        "cursor":{"x":reply["cursor_x"],"y":reply["cursor_y"]}}),
    )
}

pub async fn remove(
    State(host): State<Shared>,
    Path(key): Path<String>,
) -> Result<StatusCode, Failure> {
    host.persistent()?.remove(&host, &key).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn shutdown(State(host): State<Shared>) -> Result<StatusCode, Failure> {
    let terminals = host.persistent()?;
    *terminals.prepared.lock().await = None;
    terminals.daemon.shutdown().await?;
    locked(&terminals.current).clear();
    Ok(StatusCode::NO_CONTENT)
}

/// Prepares the terminals for the service that replaces this one.
pub async fn handoff(State(host): State<Shared>) -> Reply {
    let Some(terminals) = host.persistent.as_deref() else {
        return Ok(Json(json!({"handoff":null})));
    };
    // A client that asks again must not void the ticket it was given.
    let mut prepared = terminals.prepared.lock().await;
    if let Some((known, until)) = &*prepared
        && *until > now()
    {
        return Ok(Json(json!({"handoff":known})));
    }
    let made = terminals.daemon.handoff().await?;
    let until = made.as_ref().map_or(u64::MAX, |own| own.expires_at);
    let reply = json!({"handoff":made});
    *prepared = Some((made, until.min(now() + PREPARED)));
    Ok(Json(reply))
}

/// A ticket for a WebSocket, which cannot bring the password.
pub async fn token(
    State(host): State<Shared>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> Reply {
    let header = headers.get("x-opencode-ticket");
    if header.is_none_or(|own| own != "1") {
        let text = "Invalid persistent PTY connect token request";
        return Err(failure(StatusCode::FORBIDDEN, "ForbiddenError", text));
    }
    let terminals = host.persistent()?;
    terminals.get(&key).await?;
    let ticket = id("ticket").map_err(|_| unavailable())?;
    let now = Instant::now();
    let mut tickets = locked(&terminals.tickets);
    tickets.retain(|_, (_, until)| *until > now);
    if tickets.len() >= 256 {
        return Err(unavailable());
    }
    tickets.insert(ticket.clone(), (key, now + Duration::from_secs(TTL)));
    answer(json!({"ticket":ticket,"expires_in":TTL}))
}

#[derive(Deserialize)]
struct Shown {
    ticket: Option<String>,
}

/// Whether a request brings a ticket that lets it in, or nothing when it brings none.
pub fn admitted(host: &Shared, request: &Request) -> Option<bool> {
    let own = request.uri().path().strip_prefix(ROUTE)?;
    let key = own.strip_suffix("/connect")?;
    let ticket = Query::<Shown>::try_from_uri(request.uri()).ok()?.0.ticket?;
    let taken = host.persistent.as_ref();
    let taken = taken.and_then(|terminals| locked(&terminals.tickets).remove(&ticket));
    Some(taken.is_some_and(|(own, until)| own == key && until > Instant::now()))
}

#[derive(Deserialize)]
pub struct Asked {
    #[serde(default)]
    cursor: u64,
    attachment_id: Option<String>,
    role: Option<String>,
    takeover: Option<String>,
    input_protocol: Option<String>,
}

pub async fn connect(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Query(asked): Query<Asked>,
    socket: WebSocketUpgrade,
) -> Result<Response, Failure> {
    host.persistent()?;
    let mut stop = host.feed.stop.subscribe();
    Ok(socket.on_upgrade(move |mut socket| async move {
        let ended = tokio::select! {
            _ = stop.wait_for(|stop| *stop) => (1012, "service shut down"),
            ended = follow(&host, &key, asked, &mut socket) => ended,
        };
        goodbye(&mut socket, ended.0, ended.1).await;
    }))
}

/// Says why a connection ends. A client that stopped reading must not hold up the service.
pub async fn goodbye(socket: &mut WebSocket, code: u16, reason: &'static str) {
    let reason = reason.into();
    let last = socket.send(Message::Close(Some(CloseFrame { code, reason })));
    let _ = tokio::time::timeout(Duration::from_secs(1), last).await;
}

/// Carries a terminal to its client and back until either ends.
async fn follow(
    host: &Shared,
    key: &str,
    asked: Asked,
    socket: &mut WebSocket,
) -> (u16, &'static str) {
    const GONE: (u16, &str) = (4404, "terminal unavailable");
    const OVER: (u16, &str) = (1000, "");
    let own = asked.attachment_id.map_or_else(|| id("attachment"), Ok);
    let (Ok(terminals), Ok(attachment)) = (host.persistent(), own) else {
        return GONE;
    };
    let role = match asked.role.as_deref() {
        Some("observer") => "observer",
        _ => "controller",
    };
    let framed = asked.input_protocol.as_deref() == Some("1");
    let mut request = json!({"op":"subscribe","offset":asked.cursor,"attachment_id":attachment,
        "role":role,"takeover":asked.takeover.as_deref() == Some("true")});
    let opened = async {
        terminals.get(key).await?;
        request["id"] = json!(number(key)?);
        Ok::<_, Failure>(terminals.daemon.attach(&request).await?)
    };
    let Ok(mut stream) = opened.await else {
        return GONE;
    };
    let about = std::mem::take(&mut stream.about);
    let terminal = info(&about["process"]);
    if about["role"] == "controller" {
        terminals.select(&terminal);
    }
    let end = &about["end_offset"];
    let hello = json!({"type":"attached","attachmentID":attachment,
        "inputProtocol":u8::from(framed),"info":terminal,"role":about["role"],
        "generation":about["generation"],
        "replay":{"requestedOffset":about["requested_offset"],"availableOffset":about["available_offset"],
            "endOffset":end,"truncated":about["truncated"]}});
    let replay = about["replay_base64"].as_str().unwrap_or_default();
    let Ok(replay) = STANDARD.decode(replay) else {
        return GONE;
    };
    let mut first = vec![Message::Text(hello.to_string().into())];
    if !replay.is_empty() {
        first.push(Message::Binary(replay.into()));
    }
    let complete = json!({"type":"replay_complete","endOffset":end});
    first.push(Message::Text(complete.to_string().into()));
    for message in first {
        if socket.send(message).await.is_err() {
            return OVER;
        }
    }
    // What is typed must arrive in order, without holding up what is shown.
    let (typed, inputs) = mpsc::channel(1024);
    let size = &terminal["size"];
    tokio::select! {
        () = show(host, key, &mut stream, socket, &typed) => {}
        () = write(terminals, key, &attachment, size, framed, inputs) => {}
    }
    OVER
}

async fn show(
    host: &Shared,
    key: &str,
    stream: &mut Attachment,
    socket: &mut WebSocket,
    typed: &mpsc::Sender<Vec<u8>>,
) {
    let mut quiet = tokio::time::interval(KEEPALIVE);
    quiet.reset();
    loop {
        let message = tokio::select! {
            event = stream.next() => {
                let Some(event) = event else { return };
                match event {
                    Event::Output(bytes) => Message::Binary(bytes.into()),
                    Event::Other(event) => {
                        if event["type"] == "exited" {
                            // Its end was seen, so nobody needs it any more.
                            let (host, key) = (host.clone(), key.to_owned());
                            tokio::spawn(async move {
                                if let Ok(terminals) = host.persistent() {
                                    let _ = terminals.remove(&host, &key).await;
                                }
                            });
                        }
                        let Some(event) = told(&event) else { continue };
                        Message::Text(event.to_string().into())
                    }
                }
            }
            received = socket.recv() => {
                let bytes = match received {
                    Some(Ok(Message::Text(text))) => text.as_bytes().to_vec(),
                    Some(Ok(Message::Binary(bytes))) => bytes.to_vec(),
                    Some(Ok(_)) => continue,
                    Some(Err(_)) | None => return,
                };
                if typed.try_send(bytes).is_err() {
                    return;
                }
                continue;
            }
            _ = quiet.tick() => Message::Text(r#"{"type":"keepalive"}"#.into()),
        };
        let over = matches!(&message, Message::Text(text) if text.contains(r#""type":"exited""#));
        if socket.send(message).await.is_err() || over {
            return;
        }
        quiet.reset();
    }
}

/// An event as clients know it.
fn told(event: &Value) -> Option<Value> {
    let kind = event["type"].as_str()?;
    let names: &[(&str, &str)] = match kind {
        "resized" => &[
            ("cols", "cols"),
            ("rows", "rows"),
            ("generation", "generation"),
            ("checkpoint_base64", "checkpoint"),
        ],
        "exited" => &[("exit_code", "exitCode"), ("final_offset", "finalOffset")],
        "controller_changed" => &[
            ("attachment_id", "attachmentID"),
            ("generation", "generation"),
        ],
        "title_changed" => &[("title", "title")],
        // Nothing is said about the shell itself.
        "foreground_process_changed" => {
            return Some(json!({"type":kind,"process":event["process"]}));
        }
        _ => return None,
    };
    let mut told = Map::from_iter([("type".to_owned(), json!(kind))]);
    for (from, to) in names {
        if !event[*from].is_null() {
            told.insert((*to).into(), event[*from].clone());
        }
    }
    Some(told.into())
}

async fn write(
    terminals: &Terminals,
    key: &str,
    attachment: &str,
    size: &Value,
    framed: bool,
    mut inputs: mpsc::Receiver<Vec<u8>>,
) {
    while let Some(bytes) = inputs.recv().await {
        let mut request = json!({"op":"input","attachment_id":attachment,
            "cols":size["cols"],"rows":size["rows"]});
        let mut data = bytes.as_slice();
        if framed {
            // Its kind, the size of the window, then what was typed.
            let Some(([kind @ (0 | 1), a, b, c, d], rest)) = bytes.split_first_chunk::<5>() else {
                continue;
            };
            let (cols, rows) = (u16::from_be_bytes([*a, *b]), u16::from_be_bytes([*c, *d]));
            if cols == 0 || rows == 0 {
                continue;
            }
            request["cols"] = json!(cols);
            request["rows"] = json!(rows);
            if *kind == 0 {
                request["op"] = json!("control");
            }
            data = rest;
        }
        if request["op"] == "input" {
            request["data_base64"] = json!(STANDARD.encode(data));
        }
        let _ = terminals.command(key, request).await;
    }
}
