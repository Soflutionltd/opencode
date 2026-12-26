//! Talks to `opencode-pty`, the program that runs the terminals so that they outlast this service.
//! Follows `packages/core/src/persistent-pty/daemon.ts`.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    sync::Mutex,
    time::{Instant, sleep, timeout},
};

const PROTOCOL: u64 = 9;
const FRAME: usize = 8 * 1024 * 1024;
const PATIENCE: Duration = Duration::from_secs(5);
const PAUSE: Duration = Duration::from_millis(50);

/// What went wrong, and so whether asking again makes sense.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// It could not be reached, and never got the request.
    Connect,
    /// It got the request, but its reply was lost.
    Response,
    /// Another one took its place.
    Registration,
    Protocol,
    Spawn,
    /// It refused.
    Request,
}

#[derive(Clone, Debug)]
pub struct Trouble {
    pub kind: Kind,
    pub message: String,
    pid: Option<u32>,
}

impl Trouble {
    pub fn new(kind: Kind, message: impl ToString) -> Self {
        Self {
            kind,
            message: message.to_string(),
            pid: None,
        }
    }

    fn refused(reply: &Value) -> Self {
        let message = reply["message"].as_str().unwrap_or_default();
        let kind = match message {
            "authentication failed" => Kind::Registration,
            _ => Kind::Request,
        };
        Self::new(kind, message)
    }

    pub fn unexpected(reply: &Value) -> Self {
        let kind = reply["type"].as_str().unwrap_or("nothing");
        let message = format!("unexpected opencode-pty response: {kind}");
        Self::new(Kind::Response, message)
    }
}

type Outcome<T> = Result<T, Trouble>;

/// Lets the service that comes after this one keep the terminals.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Handoff {
    directory: PathBuf,
    #[serde(rename = "instanceID")]
    instance: String,
    ticket: String,
    pub expires_at: u64,
}

/// What a running one writes down in its folder.
#[derive(Clone, Deserialize)]
struct Registration {
    instance_id: String,
    pid: u32,
    protocol: u64,
    socket: PathBuf,
    token: String,
}

impl Registration {
    async fn open(&self) -> Outcome<UnixStream> {
        let stream = UnixStream::connect(&self.socket).await;
        stream.map_err(|failed| Trouble::new(Kind::Connect, failed))
    }

    /// Asks on a connection of its own.
    async fn ask(&self, request: &Value) -> Outcome<Value> {
        let payload = self.payload(request)?;
        let late = |kind| move |_| Trouble::new(kind, "opencode-pty request timed out");
        let until = Instant::now() + PATIENCE;
        let stream = tokio::time::timeout_at(until, self.open()).await;
        let mut stream = stream.map_err(late(Kind::Connect))??;
        let reply = tokio::time::timeout_at(until, exchange(&mut stream, &payload));
        reply.await.map_err(late(Kind::Response))?
    }

    fn payload(&self, request: &Value) -> Outcome<Vec<u8>> {
        let body = json!({"token":self.token,"request":request}).to_string();
        if body.len() > FRAME {
            return Err(Trouble::new(Kind::Protocol, "opencode-pty frame too large"));
        }
        let mut payload = (body.len() as u32).to_be_bytes().to_vec();
        payload.extend_from_slice(body.as_bytes());
        Ok(payload)
    }
}

async fn exchange(stream: &mut UnixStream, payload: &[u8]) -> Outcome<Value> {
    let sent = stream.write_all(payload).await;
    sent.map_err(|failed| Trouble::new(Kind::Response, failed))?;
    let frame = frame(stream).await?;
    let frame = frame
        .ok_or_else(|| Trouble::new(Kind::Response, "opencode-pty closed without response"))?;
    decode(&frame)
}

async fn frame(stream: &mut UnixStream) -> Outcome<Option<Vec<u8>>> {
    let lost = |failed: std::io::Error| Trouble::new(Kind::Response, failed);
    let mut size = [0; 4];
    match stream.read_exact(&mut size).await {
        Err(failed) if failed.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        read => read.map_err(lost)?,
    };
    let size = u32::from_be_bytes(size) as usize;
    if size > FRAME {
        return Err(Trouble::new(Kind::Response, "opencode-pty frame too large"));
    }
    let mut body = vec![0; size];
    stream.read_exact(&mut body).await.map_err(lost)?;
    Ok(Some(body))
}

