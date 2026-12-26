//! The browser of the desktop app, for the conversations that are open there. The app attaches it to a
//! conversation, hears of what the model wants done and says how it went. Behaves as
//! `packages/plugin-browser/src` does, except that what an attachment allows is never written down.
use super::{Failure, Reply, Shared, connect, events::Feed, extensions::refused, shell::locked};
use axum::Json;
use base64::{Engine, prelude::BASE64_STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::sync::{oneshot, watch};
use tunnel::Tunnels;

mod files;
mod shape;
pub mod tools;
mod tunnel;

pub const RPC: &str = "experimental.browser";
/// The name of the skill that explains the tools.
pub const SKILL: &str = "browser";
const EVENT: &str = "rpc.experimental.browser.control";
const VERSION: u64 = 4;
/// What the files of one exchange take together, in bytes.
const FILES: usize = 5 * 1024 * 1024;
/// The largest request of the app: files, and the text around them.
pub const BODY: usize = 16 * 1024 * 1024;
const PATIENCE: Duration = Duration::from_secs(60);
const UNATTACHED: &str = "No browser is attached to this session. It attaches when the session is open in the OpenCode desktop app. No action ran. Continue without the browser; retry only after it attaches.";
const BEFORE: &str = "[browser.disconnected] The desktop app disconnected before this action was sent; no action ran. Call browser.tabs.list({}) to check whether it has reconnected before you try again.";
const DURING: &str = "[browser.disconnected] The desktop app disconnected while this action ran; the action may already have run. Once browser.tabs.list({}) succeeds again, inspect the tab with browser.snapshot({tabID}) before you repeat a click, submission, upload, or evaluation.";

#[derive(Deserialize)]
struct Operation {
    name: String,
    description: String,
    input: Value,
    output: Value,
}

#[derive(Deserialize)]
struct Known {
    /// The types results are made of.
    definitions: Value,
    operations: Vec<Operation>,
}

static KNOWN: LazyLock<Known> = LazyLock::new(|| {
    let read = serde_json::from_str(include_str!("browser/operations.json"));
    read.unwrap_or(Known {
        definitions: Value::Null,
        operations: vec![],
    })
});

/// How to use the browser well.
pub fn skill() -> String {
    let lines = KNOWN.operations.iter();
    let lines = lines.map(|own| format!("- `tools.browser.{}`: {}", own.name, own.description));
    let lines = lines.collect::<Vec<_>>().join("\n");
    format!("{}{lines}", include_str!("browser/skill.md"))
}

/// Why the app did not do something. The code is what the service acts on.
#[derive(Debug)]
struct Wrong {
    code: String,
    message: String,
}

impl Wrong {
    fn new(message: impl Into<String>) -> Self {
        Self {
            code: String::new(),
            message: message.into(),
        }
    }
}

struct File {
    id: String,
    name: String,
    mime: String,
    bytes: Vec<u8>,
}

struct Answer {
    value: Value,
    files: Vec<File>,
}

struct Waiting {
    /// What the app reads once it was told.
    command: Value,
    done: oneshot::Sender<Result<Answer, Wrong>>,
}

struct Link {
    connection: String,
    feed: Feed,
    tabs: Vec<Value>,
    focused: Value,
    waiting: HashMap<String, Waiting>,
    tunnels: Arc<Tunnels>,
    ended: watch::Sender<Option<&'static str>>,
}

impl Link {
    fn tell(&self, kind: &str, request: &str) {
        let body = json!({"type":kind,"connectionID":self.connection,"requestID":request});
        self.feed.send(EVENT, &body);
    }

    fn end(self, how: &'static str) {
        for (_, waiting) in self.waiting {
            // The call it was for may be gone too.
            let _ = waiting.done.send(Err(Wrong::new(DURING)));
        }
        self.tunnels.dispose();
        self.ended.send_replace(Some(how));
    }
}

/// The attached browsers, by conversation.
#[derive(Default)]
pub struct Browsers {
    links: Mutex<HashMap<String, Link>>,
    /// Where files from the browser are saved.
    folder: PathBuf,
}

impl Browsers {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            ..Self::default()
        }
    }

    pub fn attached(&self, sid: &str) -> bool {
        locked(&self.links).contains_key(sid)
    }

    /// Ends the attachment of a conversation that moves or goes.
    pub fn leave(&self, sid: &str) {
        let link = locked(&self.links).remove(sid);
        if let Some(link) = link {
            link.end("closed");
        }
    }

    /// The same for one that is deleted, whose files go with it.
    pub async fn forget(&self, sid: &str) {
        self.leave(sid);
        let folder = files::exports(&self.folder, sid);
        if let Err(error) = tokio::fs::remove_dir_all(folder).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("ArcCode could not remove the browser files of a conversation: {error}");
        }
    }

    fn with<T>(
        &self,
        (sid, connection): (&str, &str),
        work: impl FnOnce(&mut Link) -> T,
    ) -> Option<T> {
        let mut links = locked(&self.links);
        let link = links.get_mut(sid);
        link.filter(|link| link.connection == connection).map(work)
    }

    /// Has the app do something and waits for how it went.
    async fn request(
        &self,
        (sid, connection): (&str, &str),
        command: Value,
    ) -> Result<Answer, Wrong> {
        let key = connect::uuid().map_err(|_| Wrong::new("Browser request could not be made."))?;
        let (done, answer) = oneshot::channel();
        let name = command["action"]["type"].as_str().unwrap_or_default();
        let name = name.to_owned();
        let sent = self.with((sid, connection), |link| {
            link.waiting.insert(key.clone(), Waiting { command, done });
            link.tell("command", &key);
        });
        sent.ok_or_else(|| Wrong::new(BEFORE))?;
        let _asked = Asked {
            browsers: self,
            link: (sid, connection),
            key,
        };
        match tokio::time::timeout(PATIENCE, answer).await {
            Ok(answer) => answer.unwrap_or_else(|_| Err(Wrong::new(DURING))),
            Err(_) => Err(Wrong::new(format!(
                "[browser.timeout] browser.{name} did not finish within {} seconds; its outcome is unknown. Check the desktop connection, call browser.tabs.list({{}}), and inspect the tab or browser.files.list({{tabID}}) for completed work. Do not blindly repeat a mutating action or start another recording.",
                PATIENCE.as_secs()
            ))),
        }
    }
}

