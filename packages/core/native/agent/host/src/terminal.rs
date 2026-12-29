//! Optional local terminal. Only the trusted supervisor can enable shell access.
use super::{Failure, Reply, Shared, denied, invalid, unavailable};
use arccode_server::conversation::id;
use axum::{
    Json,
    extract::{
        Path, Query, Request, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode},
    response::Response,
};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    io::{Read, Write},
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use tokio::sync::broadcast;

pub const TTL: u64 = 60;
const HISTORY: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub struct Terminals {
    pub enabled: bool,
    sessions: Mutex<BTreeMap<String, Terminal>>,
    tickets: Mutex<BTreeMap<String, (String, Instant)>>,
}
struct Terminal {
    info: Value,
    master: Box<dyn MasterPty + Send>,
    input: mpsc::SyncSender<Vec<u8>>,
    output: Arc<Mutex<Output>>,
    _lifetime: mpsc::Sender<()>,
    _home: tempfile::TempDir,
}

struct Output {
    chunks: VecDeque<String>,
    bytes: usize,
    start: u64,
    cursor: u64,
    tx: Option<broadcast::Sender<String>>,
}
impl Output {
    fn append(&mut self, text: String) {
        self.cursor += text.encode_utf16().count() as u64;
        self.bytes += text.len();
        if let Some(tx) = &self.tx {
            let _ = tx.send(text.clone());
        }
        self.chunks.push_back(text);
        while self.bytes > HISTORY || self.chunks.len() > 65536 {
            if let Some(removed) = self.chunks.pop_front() {
                self.bytes -= removed.len();
                self.start += removed.encode_utf16().count() as u64;
            }
        }
    }

    fn replay(&self, from: Option<i64>) -> Vec<String> {
        if from == Some(-1) {
            return vec![];
        }
        let mut skip = (from.unwrap_or_default() as u64).saturating_sub(self.start);
        let mut replay = Vec::new();
        for chunk in &self.chunks {
            let mut offset = 0;
            for ch in chunk.chars() {
                if skip == 0 {
                    break;
                }
                skip = skip.saturating_sub(ch.len_utf16() as u64);
                offset += ch.len_utf8();
            }
            if offset < chunk.len() {
                replay.push(chunk[offset..].to_owned())
            }
        }
        replay
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        // The foreground job may have moved to its own process group.
        #[cfg(unix)]
        if let Some(group) = self
            .master
            .process_group_leader()
            .and_then(rustix::process::Pid::from_raw)
            && group != rustix::process::getpgrp()
        {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::HUP);
        }
        if let Ok(mut output) = self.output.lock() {
            output.tx.take();
        }
    }
}

fn read_output(mut reader: Box<dyn Read + Send>, target: Arc<Mutex<Output>>) {
    let mut buffer = [0; 8192];
    let mut pending = Vec::new();
    loop {
        let n = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        pending.extend_from_slice(&buffer[..n]);
        // Hold incomplete UTF-8 at the end of a read until the next chunk.
        let mut count = pending.len();
        for remaining in 1..=3.min(pending.len()) {
            let tail = &pending[pending.len() - remaining..];
            if std::str::from_utf8(tail)
                .is_err_and(|e| e.valid_up_to() == 0 && e.error_len().is_none())
            {
                count -= remaining;
                break;
            }
        }
        if count == 0 {
            continue;
        }
        let Ok(mut output) = target.lock() else {
            return;
        };
        if output.tx.is_none() {
            return;
        }
        output.append(String::from_utf8_lossy(&pending[..count]).into_owned());
        pending.drain(..count);
    }
    if let Ok(mut output) = target.lock() {
        output.tx.take();
    }
}