fn decode(frame: &[u8]) -> Outcome<Value> {
    let reply: Value =
        serde_json::from_slice(frame).map_err(|failed| Trouble::new(Kind::Response, failed))?;
    if reply["type"] == "error" {
        return Err(Trouble::refused(&reply));
    }
    Ok(reply)
}

/// What an attached terminal does.
pub enum Event {
    Output(Vec<u8>),
    Other(Value),
}

/// Follows one terminal until it is dropped.
pub struct Attachment {
    pub about: Value,
    stream: UnixStream,
    /// Part of a frame, as reading may stop at any time.
    pending: Vec<u8>,
}

impl Attachment {
    /// The next event, or nothing when the terminal is gone. May be stopped and called again.
    pub async fn next(&mut self) -> Option<Event> {
        loop {
            if let Some(size) = self.pending.first_chunk::<4>() {
                let size = u32::from_be_bytes(*size) as usize;
                if size > FRAME {
                    return None;
                }
                if self.pending.len() >= size + 4 {
                    let body = self.pending[4..size + 4].to_vec();
                    self.pending.drain(..size + 4);
                    return match body.first() {
                        // Between its place in the whole output and its end, both of eight bytes.
                        Some(0) => Some(Event::Output(body.get(17..)?.to_vec())),
                        _ => decode(&body).ok().map(Event::Other),
                    };
                }
            }
            if self.stream.read_buf(&mut self.pending).await.ok()? == 0 {
                return None;
            }
        }
    }
}

/// The connection that keeps it alive. It ends by itself some time after this is dropped.
struct Owner {
    registration: Registration,
    stream: UnixStream,
}

impl Owner {
    fn alive(&self) -> bool {
        let read = self.stream.try_read(&mut [0]);
        read.is_err_and(|failed| failed.kind() == ErrorKind::WouldBlock)
    }
}

struct Link {
    /// The name of its folder.
    id: String,
    owner: Option<Owner>,
    /// Set once the program turned out to speak another protocol, which starting it again does not change.
    incompatible: Option<Trouble>,
}

pub struct Daemon {
    executable: PathBuf,
    root: PathBuf,
    link: Mutex<Link>,
}

fn fresh() -> Outcome<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|failed| Trouble::new(Kind::Spawn, failed))?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

impl Daemon {
    pub fn new(executable: PathBuf, root: PathBuf) -> Outcome<Self> {
        Ok(Self {
            executable,
            root,
            link: Mutex::new(Link {
                id: fresh()?,
                owner: None,
                incompatible: None,
            }),
        })
    }

    /// Takes over the terminals of the service before this one. They start afresh when it fails, as the
    /// restart itself must succeed.
    pub async fn inherit(&self, handoff: &Handoff, now: u64) -> Outcome<()> {
        let stale = |text| Trouble::new(Kind::Registration, text);
        if handoff.expires_at <= now {
            return Err(stale("PTY restart handoff expired"));
        }
        let name = handoff.directory.file_name();
        let name = name
            .and_then(|name| name.to_str())
            .ok_or_else(|| stale("PTY restart handoff names no folder"))?;
        let found = discover(&handoff.directory).await?;
        if found.instance_id != handoff.instance {
            return Err(stale("PTY restart daemon changed"));
        }
        let owner = match claim(found.clone(), Some(&handoff.ticket)).await {
            Ok(owner) => owner,
            Err(failed) => {
                let _ = found.ask(&json!({"op":"shutdown"})).await;
                return Err(failed);
            }
        };
        let mut link = self.link.lock().await;
        link.id = name.to_owned();
        link.owner = Some(owner);
        Ok(())
    }

