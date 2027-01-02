//! The phones the user paired. They have an address of their own, open to the local network once a
//! phone is paired or about to be. Everything on it is TLS 1.3: the code a phone scans holds the
//! fingerprint of the certificate, so it knows this computer without any authority. A phone only
//! reaches what the app on it needs.
use super::{
    Failure, Reply, Shared, denied, failure, invalid, legible,
    lives::{self, Live},
    notices, previews, reach, read, relay, unavailable,
};
use arccode_server::{catalog::Filter, places::PASSING};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Request, State},
    http::{Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    sync::{Semaphore, watch},
};
use tokio_rustls::{TlsAcceptor, rustls};

/// The relay of ArcCode. Another can be written in the file of the phones.
const RELAY: &str = "wss://arccode-relay.soflution.com";
const LIFETIME: Duration = Duration::from_secs(300);
/// For a connection to say who it is.
const PATIENCE: Duration = Duration::from_secs(10);
const CONNECTIONS: usize = 64;
const BODY: usize = 64 * 1024 * 1024;
/// How many the app lists, and how many with the start of their last reply.
const CONVERSATIONS: i64 = 200;
pub const PREVIEWS: usize = 40;
const HOUR: u64 = 3_600_000;

#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    /// As the certificate and its key are on the wire, in base64.
    certificate: String,
    key: String,
    port: u16,
    #[serde(default)]
    phones: Vec<Phone>,
    /// Lets the phones in from anywhere, unless the user turned it off.
    #[serde(default = "yes")]
    away: bool,
    /// The usual one is not written: it can move with a new version.
    #[serde(default = "usual", skip_serializing_if = "is_usual")]
    relay: String,
    /// What this computer proves to the relay who it is with.
    #[serde(default)]
    secret: String,
}

fn yes() -> bool {
    true
}

fn usual() -> String {
    RELAY.to_owned()
}

fn is_usual(relay: &String) -> bool {
    relay == RELAY
}

#[derive(Clone, Serialize, Deserialize)]
struct Phone {
    id: String,
    name: String,
    /// The digest of what the phone signs in with.
    proof: String,
    created: u64,
    seen: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    push: Option<Push>,
    /// The phone renews subscriptions after reconnecting. Never write activity keys to disk.
    #[serde(skip)]
    lives: Vec<Live>,
}

/// How Apple finds a phone to notify it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Push {
    pub token: String,
    /// The app came from Xcode, not from the App Store.
    pub sandbox: bool,
    pub language: String,
    /// The kinds of notifications the user does not want there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub muted: Vec<String>,
}

pub type Events = tokio::sync::broadcast::Receiver<(&'static str, Arc<str>)>;

#[derive(Clone)]
pub struct Device(pub String);

pub struct Phones {
    pub temporary: Mutex<HashMap<PathBuf, String>>,
    file: PathBuf,
    kept: Mutex<Option<Kept>>,
    /// The code on the screen, for one phone.
    code: Mutex<Option<(Instant, String)>>,
    listening: Mutex<Option<tokio::task::AbortHandle>>,
    relaying: Mutex<Vec<tokio::task::AbortHandle>>,
    /// Wakes what tells lock screens.
    pub followed: tokio::sync::Notify,
    /// Changes when a phone is removed, which ends every connection. The others come back.
    cut: watch::Sender<u64>,
}

pub fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_millis() as u64
}

fn random<const N: usize>() -> Result<String, Failure> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| unavailable())?;
    Ok(BASE64.encode(bytes))
}

fn digest(bytes: &[u8]) -> String {
    BASE64.encode(Sha256::digest(bytes))
}

fn same(left: &str, right: &str) -> bool {
    left.as_bytes().ct_eq(right.as_bytes()).into()
}

/// What this computer is called by its user, and on its network.
fn names() -> (String, Option<String>) {
    let asked = |what: &str| {
        let out = std::process::Command::new("/usr/sbin/scutil")
            .args(["--get", what])
            .output()
            .ok()?;
        let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
        (!text.is_empty()).then_some(text)
    };
    let own = rustix::system::uname();
    let own = own.nodename().to_string_lossy().into_owned();
    let network = asked("LocalHostName").map(|name| format!("{name}.local"));
    (asked("ComputerName").unwrap_or(own), network)
}