fn missing(key: &str) -> Failure {
    Failure(
        StatusCode::NOT_FOUND,
        json!({"_tag":"PtyNotFoundError","ptyID":key,"message":"Unknown terminal"}),
    )
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    #[serde(rename = "location[directory]")]
    directory: Option<PathBuf>,
    cursor: Option<i64>,
    ticket: Option<String>,
}
impl Scope {
    pub fn at(directory: PathBuf) -> Self {
        Self {
            directory: Some(directory),
            cursor: None,
            ticket: None,
        }
    }
    pub(super) async fn select(&self, host: &Shared) -> Result<Shared, Failure> {
        if self.cursor.is_some_and(|n| n < -1) {
            return Err(invalid());
        }
        host.at(self.directory.as_deref()).await
    }
    async fn terminal(&self, host: &Shared) -> Result<Shared, Failure> {
        let target = self.select(host).await?;
        if !target.terminals.enabled {
            return Err(denied());
        }
        Ok(target)
    }
}
pub(super) fn reply(host: &Shared, value: Value) -> Reply {
    Ok(Json(json!({"location":host.location(),"data":value})))
}
pub async fn list(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.terminal(&host).await?;
    let sessions = host.terminals.sessions.lock().map_err(|_| unavailable())?;
    reply(
        &host,
        Value::Array(
            sessions
                .values()
                .map(|session| session.info.clone())
                .collect(),
        ),
    )
}
pub async fn get(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Query(scope): Query<Scope>,
) -> Reply {
    let host = scope.terminal(&host).await?;
    let sessions = host.terminals.sessions.lock().map_err(|_| unavailable())?;
    reply(
        &host,
        sessions
            .get(&key)
            .ok_or_else(|| missing(&key))?
            .info
            .clone(),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    title: Option<String>,
    cwd: Option<PathBuf>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

pub async fn create(
    State(host): State<Shared>,
    Query(scope): Query<Scope>,
    Json(input): Json<Create>,
) -> Reply {
    let host = scope.terminal(&host).await?;
    tokio::task::spawn_blocking(move || spawn(host, input))
        .await
        .map_err(|_| unavailable())?
}

fn spawn(host: Shared, input: Create) -> Reply {
    let cwd = input
        .cwd
        .unwrap_or_else(|| host.feed.directory.clone())
        .canonicalize()
        .map_err(|_| invalid())?;
    let command = input.command.unwrap_or_else(|| "/bin/sh".into());
    if !cwd.is_dir()
        || !cwd.starts_with(&host.feed.directory)
        || !matches!(command.as_str(), "/bin/sh" | "/bin/zsh" | "/bin/bash")
        || input.args.len() > 64
        || input
            .args
            .iter()
            .any(|a| a.contains('\0') || a.len() > 8192)
        || input.env.iter().any(|(k, v)| {
            !matches!(k.as_str(), "TERM" | "COLORTERM" | "LANG")
                || v.contains('\0')
                || v.len() > 128
        })
        || input.title.as_ref().is_some_and(|v| v.len() > 512)
    {
        return Err(invalid());
    }
    let mut sessions = host.terminals.sessions.lock().map_err(|_| unavailable())?;
    if sessions.len() >= 16 || *host.feed.stop.borrow() {
        return Err(unavailable());
    }
    let home = tempfile::tempdir().map_err(|_| unavailable())?;
    let key = id("pty").map_err(|_| unavailable())?;
    let pty = native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            ..Default::default()
        })
        .map_err(|_| unavailable())?;
    let reader = pty.master.try_clone_reader().map_err(|_| unavailable())?;
    let mut writer = pty.master.take_writer().map_err(|_| unavailable())?;
    let mut cmd = CommandBuilder::new(&command);
    cmd.env_clear();
    cmd.env("HOME", home.path());
    cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    cmd.env("TERM", "xterm-256color");
    cmd.env("LANG", "en_US.UTF-8");
    for (name, value) in input.env {
        cmd.env(name, value);
    }
    cmd.cwd(&cwd);
    cmd.args(&input.args);
    let mut child = pty.slave.spawn_command(cmd).map_err(|_| unavailable())?;
    drop(pty.slave);
    let pid = child.process_id().unwrap_or_default();
    let (input_tx, rx) = mpsc::sync_channel::<Vec<u8>>(32);
    let (lifetime, stop) = mpsc::channel::<()>();
    let output = Arc::new(Mutex::new(Output {
        chunks: VecDeque::new(),
        cursor: 0,
        start: 0,
        bytes: 0,
        tx: Some(broadcast::channel(128).0),
    }));
    let info = json!({"id":key,"title":input.title.unwrap_or_else(||"Terminal".to_owned()),"command":command,"args":input.args,"cwd":cwd,"status":"running","pid":pid});
    sessions.insert(
        key.clone(),
        Terminal {
            info: info.clone(),
            master: pty.master,
            input: input_tx,
            output: output.clone(),
            _lifetime: lifetime,
            _home: home,
        },
    );
    host.feed.send("pty.created", &json!({"info":info}));
    let weak = Arc::downgrade(&host);
    tokio::task::spawn_blocking(move || {
        let exit = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None)
                    if matches!(
                        stop.recv_timeout(Duration::from_millis(100)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) =>
                {
                    continue;
                }
                _ => {
                    let _ = child.kill();
                    break child.wait().ok();
                }
            }
        };
        let Some(host) = weak.upgrade() else { return };
        let Ok(mut sessions) = host.terminals.sessions.lock() else {
            return;
        };
        if let Some(session) = sessions.get_mut(&key) {
            let code = exit.map_or(1, |status| status.exit_code());
            session.info["status"] = json!("exited");
            session.info["exitCode"] = json!(code);
            host.feed
                .send("pty.exited", &json!({"id":key,"exitCode":code}));
        }
    });
    let started = std::thread::Builder::new()
        .spawn(move || read_output(reader, output))
        .and_then(|_| {
            std::thread::Builder::new().spawn(move || {
                while let Ok(bytes) = rx.recv() {
                    if writer.write_all(&bytes).is_err() {
                        break;
                    }
                }
            })
        });
    if started.is_err() {
        let key = info["id"].as_str().ok_or_else(invalid)?;
        sessions.remove(key);
        host.feed.send("pty.deleted", &json!({"id":key}));
        return Err(unavailable());
    }
    reply(&host, info)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    title: Option<String>,
    size: Option<Size>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Size {
    rows: u16,
    cols: u16,
}
pub async fn update(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Query(scope): Query<Scope>,
    Json(input): Json<Update>,
) -> Reply {
    let host = scope.terminal(&host).await?;
    let mut sessions = host.terminals.sessions.lock().map_err(|_| unavailable())?;
    let session = sessions.get_mut(&key).ok_or_else(|| missing(&key))?;
    if input.title.as_ref().is_some_and(|title| title.len() > 512) {
        return Err(invalid());
    }
    if let Some(Size { rows, cols }) = input.size {
        if rows == 0 || cols == 0 {
            return Err(invalid());
        }
        session
            .master
            .resize(PtySize {
                rows,
                cols,
                ..Default::default()
            })
            .map_err(|_| unavailable())?;
    }
    if let Some(title) = input.title {
        session.info["title"] = json!(title)
    }
    host.feed.send("pty.updated", &json!({"info":session.info}));
    reply(&host, session.info.clone())
}
pub async fn remove(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Query(scope): Query<Scope>,
) -> Result<StatusCode, Failure> {
    let host = scope.terminal(&host).await?;
    let mut sessions = host.terminals.sessions.lock().map_err(|_| unavailable())?;
    sessions.remove(&key).ok_or_else(|| missing(&key))?;
    host.feed.send("pty.deleted", &json!({"id":key}));
    Ok(StatusCode::NO_CONTENT)
}