    async fn connect(&self, start: bool) -> Outcome<Registration> {
        let mut link = self.link.lock().await;
        if let Some(owner) = link.owner.as_ref().filter(|owner| owner.alive()) {
            return Ok(owner.registration.clone());
        }
        link.owner = None;
        let found = discover(&self.root.join(&link.id)).await;
        let owner = match found {
            Ok(found) => claim(found, None).await?,
            Err(failed) if !start || failed.kind != Kind::Connect => return Err(failed),
            Err(_) => {
                if let Some(known) = &link.incompatible {
                    return Err(known.clone());
                }
                self.start(&mut link).await?
            }
        };
        let registration = owner.registration.clone();
        link.owner = Some(owner);
        Ok(registration)
    }

    async fn start(&self, link: &mut Link) -> Outcome<Owner> {
        let failed = match self.spawn(link).await {
            Ok(owner) => return Ok(owner),
            Err(failed) => failed,
        };
        if failed.kind == Kind::Spawn || link.incompatible.is_some() {
            return Err(failed);
        }
        // One that does not answer, or that another version left, can still hold the folder.
        eprintln!(
            "ArcCode starts opencode-pty in a new folder: {}",
            failed.message
        );
        link.id = fresh()?;
        self.spawn(link).await
    }

    async fn spawn(&self, link: &mut Link) -> Outcome<Owner> {
        let failed = |failed: std::io::Error| Trouble::new(Kind::Spawn, failed);
        // It makes its own folder.
        let mut child = tokio::process::Command::new(&self.executable)
            .args(["daemon", "--runtime-dir"])
            .arg(&self.root)
            .args(["--name", &link.id])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // What stops this service must not stop the terminals.
            .process_group(0)
            .spawn()
            .map_err(failed)?;
        let directory = self.root.join(&link.id);
        let until = Instant::now() + PATIENCE;
        let mut last = Trouble::new(Kind::Connect, "opencode-pty did not become ready");
        while Instant::now() < until && child.try_wait().map_err(failed)?.is_none() {
            let found = match discover(&directory).await {
                Ok(found) => claim(found, None).await,
                Err(failed) => Err(failed),
            };
            match found {
                Ok(owner) => return Ok(owner),
                Err(failed) if failed.kind == Kind::Protocol && failed.pid == child.id() => {
                    link.incompatible = Some(failed.clone());
                    last = failed;
                    break;
                }
                Err(failed) => last = failed,
            }
            sleep(PAUSE).await;
        }
        let _ = child.start_kill();
        Err(last)
    }

    async fn forget(&self, stale: &Registration) {
        let mut link = self.link.lock().await;
        let same = link.owner.as_ref().is_some_and(|owner| {
            let own = &owner.registration;
            own.instance_id == stale.instance_id && own.token == stale.token
        });
        if same {
            link.owner = None;
        }
    }

    async fn attempt(&self, request: &Value, start: bool) -> Outcome<Value> {
        let registration = self.connect(start).await?;
        let reply = registration.ask(request).await;
        if let Err(failed) = &reply
            && matches!(failed.kind, Kind::Registration | Kind::Connect)
        {
            self.forget(&registration).await;
        }
        reply
    }

    /// Asks it something, and with `start` runs it first when it does not run.
    pub async fn request(&self, request: &Value, start: bool) -> Outcome<Value> {
        match self.attempt(request, start).await {
            Err(failed) if failed.kind == Kind::Registration => self.attempt(request, start).await,
            Err(failed) if failed.kind == Kind::Connect && start => {
                self.attempt(request, true).await
            }
            reply => reply,
        }
    }

    /// Asks it something, or answers nothing when it does not run.
    pub async fn running(&self, request: &Value) -> Outcome<Option<Value>> {
        match self.request(request, false).await {
            Err(failed) if failed.kind == Kind::Connect => Ok(None),
            reply => reply.map(Some),
        }
    }

    pub async fn attach(&self, request: &Value) -> Outcome<Attachment> {
        let mut again = true;
        loop {
            let registration = self.connect(false).await?;
            let mut stream = registration.open().await?;
            let payload = registration.payload(request)?;
            let about = timeout(PATIENCE, exchange(&mut stream, &payload)).await;
            let about =
                about.map_err(|_| Trouble::new(Kind::Response, "opencode-pty did not attach"))?;
            match about {
                Ok(about) if about["type"] == "attached" => {
                    return Ok(Attachment {
                        about,
                        stream,
                        pending: Vec::new(),
                    });
                }
                Ok(about) => return Err(Trouble::unexpected(&about)),
                Err(failed) if failed.kind == Kind::Registration && again => {
                    again = false;
                    self.forget(&registration).await;
                }
                Err(failed) => return Err(failed),
            }
        }
    }