impl Kept {
    /// Where a phone finds this computer when it is on another network.
    fn meeting(&self) -> Option<String> {
        let open = self.away && !self.relay.is_empty();
        let room = digest(self.secret.as_bytes());
        open.then(|| format!("{}/phone/{room}", self.relay))
    }

    fn empty() -> Self {
        Self {
            certificate: String::new(),
            key: String::new(),
            port: 0,
            phones: vec![],
            away: true,
            relay: usual(),
            secret: String::new(),
        }
    }

    /// Gives this computer what it proves to the phones who it is with.
    fn identify(&mut self) -> Result<(), Failure> {
        let made = rcgen::generate_simple_self_signed(["arccode.local".to_owned()]);
        let made = made.map_err(|_| unavailable())?;
        let mut port = [0; 2];
        getrandom::fill(&mut port).map_err(|_| unavailable())?;
        self.certificate = BASE64.encode(made.cert.der());
        self.key = BASE64.encode(made.signing_key.serialize_der());
        // Below those the system gives to outgoing connections.
        self.port = 20_000 + u16::from_le_bytes(port) % 25_000;
        Ok(())
    }

    fn acceptor(&self) -> Option<TlsAcceptor> {
        let certificate = BASE64.decode(&self.certificate).ok()?;
        let key = BASE64.decode(&self.key).ok()?;
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(key);
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .ok()?
            .with_no_client_auth()
            .with_single_cert(vec![certificate.into()], key.into())
            .ok()?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Some(TlsAcceptor::from(Arc::new(config)))
    }
}

impl Phones {
    pub fn new(folder: &std::path::Path) -> Self {
        Self {
            file: folder.join("phones.json"),
            temporary: Mutex::default(),
            kept: Mutex::default(),
            code: Mutex::default(),
            listening: Mutex::default(),
            relaying: Mutex::default(),
            followed: tokio::sync::Notify::new(),
            cut: watch::channel(0).0,
        }
    }

    /// Reads, and saves what `change` answers yes to.
    fn change<T>(&self, change: impl FnOnce(&mut Kept) -> (T, bool)) -> Result<T, Failure> {
        let mut own = super::locked(&self.kept);
        let mut kept = match own.clone() {
            Some(kept) => kept,
            None => match std::fs::read(&self.file) {
                Ok(text) => serde_json::from_slice(&text).map_err(|_| unreadable())?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => Kept::empty(),
                Err(_) => return Err(unreadable()),
            },
        };
        // An earlier version did not have it.
        let older = kept.secret.is_empty();
        if older {
            kept.secret = random::<32>()?;
        }
        let (answer, save) = change(&mut kept);
        if save || older && !kept.key.is_empty() {
            let text = serde_json::to_string(&kept).map_err(|_| unavailable())?;
            super::service::replace(&self.file, &text).map_err(|_| unavailable())?;
        }
        *own = Some(kept);
        Ok(answer)
    }

    fn redeem(&self, code: &str) -> bool {
        let mut own = super::locked(&self.code);
        let good = own
            .as_ref()
            .is_some_and(|(until, own)| *until > Instant::now() && same(own, code));
        if good {
            *own = None;
        }
        good
    }

    /// The phone that signs in this way.
    fn known(&self, token: &str) -> Option<String> {
        let proof = digest(token.as_bytes());
        let found = self.change(|kept| {
            let found = kept.phones.iter_mut().find(|own| same(&own.proof, &proof));
            let Some(found) = found else {
                return (None, false);
            };
            let old = now().saturating_sub(found.seen) > HOUR;
            if old {
                found.seen = now();
            }
            (Some(found.id.clone()), old)
        });
        found.ok().flatten()
    }

    /// Leaves the relay.
    fn apart(&self) {
        let relaying = std::mem::take(&mut *super::locked(&self.relaying));
        relaying.iter().for_each(tokio::task::AbortHandle::abort);
    }

    pub fn stop(&self) {
        if let Some(listening) = super::locked(&self.listening).take() {
            listening.abort();
        }
        self.apart();
        self.cut.send_modify(|times| *times += 1);
    }
}

fn unreadable() -> Failure {
    let text = "The list of paired phones cannot be read";
    failure(
        StatusCode::SERVICE_UNAVAILABLE,
        "ServiceUnavailableError",
        text,
    )
}

/// Opens the address if a phone is paired.
pub fn begin(host: &Shared) {
    match host.phones.change(|kept| (!kept.phones.is_empty(), false)) {
        Ok(true) => listen(host),
        Ok(false) => {}
        Err(Failure(_, why)) => {
            let why = why["message"].as_str().unwrap_or_default();
            eprintln!("ArcCode does not answer phones: {why}");
        }
    }
}