pub async fn token(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Query(scope): Query<Scope>,
    headers: HeaderMap,
) -> Reply {
    let host = scope.terminal(&host).await?;
    if headers
        .get("x-opencode-ticket")
        .is_none_or(|value| value != "1")
    {
        return Err(denied());
    }
    if !host
        .terminals
        .sessions
        .lock()
        .map_err(|_| unavailable())?
        .contains_key(&key)
    {
        return Err(missing(&key));
    }
    let mut tickets = host.terminals.tickets.lock().map_err(|_| unavailable())?;
    let now = Instant::now();
    tickets.retain(|_, (_, deadline)| *deadline > now);
    if tickets.len() >= 256 {
        return Err(unavailable());
    }
    let ticket = id("ticket").map_err(|_| unavailable())?;
    tickets.insert(ticket.clone(), (key, now + Duration::from_secs(TTL)));
    reply(&host, json!({"ticket":ticket,"expires_in":TTL}))
}

pub fn ticket_request(host: &Shared, req: &Request) -> Option<bool> {
    if req.method() != axum::http::Method::GET {
        return None;
    }
    let key = req
        .uri()
        .path()
        .strip_prefix("/api/pty/")?
        .strip_suffix("/connect")?;
    if key.contains('/') || key.is_empty() {
        return Some(false);
    }
    let Ok(Query(scope)) = Query::<Scope>::try_from_uri(req.uri()) else {
        return Some(false);
    };
    // Nothing is opened for someone who has not shown who they are.
    let host = host.opened(scope.directory.as_deref());
    let Some(host) = host.filter(|host| host.terminals.enabled) else {
        return Some(false);
    };
    let ticket = scope.ticket?;
    let Ok(mut tickets) = host.terminals.tickets.lock() else {
        return Some(false);
    };
    Some(
        tickets
            .remove(&ticket)
            .is_some_and(|(target, expires)| target == key && expires > Instant::now()),
    )
}