/// Tells the app to stop when nobody waits any more.
struct Asked<'a> {
    browsers: &'a Browsers,
    link: (&'a str, &'a str),
    key: String,
}
impl Drop for Asked<'_> {
    fn drop(&mut self) {
        self.browsers.with(self.link, |link| {
            if link.waiting.remove(&self.key).is_some() {
                link.tell("cancel", &self.key);
            }
        });
    }
}

/// Detaches when the app hangs up, unless another connection took the place.
struct Held<'a>(
    &'a Browsers,
    &'a str,
    &'a watch::Sender<Option<&'static str>>,
);
impl Drop for Held<'_> {
    fn drop(&mut self) {
        let mut links = locked(&self.0.links);
        let own = links.get(self.1);
        if own.is_some_and(|own| own.ended.same_channel(self.2))
            && let Some(link) = links.remove(self.1)
        {
            drop(links);
            link.end("closed");
        }
    }
}

#[derive(Deserialize)]
struct Named {
    #[serde(rename = "sessionID")]
    session: String,
    #[serde(rename = "connectionID")]
    connection: String,
}

#[derive(Deserialize)]
struct Request {
    #[serde(rename = "requestID")]
    request: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Outcome {
    Success { result: Given },
    Failure { code: String, message: String },
}

#[derive(Deserialize)]
struct Given {
    value: Value,
    files: Vec<Encoded>,
}

#[derive(Deserialize)]
struct Encoded {
    id: String,
    name: String,
    mime: String,
    data: String,
}

#[derive(Deserialize)]
struct Target {
    host: String,
    port: u16,
}

#[derive(Deserialize)]
struct Tunnel {
    #[serde(rename = "tunnelID")]
    tunnel: String,
    #[serde(default)]
    data: String,
    #[serde(default)]
    end: bool,
}

fn gone(text: &str) -> Failure {
    let mut gone = refused("unavailable", text);
    gone.1["data"] = json!({});
    gone
}

fn wrong(reason: impl ToString) -> Failure {
    refused("rpc.invalid_input", &reason.to_string())
}

fn parse<T: for<'de> Deserialize<'de>>(input: &Value) -> Result<T, Failure> {
    T::deserialize(input).map_err(wrong)
}

fn decode(text: &str, most: usize) -> Result<Vec<u8>, Failure> {
    let bytes = BASE64_STANDARD.decode(text).map_err(wrong)?;
    if bytes.len() > most {
        return Err(wrong(format!("Expected at most {most} bytes")));
    }
    Ok(bytes)
}

impl Outcome {
    fn read(self) -> Result<Result<Answer, Wrong>, Failure> {
        let given = match self {
            Self::Failure { code, message } => {
                let message = format!("[browser.{code}] {message}");
                return Ok(Err(Wrong { code, message }));
            }
            Self::Success { result } => result,
        };
        let files = given.files.into_iter().map(|own| {
            Ok(File {
                bytes: decode(&own.data, FILES)?,
                id: own.id,
                name: own.name,
                mime: own.mime,
            })
        });
        Ok(Ok(Answer {
            files: files.collect::<Result<_, Failure>>()?,
            value: given.value,
        }))
    }
}

/// The methods the app calls.
pub async fn call(host: &Shared, method: &str, input: &Value) -> Reply {
    const LOST: &str = "Browser is unavailable.";
    let known = matches!(
        method,
        "attach"
            | "state"
            | "command"
            | "result"
            | "tunnel.ticket"
            | "tunnel.grant"
            | "tunnel.open"
            | "tunnel.read"
            | "tunnel.write"
            | "tunnel.close"
    );
    if !known {
        let text = format!("Unknown RPC method: {RPC}.{method}");
        return Err(refused("rpc.method_not_found", &text));
    }
    let Named {
        session,
        connection,
    } = parse(input)?;
    let link = (&*session, &*connection);
    let browsers = &host.browsers;
    let nothing = || Ok(Json(json!({})));
    match method {
        "attach" => {
            if input["version"] != VERSION {
                return Err(wrong(format!("Expected version {VERSION}")));
            }
            attach(host, &session, connection).await
        }
        "state" => {
            let shape = shape::Shape {
                known: &KNOWN.definitions,
            };
            let wanted = &KNOWN.definitions["Browser.State"];
            let state = shape.read(wanted, &input["state"]).map_err(wrong)?;
            let kept = browsers.with(link, |link| {
                link.tabs = state["tabs"].as_array().cloned().unwrap_or_default();
                link.focused = state["focusedTabID"].clone();
            });
            kept.ok_or_else(|| gone(LOST))?;
            nothing()
        }
        "command" => {
            let Request { request } = parse(input)?;
            let command = browsers.with(link, |link| {
                Some(link.waiting.get(&request)?.command.clone())
            });
            let command = command.flatten();
            let command = command.ok_or_else(|| gone("Browser request is no longer available."))?;
            Ok(Json(json!({"output":command})))
        }
        "result" => {
            let Request { request } = parse(input)?;
            let answer = parse::<Outcome>(&input["outcome"])?.read()?;
            let waiting = browsers.with(link, |link| link.waiting.remove(&request));
            if let Some(waiting) = waiting.ok_or_else(|| gone(LOST))? {
                // The call it was for may be gone.
                let _ = waiting.done.send(answer);
            }
            nothing()
        }
        // The faster way for browsers on another computer, which clients do without.
        "tunnel.ticket" | "tunnel.grant" => Err(gone("Browser stream tunnel is disabled.")),
        _ => {
            const CUT: &str =
                "Browser attachment is unavailable; its network connections were closed.";
            let tunnels = browsers.with(link, |link| link.tunnels.clone());
            let tunnels = tunnels.ok_or_else(|| gone(CUT))?;
            if method == "tunnel.open" {
                let Target { host, port } = parse(&input["target"])?;
                let letter = |c: u8| c.is_ascii_alphanumeric() || b"._:%-".contains(&c);
                if port == 0 || host.is_empty() || host.len() > 253 || !host.bytes().all(letter) {
                    return Err(wrong("Expected a host and a port"));
                }
                let id = tunnels.open(connect::uuid()?, &host, port).await;
                return Ok(Json(json!({"output":id.map_err(|reason| gone(&reason))?})));
            }
            let Tunnel { tunnel, data, end } = parse(input)?;
            match method {
                "tunnel.read" => {
                    let read = tunnels.read(&tunnel).await;
                    let (bytes, end) = read.map_err(|reason| gone(&reason))?;
                    let data = BASE64_STANDARD.encode(bytes);
                    return Ok(Json(json!({"output":{"data":data,"eof":end}})));
                }
                "tunnel.write" => {
                    let bytes = decode(&data, tunnel::CHUNK)?;
                    let written = tunnels.write(&tunnel, &bytes, end).await;
                    written.map_err(|reason| gone(&reason))?;
                }
                _ => tunnels.close(&tunnel),
            }
            nothing()
        }
    }
}

/// Attaches a browser for as long as the app stays on the line.
async fn attach(host: &Shared, sid: &str, connection: String) -> Reply {
    let owner = sid.to_owned();
    let home = host.read(move |db| db.session_home(&owner).map_err(|_| super::unavailable()));
    let (_, folder) = home.await?.ok_or_else(|| gone("Session not found."))?;
    if folder != host.feed.directory {
        return Err(gone("Session belongs to another location."));
    }
    let (ended, mut ending) = watch::channel(None);
    let link = Link {
        feed: host.feed.clone(),
        tabs: vec![],
        focused: Value::Null,
        waiting: HashMap::new(),
        tunnels: Arc::default(),
        ended: ended.clone(),
        connection,
    };
    {
        let mut links = locked(&host.browsers.links);
        let body = json!({"type":"attached","connectionID":link.connection,"version":VERSION});
        if let Some(before) = links.insert(sid.to_owned(), link) {
            before.end("replaced");
        }
        // Said before anyone can ask for something.
        host.feed.send(EVENT, &body);
    }
    let _held = Held(&host.browsers, sid, &ended);
    let mut stop = host.feed.stop.subscribe();
    let how = tokio::select! {
        how = ending.wait_for(Option::is_some) => how.ok().and_then(|how| *how),
        _ = stop.wait_for(|stop| *stop) => None,
    };
    Ok(Json(json!({"output":how.unwrap_or("closed")})))
}