    /// Ends every terminal, and waits until it is gone.
    pub async fn shutdown(&self) -> Outcome<()> {
        let reply = self.running(&json!({"op":"shutdown"})).await?;
        let mut link = self.link.lock().await;
        link.owner = None;
        if reply.is_none() {
            return Ok(());
        }
        let directory = self.root.join(&link.id);
        let until = Instant::now() + PATIENCE;
        while discover(&directory).await.is_ok() {
            if Instant::now() > until {
                return Err(Trouble::new(Kind::Connect, "opencode-pty did not stop"));
            }
            sleep(PAUSE).await;
        }
        Ok(())
    }

    /// Has it wait for the next service instead of ending with this one.
    pub async fn handoff(&self) -> Outcome<Option<Handoff>> {
        let mut link = self.link.lock().await;
        let directory = self.root.join(&link.id);
        let Some(owner) = link.owner.as_mut().filter(|owner| owner.alive()) else {
            return Ok(None);
        };
        let payload = owner
            .registration
            .payload(&json!({"op":"prepare_handoff"}))?;
        let reply = timeout(PATIENCE, exchange(&mut owner.stream, &payload)).await;
        let reply = reply.unwrap_or_else(|_| {
            let text = "PTY handoff preparation timed out";
            Err(Trouble::new(Kind::Response, text))
        });
        let ticket = reply.and_then(|reply| {
            let ticket = reply["ticket"].as_str().map(str::to_owned);
            let ticket = ticket.zip(reply["expires_at"].as_u64());
            ticket.ok_or_else(|| Trouble::unexpected(&reply))
        });
        match ticket {
            Ok((ticket, expires_at)) => Ok(Some(Handoff {
                directory,
                instance: owner.registration.instance_id.clone(),
                ticket,
                expires_at,
            })),
            Err(failed) => {
                // A late answer must not be taken for that of the next request.
                link.owner = None;
                Err(failed)
            }
        }
    }
}

async fn discover(directory: &Path) -> Outcome<Registration> {
    let text = tokio::fs::read(directory.join("service.json")).await;
    let text = text.map_err(|failed| Trouble::new(Kind::Connect, failed))?;
    let found: Registration =
        serde_json::from_slice(&text).map_err(|failed| Trouble::new(Kind::Protocol, failed))?;
    if found.protocol != PROTOCOL {
        let text = format!(
            "opencode-pty protocol mismatch: daemon={}, client={PROTOCOL}",
            found.protocol
        );
        return Err(Trouble {
            pid: Some(found.pid),
            ..Trouble::new(Kind::Protocol, text)
        });
    }
    let pong = found.ask(&json!({"op":"ping"})).await?;
    if pong["type"] != "pong"
        || pong["instance_id"] != found.instance_id
        || pong["pid"] != found.pid
        || pong["protocol"] != PROTOCOL
    {
        let text = "opencode-pty registration mismatch";
        return Err(Trouble::new(Kind::Protocol, text));
    }
    Ok(found)
}

async fn claim(registration: Registration, ticket: Option<&str>) -> Outcome<Owner> {
    let mut request = json!({"op":"own","instance_id":registration.instance_id});
    if let Some(ticket) = ticket {
        request["ticket"] = json!(ticket);
    }
    let payload = registration.payload(&request)?;
    let claimed = async {
        let mut stream = registration.open().await?;
        let reply = exchange(&mut stream, &payload).await?;
        if reply["type"] != "owned" {
            return Err(Trouble::unexpected(&reply));
        }
        Ok(stream)
    };
    let late = |_| Trouble::new(Kind::Connect, "PTY ownership claim timed out");
    let stream = timeout(PATIENCE, claimed).await.map_err(late)?;
    let stream = stream.map_err(|failed| Trouble::new(Kind::Connect, failed.message))?;
    Ok(Owner {
        registration,
        stream,
    })
}