fn listen(host: &Shared) {
    follow(host);
    let mut listening = super::locked(&host.phones.listening);
    if listening.as_ref().is_some_and(|own| !own.is_finished()) || reach::denied(host).is_some() {
        return;
    }
    let Ok(kept) = host.phones.change(|kept| (kept.clone(), false)) else {
        return;
    };
    let Some(acceptor) = kept.acceptor() else {
        eprintln!("ArcCode does not answer phones: their certificate cannot be used");
        return;
    };
    // It must not keep the service from ending.
    let host = Arc::downgrade(host);
    *listening = Some(
        tokio::spawn(async move {
            let listener = loop {
                match TcpListener::bind((std::net::Ipv4Addr::UNSPECIFIED, kept.port)).await {
                    Ok(listener) => break listener,
                    // The service before this one may still have it.
                    Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
                }
            };
            let room = Arc::new(Semaphore::new(CONNECTIONS));
            loop {
                let Ok(place) = room.clone().acquire_owned().await else {
                    return;
                };
                let Ok((stream, _)) = listener.accept().await else {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let Some(host) = host.upgrade() else { return };
                let _ = stream.set_nodelay(true);
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    serve(host, acceptor, stream).await;
                    drop(place);
                });
            }
        })
        .abort_handle(),
    );
}

fn follow(host: &Shared) {
    let mut relaying = super::locked(&host.phones.relaying);
    if !relaying.is_empty() || reach::denied(host).is_some() {
        return;
    }
    let way = host.phones.change(|kept| {
        let way = relay::Way {
            url: kept.relay.clone(),
            secret: kept.secret.clone(),
        };
        (kept.meeting().map(|_| way), false)
    });
    if let Ok(Some(way)) = way {
        let own = Arc::downgrade(host);
        let notices = notices::follow(own.clone(), host.feed.events());
        let lives = lives::show(own.clone(), host.feed.events());
        *relaying = vec![
            tokio::spawn(relay::keep(own, way)).abort_handle(),
            tokio::spawn(notices).abort_handle(),
            tokio::spawn(lives).abort_handle(),
        ];
    }
}

/// A phone that came by the relay.
pub async fn welcome<S>(host: Shared, stream: S)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let kept = host.phones.change(|kept| (kept.acceptor(), false));
    if let Ok(Some(acceptor)) = kept {
        serve(host, acceptor, stream).await;
    }
}

async fn serve<S>(host: Shared, acceptor: TlsAcceptor, stream: S)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut cut = host.phones.cut.subscribe();
    let accepted = tokio::select! {
        accepted = tokio::time::timeout(PATIENCE, acceptor.accept(stream)) => accepted,
        _ = cut.changed() => return,
    };
    let Ok(Ok(stream)) = accepted else { return };
    let app = router(host);
    let serving = hyper::server::conn::http1::Builder::new()
        .timer(hyper_util::rt::TokioTimer::new())
        .header_read_timeout(PATIENCE * 6)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(app));
    tokio::select! { _ = serving => {}, _ = cut.changed() => {} }
}

fn router(host: Shared) -> Router {
    super::routes(&host)
        .layer(axum::extract::DefaultBodyLimit::max(BODY))
        .layer(middleware::from_fn_with_state(host.clone(), admit))
        .with_state(host)
}

/// What the app on a phone uses, and nothing else of this computer.
fn offered(method: &Method, path: &str) -> bool {
    let Some(path) = path.strip_prefix("/api/") else {
        return false;
    };
    let parts = path.split('/').collect::<Vec<_>>();
    match *method {
        Method::GET => matches!(
            parts[..],
            ["info" | "project" | "session" | "event" | "model" | "agent" | "form"]
                | ["model", "default"]
                | ["permission", "request"]
                | ["session", _]
                | [
                    "session",
                    _,
                    "message" | "inbox" | "permission" | "form" | "diff"
                ]
                | ["experimental", "phone", "project", _, "files" | "branch"]
                | ["experimental", "phone", "home" | "setup"]
                | ["experimental", "limits" | "spent"]
        ),
        Method::PATCH => matches!(
            parts[..],
            ["session", _, "inbox", _] | ["experimental", "phone", "session", _]
        ),
        Method::POST => matches!(
            parts[..],
            ["session"]
                | ["session", _, "prompt" | "interrupt" | "view" | "model"]
                | ["session", _, "permission" | "form", _, "reply"]
                | ["session", _, "revert", "stage"]
                | ["experimental", "location", "scratch"]
                | [
                    "experimental",
                    "phone",
                    "session",
                    _,
                    "guard" | "project" | "btw"
                ]
                | ["experimental", "phone", "project", _, "copy"]
                | ["experimental", "point"]
                | ["experimental", "point", _, "answer"]
        ),
        Method::DELETE => matches!(
            parts[..],
            ["session", _]
                | ["session", _, "revert"]
                | ["session", _, "form" | "inbox", _]
                | ["experimental", "point", _]
        ),
        _ => false,
    }
}