pub async fn connect(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Query(scope): Query<Scope>,
    ws: WebSocketUpgrade,
) -> Result<Response, Failure> {
    let host = scope.terminal(&host).await?;
    let sessions = host.terminals.sessions.lock().map_err(|_| unavailable())?;
    let session = sessions.get(&key).ok_or_else(|| missing(&key))?;
    let mut stop = host.feed.stop.subscribe();
    let output = session.output.lock().map_err(|_| unavailable())?;
    let mut rx = output.tx.as_ref().ok_or_else(|| missing(&key))?.subscribe();
    let replay = output.replay(scope.cursor);
    let cursor = output.cursor;
    let input = session.input.clone();
    Ok(ws
        .max_message_size(65536)
        .max_frame_size(65536)
        .on_upgrade(move |mut socket| async move {
            tokio::select! {
                _=stop.wait_for(|done|*done)=>(),
                _=exchange(&mut socket,replay,cursor,&mut rx,input)=>(),
            }
        }))
}

async fn exchange(
    socket: &mut WebSocket,
    replay: Vec<String>,
    cursor: u64,
    rx: &mut broadcast::Receiver<String>,
    input: mpsc::SyncSender<Vec<u8>>,
) -> Result<(), axum::Error> {
    for chunk in replay {
        socket.send(Message::Text(chunk.into())).await?;
    }
    socket
        .send(Message::Binary(
            format!("\0{{\"cursor\":{cursor}}}").into_bytes().into(),
        ))
        .await?;
    loop {
        tokio::select! {
            frame=rx.recv()=>match frame{
                Ok(text)=>socket.send(Message::Text(text.into())).await?,
                Err(_)=>break,
            },
            frame=socket.recv()=>{
                let Some(frame)=frame else{break};
                let bytes=match frame?{
                    Message::Text(text)=>text.as_bytes().to_vec(),
                    Message::Binary(raw) if std::str::from_utf8(&raw).is_ok()=>raw.to_vec(),
                    Message::Close(_)=>break,
                    _=>continue,
                };
                if input.try_send(bytes).is_err(){break}
            }
        }
    }
    socket.send(Message::Close(None)).await
}

impl Terminals {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            ..Self::default()
        }
    }

    pub fn stop(&self) {
        if let Ok(mut sessions) = self.sessions.lock() {
            sessions.clear();
        }
    }
}