async fn admit(State(host): State<Shared>, mut req: Request, next: Next) -> Response {
    let mut response = match enter(&host, &mut req) {
        Ok(Entry::Use) => {
            let path = req.uri().path();
            let sid = path
                .strip_prefix("/api/session/")
                .or_else(|| path.strip_prefix("/api/experimental/phone/session/"));
            if let Some(sid) = sid.and_then(|path| path.split('/').next()) {
                if sid.contains('%') {
                    return denied().into_response();
                }
                let owner = sid.to_owned();
                let home = host
                    .read(move |db| db.session_home(&owner).map_err(|_| unavailable()))
                    .await;
                match home {
                    Err(error) => return error.into_response(),
                    Ok(Some((project, directory))) if project.starts_with(PASSING) => {
                        let caller = req.extensions().get::<Device>().map(|own| &own.0);
                        if path.ends_with("/project")
                            || super::locked(&host.phones.temporary).get(&directory) != caller
                        {
                            return denied().into_response();
                        }
                    }
                    _ => {}
                }
            }
            legible(next.run(req).await).await
        }
        Ok(Entry::Join) => join(&host, req).await.into_response(),
        Ok(Entry::Push(id)) => reachable(&host, &id, req).await.into_response(),
        Ok(Entry::Live(id)) => lives::follow(&host, &id, req).await.into_response(),
        Ok(Entry::Leave(id)) => remove(State(host), Path(id)).await.into_response(),
        Err(refused) => refused.into_response(),
    };
    let headers = response.headers_mut();
    let value = axum::http::HeaderValue::from_static("no-store");
    headers.insert(header::CACHE_CONTROL, value);
    response
}

enum Entry {
    Use,
    /// A new phone asks to be paired.
    Join,
    /// This one asks to be forgotten.
    Leave(String),
    /// This one says how to notify it.
    Push(String),
    /// Its lock screen follows a conversation, or stops.
    Live(String),
}

fn enter(host: &Shared, req: &mut Request) -> Result<Entry, Failure> {
    if let Some(refused) = reach::denied(host) {
        return Err(refused);
    }
    if req.method() == Method::POST && req.uri().path() == "/pair" {
        return Ok(Entry::Join);
    }
    let token = req.headers_mut().remove(header::AUTHORIZATION);
    let token = token.as_ref().and_then(|own| own.to_str().ok());
    let token = token.and_then(|own| own.strip_prefix("Bearer "));
    let id = token.and_then(|own| host.phones.known(own));
    let id = id.ok_or_else(denied)?;
    if req.method() == Method::POST && req.uri().path() == "/leave" {
        return Ok(Entry::Leave(id));
    }
    if req.method() == Method::PUT && req.uri().path() == "/push" {
        return Ok(Entry::Push(id));
    }
    if req.method() == Method::PUT && req.uri().path() == "/live" {
        return Ok(Entry::Live(id));
    }
    if offered(req.method(), req.uri().path()) {
        req.extensions_mut().insert(Device(id));
        return Ok(Entry::Use);
    }
    let text = "Phones cannot do this";
    Err(failure(StatusCode::FORBIDDEN, "ForbiddenError", text))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Joining {
    code: String,
    name: String,
}

async fn join(host: &Shared, req: Request<Body>) -> Reply {
    let body = axum::body::to_bytes(req.into_body(), 4096).await;
    let body = body.map_err(|_| invalid())?;
    let asked = serde_json::from_slice::<Joining>(&body).map_err(|_| invalid())?;
    let name = asked.name.chars().filter(|own| !own.is_control());
    let name = name.take(60).collect::<String>().trim().to_owned();
    if name.is_empty() {
        return Err(invalid());
    }
    if !host.phones.redeem(&asked.code) {
        return Err(denied());
    }
    let (id, token) = (random::<12>()?, random::<32>()?);
    let phone = Phone {
        id: id.clone(),
        name,
        proof: digest(token.as_bytes()),
        created: now(),
        seen: now(),
        push: None,
        lives: vec![],
    };
    host.phones.change(|kept| (kept.phones.push(phone), true))?;
    Ok(Json(json!({"id":id,"token":token,"computer":names().0})))
}

/// Everything the first screen of the app shows, in one answer.
pub async fn home(State(host): State<Shared>, phone: Option<axum::Extension<Device>>) -> Reply {
    let mut data = overview(&host, PREVIEWS, phone.map(|own| own.0.0)).await?;
    let points = host.read(|db| db.all_points().map_err(|_| unavailable()));
    data["points"] = json!(points.await?);
    data["relay"] = json!(host.phones.change(|kept| (kept.meeting(), false))?);
    Ok(Json(json!({"data":data})))
}

/// The conversations and what they wait for, the first ones with the start of their last reply.
pub async fn overview(
    host: &Shared,
    previewed: usize,
    phone: Option<String>,
) -> Result<Value, Failure> {
    let private = super::locked(&host.phones.temporary)
        .iter()
        .filter(|(_, owner)| Some(*owner) == phone.as_ref())
        .map(|(folder, _)| folder.clone())
        .collect::<HashSet<_>>();
    let (running, mut waiting) = {
        let live = host.live()?.lock().await;
        let running = live.working().into_iter().collect::<HashSet<_>>();
        let requests = live.permissions.all();
        let requests = requests.map(|own| {
            let text = &own["metadata"]["command"];
            let text = if text.is_string() { text } else { &own["resources"][0] };
            json!({"kind":"permission","id":own["id"],"sessionID":own["sessionID"],"action":own["action"],"text":text})
        });
        (running, requests.collect::<Vec<_>>())
    };
    let forms = host.forms.all();
    waiting.extend(forms.iter().map(|own| {
        let first = &own["fields"][0];
        let text = if first["description"].is_string() {
            &first["description"]
        } else {
            &first["title"]
        };
        // One choice can be made from the list. More are answered in the conversation.
        let choices = first["options"].as_array().map_or(0, Vec::len);
        let one = own["fields"].as_array().is_some_and(|all| all.len() == 1);
        let short = one && first["type"] == "string" && (1..=4).contains(&choices);
        json!({"kind":"form","id":own["id"],"sessionID":own["sessionID"],"text":text,
            "field":short.then(|| json!({"key":first["key"],"options":first["options"]}))})
    }));
    let data = host.read(move |db| {
        let filter = Filter {
            limit: Some(CONVERSATIONS),
            roots: true,
            archived: Some(false),
            passing: !private.is_empty(),
            ..Default::default()
        };
        let rows = db.sessions(&filter).map_err(|_| unavailable())?;
        let children = db.phone_missions(&rows).map_err(|_| unavailable())?;
        let parents = children.iter().filter_map(|row| Some((row["id"].as_str()?,row["parent_id"].as_str()?))).collect::<HashMap<_,_>>();
        // Bubble requests only along the same links the phone can actually open.
        let mut asked = HashMap::<String, Vec<Value>>::new();
        for item in waiting {
            let Some(mut sid) = item["sessionID"].as_str() else {continue};
            while let Some(&parent) = parents.get(sid) {
                asked.entry(sid.to_owned()).or_default().push(item.clone());
                sid = parent;
            }
            asked.entry(sid.to_owned()).or_default().push(item);
        }
        let mut missions = HashMap::<String, Vec<Value>>::new();
        let mut descendants = HashMap::<String, Vec<Value>>::new();
        for child in children {
            let Some(root) = child["root_id"].as_str() else {continue};
            let Some(parent) = child["parent_id"].as_str() else { continue };
            let Some(id) = child["id"].as_str() else { continue };
            let waiting = asked.remove(id).unwrap_or_default();
            let busy = running.contains(id);
            // Keep the wire format flat and direct missions compatible with earlier phones.
            let group = if parent == root { &mut missions } else { &mut descendants };
            group.entry(root.to_owned()).or_default().push(json!({
                "id":id,"parentID":parent,"title":child["title"],"projectID":child["project_id"],"directory":child["directory"],
                "model":child["model"],"updated":child["time_updated"],"idle":child["time_idle"],"running":busy,
                "unread":!busy && child["time_idle"].as_i64()>child["time_viewed"].as_i64(),
                "failed":child["idle_outcome"]=="failed","waiting":waiting
            }));
        }
        let mut sessions = Vec::with_capacity(rows.len());
        for (at, row) in rows.into_iter().enumerate() {
            let own = read::session_info(row);
            let sid = own["id"].as_str().unwrap_or_default();
            let time = &own["time"];
            let unread = time["idle"].as_i64() > time["viewed"].as_i64();
            let project = own["projectID"].as_str().unwrap_or_default();
            let passing = project.starts_with(PASSING);
            if passing && !own["location"]["directory"].as_str().is_some_and(|path| private.contains(std::path::Path::new(path))) { continue; }
            let preview = (!passing && at < previewed).then(|| previews::one(db, sid)).transpose()?;
            sessions.push(json!({"id":sid,"title":own["title"],"projectID":project,
                "missions":missions.remove(sid),
                "descendants":descendants.remove(sid),
                "chat":project.starts_with("scratch-") && !project.starts_with("scratch-code-"),
                "passing":project.starts_with(PASSING),"model":own["model"],
                "directory":own["location"]["directory"],"updated":time["updated"],"idle":time["idle"],
                "running":running.contains(sid),"unread":unread,
                "revert":own["revert"]["messageID"],"waiting":asked.remove(sid).unwrap_or_default(),"preview":preview.flatten()}));
        }
        let projects = db.projects(false).map_err(|_| unavailable())?;
        let projects = projects.into_iter().map(read::project).collect::<Vec<_>>();
        Ok(json!({"sessions":sessions,"projects":projects}))
    });
    data.await
}

async fn reachable(host: &Shared, id: &str, req: Request) -> Reply {
    let body = axum::body::to_bytes(req.into_body(), 4096).await;
    let push = body.ok().and_then(|own| serde_json::from_slice(&own).ok());
    let push: Push = push.ok_or_else(invalid)?;
    let good = (32..=256).contains(&push.token.len())
        && push.token.bytes().all(|own| own.is_ascii_hexdigit())
        && push.language.len() == 2
        && push.muted.len() < 8
        && push.muted.iter().all(|own| own.len() < 16);
    if !good {
        return Err(invalid());
    }
    host.phones.change(|kept| {
        let own = kept.phones.iter_mut().find(|own| own.id == id);
        let old = own.map(|own| own.push.replace(push.clone()));
        ((), old.is_some_and(|old| old != Some(push)))
    })?;
    Ok(Json(json!({})))
}

#[derive(PartialEq)]
pub enum Told {
    Yes,
    /// Apple knows nobody there any more.
    Gone,
    No,
}

async fn told(kept: &Kept, http: &reqwest::Client, asked: &Value) -> Told {
    let url = format!("{}/push", kept.relay.replacen("ws", "http", 1));
    let asked = http.post(&url).bearer_auth(&kept.secret).json(asked);
    match asked.send().await.map(|own| own.status()) {
        Ok(StatusCode::GONE) => Told::Gone,
        Ok(status) if status.is_success() => Told::Yes,
        _ => Told::No,
    }
}

/// The lock screens that follow a conversation, with their phones.
pub fn lives(host: &Shared) -> Vec<(String, Live)> {
    let all = host.phones.change(|kept| {
        let all = kept.phones.iter();
        let all = all.flat_map(|own| own.lives.iter().map(|live| (own.id.clone(), live.clone())));
        (all.collect(), false)
    });
    all.unwrap_or_default()
}

/// Replaces what a phone follows of a conversation. Without `live`, it stops.
pub fn relive(host: &Shared, id: &str, session: &str, live: Option<Live>) -> Result<(), Failure> {
    host.phones.change(|kept| {
        if let Some(own) = kept.phones.iter_mut().find(|own| own.id == id) {
            own.lives.retain(|own| own.session != session);
            own.lives.extend(live);
            // iOS shows no more of one app.
            let over = own.lives.len().saturating_sub(5);
            own.lives.drain(..over);
        }
        ((), false)
    })
}

pub async fn show_live(host: &Shared, http: &reqwest::Client, asked: &Value) -> Told {
    match host.phones.change(|kept| (kept.clone(), false)) {
        Ok(kept) => told(&kept, http, asked).await,
        Err(_) => Told::No,
    }
}

/// Has the relay tell the phones one of its sentences.
pub async fn notify(host: &Shared, http: &reqwest::Client, sentence: &str, session: &str) {
    let Ok(kept) = host.phones.change(|kept| (kept.clone(), false)) else {
        return;
    };
    for phone in &kept.phones {
        let push = phone.push.as_ref();
        let Some(push) = push.filter(|own| !own.muted.iter().any(|kind| kind == sentence)) else {
            continue;
        };
        // The app was removed from the phone, or never notifies again.
        if told(&kept, http, &notices::asked(push, sentence, session)).await == Told::Gone {
            let _ = host.phones.change(|kept| {
                let own = kept.phones.iter_mut().find(|own| own.id == phone.id);
                (own.map(|own| own.push = None), true)
            });
        }
    }
}

pub async fn list(State(host): State<Shared>) -> Reply {
    let kept = host.phones.change(|kept| (kept.clone(), false))?;
    let phones = kept
        .phones
        .iter()
        .map(|own| json!({"id":own.id,"name":own.name,"created":own.created,"seen":own.seen}));
    let mut said = json!({"data":phones.collect::<Vec<Value>>()});
    if !kept.relay.is_empty() {
        said["away"] = kept.away.into();
    }
    Ok(Json(said))
}

#[derive(Deserialize)]
pub struct Away {
    on: bool,
}

/// Whether the phones can come from another network.
pub async fn away(State(host): State<Shared>, Json(asked): Json<Away>) -> Reply {
    let listens = host.phones.change(|kept| {
        kept.away = asked.on;
        (!kept.phones.is_empty(), true)
    })?;
    if !asked.on {
        host.phones.apart();
        host.phones.cut.send_modify(|times| *times += 1);
    } else if listens {
        follow(&host);
    }
    Ok(Json(json!({})))
}

/// What a phone scans to know this computer and be known by it. It works once.
pub async fn code(State(host): State<Shared>) -> Reply {
    if let Some(refused) = reach::denied(&host) {
        return Err(refused);
    }
    let kept = host.phones.change(|kept| {
        let new = kept.key.is_empty();
        let done = if new { kept.identify() } else { Ok(()) };
        let save = new && done.is_ok();
        (done.map(|()| kept.clone()), save)
    })??;
    let certificate = BASE64.decode(&kept.certificate);
    let certificate = certificate.map_err(|_| unreadable())?;
    let code = random::<16>()?;
    *super::locked(&host.phones.code) = Some((Instant::now() + LIFETIME, code.clone()));
    listen(&host);
    close(&host);
    let (name, network) = names();
    let numbers = reach::networks().filter(|own| own.is_ipv4());
    // The name still leads here when the network gives this computer another number.
    let hosts = network
        .into_iter()
        .chain(numbers.map(|own| own.to_string()));
    let text = json!({"arccode":1,"name":name,"hosts":hosts.collect::<Vec<_>>(),"port":kept.port,
        "key":digest(&certificate),"code":code,"relay":kept.meeting()});
    Ok(Json(
        json!({"text":text.to_string(),"expires_in":LIFETIME.as_secs()}),
    ))
}

pub async fn remove(State(host): State<Shared>, Path(id): Path<String>) -> Reply {
    let gone = host.phones.change(|kept| {
        let before = kept.phones.len();
        kept.phones.retain(|own| own.id != id);
        let gone = kept.phones.len() < before;
        (gone, gone)
    })?;
    if !gone {
        let text = "This phone is not paired";
        return Err(failure(StatusCode::NOT_FOUND, "NotFoundError", text));
    }
    host.phones.cut.send_modify(|times| *times += 1);
    close(&host);
    Ok(Json(json!({})))
}

/// Closes the address later when nobody is left to answer. A phone that was just removed comes
/// back before that, and is told.
fn close(host: &Shared) {
    let host = Arc::downgrade(host);
    tokio::spawn(async move {
        tokio::time::sleep(LIFETIME + Duration::from_secs(1)).await;
        let Some(host) = host.upgrade() else { return };
        let shown = super::locked(&host.phones.code)
            .as_ref()
            .is_some_and(|(until, _)| *until > Instant::now());
        let none = host.phones.change(|kept| (kept.phones.is_empty(), false));
        if !shown && none.unwrap_or_default() {
            host.phones.stop();
        }
    });
}
