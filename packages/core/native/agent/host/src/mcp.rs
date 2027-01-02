//! The MCP servers of one project: their connections, what they offer to models, and their routes.
//! Behaves as `packages/core/src/mcp` does.
use super::{
    Failure, Host, Reply, Shared,
    codemode::{Inventory, Item},
    events::Feed,
    failure,
    forms::Forms,
    invalid,
    policies::{Action, BLOCKED, Policies},
    terminal::Scope,
    unavailable,
};
use access::Access;
use arccode_server::instructions::Seen;
use ask::Desk;
use axum::{
    Json,
    extract::{Path, Query, State as Extract},
    http::{HeaderMap, StatusCode},
};
use client::{Client, Kind, Launch, Protocol, Refused};
use futures_util::future::join_all;
use links::Link;
use oauth::Target;
pub use run::CHOICE;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use skills::Served;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, PoisonError, Weak},
    time::Duration,
};
use tokio::{
    sync::{OwnedMutexGuard, Semaphore, mpsc, watch},
    time::{Instant, sleep, timeout, timeout_at},
};

mod access;
pub mod accounts;
mod ask;
mod client;
mod content;
mod direct;
mod offered;
pub use direct::Route;
pub mod details;
pub mod guidance;
pub mod hosted;
pub mod known;
pub mod links;
pub mod oauth;
mod run;
mod shield;
pub mod skills;
mod web;
pub use run::{execute, nested};

/// How long a model call may wait for a server that is still connecting, counted from when it began.
const PATIENCE: Duration = Duration::from_secs(2);
/// Servers announce changes in bursts.
const BURST: Duration = Duration::from_millis(100);

#[derive(Deserialize, Clone, Copy, Default)]
#[serde(deny_unknown_fields)]
pub struct Timeouts {
    pub startup: Option<u64>,
    pub catalog: Option<u64>,
    pub execution: Option<u64>,
}

impl Timeouts {
    pub fn over(self, base: Self) -> Self {
        Self {
            startup: self.startup.or(base.startup),
            catalog: self.catalog.or(base.catalog),
            execution: self.execution.or(base.execution),
        }
    }
    fn startup(self) -> Duration {
        Duration::from_millis(self.startup.unwrap_or(30_000))
    }
    fn catalog(self) -> Duration {
        Duration::from_millis(self.catalog.unwrap_or(30_000))
    }
    fn execution(self) -> Duration {
        Duration::from_millis(self.execution.unwrap_or(12 * 60 * 60 * 1000))
    }
}

#[derive(Deserialize, Clone)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Config {
    Local {
        command: Vec<String>,
        cwd: Option<String>,
        #[serde(default)]
        environment: BTreeMap<String, String>,
        #[serde(default)]
        disabled: bool,
        /// Whether its tools are offered through `execute`, as they are unless this says no.
        codemode: Option<bool>,
        #[serde(default)]
        timeout: Timeouts,
        protocol: Option<Protocol>,
    },
    Remote {
        url: String,
        #[serde(default)]
        headers: HashMap<String, String>,
        oauth: Option<Accounts>,
        identity: Option<String>,
        codemode: Option<bool>,
        #[serde(default)]
        disabled: bool,
        #[serde(default)]
        timeout: Timeouts,
        protocol: Option<Protocol>,
    },
}

/// How a remote server signs in. `false` stands for never.
#[derive(Deserialize, Clone)]
#[serde(untagged)]
pub enum Accounts {
    Offered(bool),
    With(oauth::Settings),
}

impl Config {
    pub fn disabled(&self) -> bool {
        match self {
            Self::Local { disabled, .. } | Self::Remote { disabled, .. } => *disabled,
        }
    }

    fn coded(&self) -> bool {
        match self {
            Self::Local {
                codemode, command, ..
            } => codemode.unwrap_or_else(|| {
                // This one runs programs itself.
                !command.starts_with(&["executor".into(), "mcp".into()])
            }),
            Self::Remote { codemode, url, .. } => codemode.unwrap_or_else(|| {
                let own = url.strip_prefix("https://executor.sh/");
                let own = own.and_then(|own| own.trim_end_matches('/').strip_suffix("/mcp"));
                own.is_none_or(|own| own.is_empty() || own.contains('/'))
            }),
        }
    }
}

/// The `mcp` part of the configuration.
#[derive(Deserialize, Default, Clone)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(skip)]
    direct: Option<String>,
    #[serde(skip)]
    credentials: BTreeMap<String, String>,
    /// The accounts behind some of the servers.
    #[serde(skip)]
    links: BTreeMap<String, Link>,
    #[serde(default)]
    pub timeout: Timeouts,
    #[serde(default)]
    pub servers: BTreeMap<String, Config>,
}

impl Settings {
    /// Both, where these settings win.
    pub fn over(self, base: Self) -> Self {
        let mut servers = base.servers;
        servers.extend(self.servers);
        Self {
            timeout: self.timeout.over(base.timeout),
            servers,
            direct: None,
            credentials: BTreeMap::new(),
            links: BTreeMap::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.servers.is_empty()
    }
}

pub struct Tool {
    /// The name models use, unique in the project.
    pub name: String,
    /// The name the server knows.
    own: String,
    definition: Value,
    /// What it says it returns.
    output: Option<Value>,
    /// What its account decides in place of the model.
    fixed: Vec<String>,
}

impl Tool {
    /// Takes away what its account decides.
    fn settle(mut self, link: &Link) -> Self {
        let schema = &mut self.definition["function"]["parameters"];
        for name in link.fixed.keys() {
            let fields = schema.get_mut("properties").and_then(Value::as_object_mut);
            if fields.and_then(|fields| fields.remove(name)).is_none() {
                continue;
            }
            if let Some(needed) = schema.get_mut("required").and_then(Value::as_array_mut) {
                needed.retain(|own| own != name);
            }
            self.fixed.push(name.clone());
        }
        self
    }
}

#[derive(Clone)]
enum Phase {
    Starting,
    Connected(Arc<Client>),
    /// Stopped until a call needs it. What it offers is known.
    Resting,
    Disabled,
    /// Waiting for the user to sign in.
    Login(String),
    Failed(String),
}

#[derive(Clone, Copy)]
struct Retry {
    failures: u32,
    at: Instant,
}

#[derive(Clone)]
struct State {
    phase: Phase,
    started: Instant,
    /// When a failed server may be tried again. Only a request that needs it does.
    retry: Option<Retry>,
    /// The last list. It outlives a lost connection, which the next call restores.
    tools: Option<Arc<Vec<Tool>>>,
    instructions: Option<String>,
    /// Whether it has resources to read.
    resources: bool,
    /// The last list, kept as the tools are. Nothing until there was one.
    skills: Option<Vec<Arc<Served>>>,
    /// Prompts, which are commands for the user.
    prompts: Vec<Value>,
    /// Skills the server confirmed without listing them.
    confirmed: Vec<Arc<Served>>,
    /// Whether it ever connected.
    worked: bool,
}

impl State {
    /// What it offered goes together.
    fn forget(&mut self) {
        self.tools = None;
        self.instructions = None;
        self.resources = false;
        self.skills = None;
        self.confirmed.clear();
        self.prompts.clear();
    }

    /// Whether what a server offers is about to be known, on a first start or one the user asked for.
    fn unsettled(&self) -> bool {
        match self.phase {
            Phase::Starting => self.retry.is_none() && self.tools.is_none(),
            Phase::Connected(_) => self.skills.is_none(),
            _ => false,
        }
    }
}

struct Server {
    name: String,
    config: Config,
    link: Option<Link>,
    /// How many calls it is busy with, and when the last one came or ended.
    busy: Mutex<(usize, Instant)>,
    /// Set for a remote server, unless its address is wrong.
    target: Option<Result<Arc<Target>, String>>,
    /// Held while the server connects or stops.
    lock: Arc<tokio::sync::Mutex<()>>,
    /// Held while its skills are listed.
    listing: tokio::sync::Mutex<()>,
    /// Held while its prompts are.
    asking: tokio::sync::Mutex<()>,
    state: watch::Sender<State>,
}

/// Keeps a server from resting while it works.
pub struct Hold(Arc<Server>);

impl Hold {
    fn new(server: &Arc<Server>) -> Self {
        server.count(|calls| calls + 1);
        Self(server.clone())
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.count(|calls| calls.saturating_sub(1));
    }
}

impl Server {
    fn count(&self, change: impl FnOnce(usize) -> usize) {
        let mut busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        *busy = (change(busy.0), Instant::now());
    }

    /// Whether it did nothing for as long as its account lets it.
    fn idle(&self) -> bool {
        let Some(limit) = self.link.as_ref().and_then(|link| link.idle) else {
            return false;
        };
        let (calls, last) = *self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        calls == 0 && last.elapsed() >= limit && self.client().is_some()
    }

    fn new(name: String, mut config: Config, scope: Option<&str>, link: Option<Link>) -> Arc<Self> {
        let target = match &mut config {
            Config::Local { .. } => None,
            Config::Remote {
                url,
                headers,
                oauth,
                ..
            } => {
                let settings = match oauth {
                    Some(Accounts::With(settings)) => std::mem::take(settings),
                    _ => Default::default(),
                };
                let headers = HeaderMap::try_from(&*headers).map_err(|_| "Invalid MCP headers");
                let target = headers.map_err(String::from);
                // Another account of the same connector changes its name, but not its sign-in.
                let of = link.as_ref().map_or(&name, |link| &link.connector);
                let target = target.and_then(|headers| Target::new(of, url, headers, settings));
                Some(target.map(|mut target| {
                    target.name.clone_from(&name);
                    if let Some(scope) = scope {
                        target.integration.push('_');
                        target.integration.push_str(scope);
                    }
                    Arc::new(target)
                }))
            }
        };
        let known = link
            .as_ref()
            .and_then(|link| offered::known(&name, link, &config));
        let phase = match &known {
            _ if config.disabled() => Phase::Disabled,
            Some(_) => Phase::Resting,
            None => Phase::Starting,
        };
        let known = known.filter(|_| !config.disabled());
        let (tools, instructions, resources) = known.map_or_else(Default::default, |own| {
            (Some(own.tools), own.instructions, own.resources)
        });
        Arc::new(Self {
            name,
            config,
            link,
            busy: Mutex::new((0, Instant::now())),
            target,
            lock: Default::default(),
            listing: Default::default(),
            asking: Default::default(),
            state: watch::Sender::new(State {
                phase,
                started: Instant::now(),
                retry: None,
                tools,
                instructions,
                resources,
                skills: None,
                confirmed: vec![],
                prompts: vec![],
                worked: false,
            }),
        })
    }

    /// Set when the user can sign in to it.
    fn login(&self) -> Option<&Arc<Target>> {
        let never = matches!(
            self.config,
            Config::Remote {
                oauth: Some(Accounts::Offered(false)),
                ..
            } | Config::Remote {
                identity: Some(_),
                ..
            }
        );
        let target = self.target.as_ref().filter(|_| !never)?;
        target.as_ref().ok()
    }

    fn client(&self) -> Option<Arc<Client>> {
        match &self.state.borrow().phase {
            Phase::Connected(client) => Some(client.clone()),
            _ => None,
        }
    }

    fn holds(&self, client: &Arc<Client>) -> bool {
        self.client().is_some_and(|live| Arc::ptr_eq(&live, client))
    }

    fn due(&self) -> bool {
        let state = self.state.borrow();
        matches!(state.phase, Phase::Failed(_))
            && state.retry.is_some_and(|retry| Instant::now() >= retry.at)
    }

    fn unavailable(&self) -> String {
        let (name, state) = (&self.name, self.state.borrow());
        match &state.phase {
            Phase::Failed(error) if state.retry.is_some() => format!(
                "MCP server \"{name}\" lost its connection: {error}. It reconnects on the next call; try again shortly."
            ),
            Phase::Failed(error) => format!(
                "MCP server \"{name}\" is not connected: {error}. Reconnect it from the MCP settings."
            ),
            Phase::Login(_) => format!(
                "MCP server \"{name}\" requires the user to sign in. They can connect it from the MCP settings."
            ),
            Phase::Disabled => format!("MCP server \"{name}\" is disabled."),
            _ => format!("MCP server \"{name}\" is not connected."),
        }
    }
}

pub struct Servers {
    feed: Feed,
    direct: Option<PathBuf>,
    credentials: BTreeMap<String, String>,
    account_scope: Option<String>,
    forms: Forms,
    home: Option<PathBuf>,
    /// Those that clients run.
    pub clients: Arc<hosted::Clients>,
    timeout: Timeouts,
    entries: Mutex<BTreeMap<String, Arc<Server>>>,
    closing: watch::Sender<bool>,
    /// The runs that may call them.
    uses: watch::Sender<usize>,
    /// Whose accounts remote servers use, once it runs.
    host: OnceLock<Weak<Host>>,
}

/// How many accounts without a known list connect at once.
static FIRST: Semaphore = Semaphore::const_new(4);

/// Stops the accounts nobody used for a while. The next call starts them again.
async fn rest(servers: Weak<Servers>, every: Duration, mut closing: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            _ = closing.wait_for(|closing| *closing) => return,
            () = sleep(every) => {}
        }
        let Some(servers) = servers.upgrade() else {
            return;
        };
        for server in servers.all().into_iter().filter(|server| server.idle()) {
            let Some((server, _guard)) = servers.locked(&server.name).await else {
                continue;
            };
            if server.idle() {
                servers.halt(&server, Phase::Resting).await;
            }
        }
    }
}

/// Keeps the servers of a folder until a run is done with them.
pub struct Lease(Arc<Servers>);
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.uses.send_modify(|uses| *uses -= 1);
    }
}

fn missing(name: &str) -> Failure {
    Failure(
        StatusCode::NOT_FOUND,
        json!({"_tag":"McpServerNotFoundError","server":name,"message":format!("MCP server not found: {name}")}),
    )
}

fn plain(name: &str) -> String {
    let keep = |letter: char| letter.is_ascii_alphanumeric() || matches!(letter, '_' | '-');
    name.chars()
        .map(|letter| if keep(letter) { letter } else { '_' })
        .collect()
}

fn item(path: String, definition: &Value, output: Value) -> Item {
    let own = &definition["function"];
    let text = |key: &str| own[key].as_str().unwrap_or_default().to_owned();
    Item {
        path,
        id: text("name"),
        description: text("description"),
        input: own["parameters"].clone(),
        output,
        pinned: false,
        order: 0,
    }
}

/// The tools of a server as providers accept them, those its account leaves out excepted.
fn tools(server: &str, link: Option<&Link>, listed: &[Value]) -> Vec<Tool> {
    let listed = listed.iter();
    let listed = listed.filter(|item| link.is_none_or(|link| link.offers(item)));
    let listed = listed.filter(|item| link.is_none() || !offered::hides(item));
    let found = listed.filter_map(|item| tool(server, item));
    let Some(link) = link.filter(|link| !link.fixed.is_empty()) else {
        return found.collect();
    };
    found.map(|own| own.settle(link)).collect()
}

/// A listed tool as providers accept it, or nothing when it cannot be offered.
fn tool(server: &str, listed: &Value) -> Option<Tool> {
    let own = listed["name"].as_str().filter(|name| !name.is_empty())?;
    let schema = listed["inputSchema"].as_object()?;
    if schema.get("type").is_some_and(|kind| kind != "object") {
        return None;
    }
    let mut schema = schema.clone();
    schema.insert("type".into(), json!("object"));
    // Providers reject malformed fields at the top. What is nested stays as sent.
    if !schema.get("properties").is_some_and(Value::is_object) {
        schema.remove("properties");
    }
    let texts = |value: &Value| {
        value
            .as_array()
            .is_some_and(|names| names.iter().all(Value::is_string))
    };
    if !schema.get("required").is_some_and(texts) {
        schema.remove("required");
    }
    let name = format!("{}_{}", plain(server), plain(own));
    Some(Tool {
        definition: json!({"type":"function","function":{"name":name,
            "description":listed["description"].as_str().unwrap_or_default(),"parameters":schema}}),
        own: own.into(),
        name,
        output: listed
            .get("outputSchema")
            .filter(|own| own.is_object())
            .cloned(),
        fixed: vec![],
    })
}

impl Servers {
    pub fn new(
        settings: Settings,
        policies: &Policies,
        forms: Forms,
        feed: Feed,
        home: Option<PathBuf>,
        clients: Arc<hosted::Clients>,
        control: Option<&std::path::Path>,
    ) -> Arc<Self> {
        // A managed folder must never silently inherit a sign-in from another folder.
        let account_scope = control.map(|profile| {
            use sha2::{Digest, Sha256};
            let mut digest = Sha256::new()
                .chain_update(profile.as_os_str().as_encoded_bytes())
                .chain_update([0])
                .chain_update(feed.directory.as_os_str().as_encoded_bytes());
            if let Some(account) = &settings.direct {
                digest.update([0]);
                digest.update(account);
            }
            format!("{:x}", digest.finalize())
        });
        let direct = settings
            .direct
            .and(control.zip(account_scope.as_ref()))
            .map(|(root, scope)| root.join("direct").join(scope));
        let mut links = settings.links;
        let servers = settings.servers.into_iter();
        let servers = servers.filter(|(name, _)| !policies.denies(Action::Mcp, name));
        let entries = servers
            .map(|(name, config)| {
                let link = links.remove(&name);
                // An account is the same in every folder that has it, with one sign-in.
                let own = link.as_ref().map(|link| format!("connection_{}", link.id));
                let scope = own.as_deref().or(account_scope.as_deref());
                (name.clone(), Server::new(name, config, scope, link))
            })
            .collect();
        Arc::new(Self {
            feed,
            direct,
            credentials: settings.credentials,
            account_scope,
            forms,
            home,
            clients,
            timeout: settings.timeout,
            entries: Mutex::new(entries),
            closing: watch::Sender::new(false),
            uses: watch::Sender::new(0),
            host: OnceLock::new(),
        })
    }

    /// In the order they are shown.
    fn all(&self) -> Vec<Arc<Server>> {
        let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let mut servers = entries.values().cloned().collect::<Vec<_>>();
        servers.sort_by_cached_key(|server| (server.name.to_lowercase(), server.name.clone()));
        servers
    }

    fn find(&self, name: &str) -> Option<Arc<Server>> {
        let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.get(name).cloned()
    }

    fn send(&self, kind: &'static str, server: &Server) {
        // A client that hears of a server going away with the service would ask for it again.
        if !*self.closing.borrow() {
            self.feed.send(kind, &json!({"server":server.name}));
        }
    }

    /// The server under its lock, unless it was removed or replaced while waiting.
    async fn locked(&self, name: &str) -> Option<(Arc<Server>, OwnedMutexGuard<()>)> {
        loop {
            let server = self.find(name)?;
            let guard = server.lock.clone().lock_owned().await;
            if self
                .find(name)
                .is_some_and(|current| Arc::ptr_eq(&current, &server))
            {
                return Some((server, guard));
            }
        }
    }

    /// Connects every enabled server without holding anyone up.
    pub fn start(self: &Arc<Self>, host: &Shared) {
        let _ = self.host.set(Arc::downgrade(host));
        for server in self.all() {
            let servers = self.clone();
            tokio::spawn(async move {
                // Many accounts are met for the first time together.
                let _turn = match server.link {
                    Some(_) => FIRST.acquire().await.ok(),
                    None => None,
                };
                if let Some((server, _guard)) = servers.locked(&server.name).await
                    && matches!(server.state.borrow().phase, Phase::Starting)
                {
                    servers.connect(&server).await;
                }
            });
        }
        let all = self.all();
        let limits = all.iter().filter_map(|server| server.link.as_ref()?.idle);
        if let Some(shortest) = limits.min() {
            let every = shortest.clamp(BURST, Duration::from_secs(30));
            tokio::spawn(rest(Arc::downgrade(self), every, self.closing.subscribe()));
        }
    }

    /// Lets go of attempts that are still connecting.
    pub fn close(&self) {
        self.closing.send_replace(true);
    }

    pub fn lease(self: &Arc<Self>) -> Lease {
        self.uses.send_modify(|uses| *uses += 1);
        Lease(self.clone())
    }

    /// Stops them once the runs that use them have ended or gone on with others.
    pub async fn retire(self: Arc<Self>) {
        let mut uses = self.uses.subscribe();
        let _ = uses.wait_for(|uses| *uses == 0).await;
        self.stop().await;
    }

    pub async fn stop(&self) {
        self.close();
        let stopping = self.all().into_iter().map(async |server| {
            let _guard = server.lock.lock().await;
            if let Some(client) = server.client() {
                client.stop().await;
            }
        });
        join_all(stopping).await;
    }

    /// The project's folder, as servers are told.
    fn root(&self) -> String {
        let root = url::Url::from_directory_path(&self.feed.directory);
        root.map_or_else(
            |()| String::new(),
            |root| root.as_str().trim_end_matches('/').to_owned(),
        )
    }

    async fn open(
        &self,
        server: &Server,
    ) -> Result<(Client, mpsc::UnboundedReceiver<Kind>, Vec<Tool>), Refused> {
        let limits = self.limits(server);
        let limit = limits.startup();
        let desk = Arc::new(Desk::new(
            server.name.clone(),
            self.root(),
            self.forms.clone(),
        ));
        // Waiting for the keychain must not hold up anything else.
        let revealed = match &server.link {
            Some(link) => {
                let (link, config) = (link.clone(), server.config.clone());
                let work = move || link.values(&config);
                let found = tokio::task::spawn_blocking(work).await;
                let found = found.map_err(|_| Refused::Failed("The keychain stopped".into()))?;
                Some(found.map_err(Refused::Missing)?)
            }
            None => None,
        };
        let opened = match &server.config {
            Config::Local { .. } => {
                let launch = self.launch(server, desk, revealed)?;
                timeout(limit, client::open(&launch)).await
            }
            Config::Remote {
                identity: Some(_), ..
            } => {
                let text = "Signing in with an identity is not supported by this service yet";
                return Err(Refused::Missing(text.into()));
            }
            Config::Remote {
                codemode, protocol, ..
            } => {
                let target = server.target.clone().unwrap_or(Err("No address".into()));
                let target = target.map_err(Refused::Missing)?;
                let expected = self
                    .credentials
                    .get(&server.name)
                    .filter(|key| !key.is_empty());
                let direct = self.direct.is_some() && server.link.is_none();
                if direct && server.login().is_some() && expected.is_none() {
                    return Err(Refused::Login("A project account is required".into()));
                }
                let access = match (server.login(), self.host.get()) {
                    (Some(target), Some(host)) => {
                        Some(Access::new(host, target.clone(), expected).await)
                    }
                    _ => None,
                };
                if direct
                    && server.login().is_some()
                    && access.as_ref().and_then(Access::credential) != expected
                {
                    return Err(Refused::Login(
                        "A matching project account is required".into(),
                    ));
                }
                let headers = match &revealed {
                    Some(values) => HeaderMap::try_from(values)
                        .map(|mut headers: HeaderMap| {
                            headers.values_mut().for_each(|own| own.set_sensitive(true));
                            headers
                        })
                        .map_err(|_| Refused::Missing("Invalid MCP headers".into()))?,
                    None => target.headers.clone(),
                };
                let site = web::Site {
                    name: server.name.clone(),
                    url: target.url.clone(),
                    plain: codemode.unwrap_or(true),
                    headers,
                    protocol: protocol.unwrap_or(Protocol::Auto),
                    desk,
                    access: access.map(Arc::new),
                };
                timeout(limit, web::open(&site, limit)).await
            }
        };
        let (client, changes) = opened
            .map_err(|_| Refused::Failed(format!("Timed out after {} ms", limit.as_millis())))??;
        match client.tools(limits.catalog()).await {
            Ok(listed) => {
                if let Some(link) = &server.link {
                    offered::keep(link, &server.config, &listed, &client).await;
                }
                let tools = tools(&server.name, server.link.as_ref(), &listed);
                Ok((client, changes, tools))
            }
            Err(error) => {
                client.stop().await;
                Err(Refused::Failed(error))
            }
        }
    }

    fn launch(
        &self,
        server: &Server,
        desk: Arc<Desk>,
        revealed: Option<HashMap<String, String>>,
    ) -> Result<Launch, Refused> {
        let Config::Local {
            command,
            cwd,
            environment,
            protocol,
            ..
        } = &server.config
        else {
            return Err(Refused::Missing("Not a local server".into()));
        };
        let Some((program, arguments)) = command.split_first() else {
            return Err(Refused::Missing("MCP server command is empty".into()));
        };
        if let (Some(link), Some(values)) = (&server.link, revealed) {
            let home = self.home.as_deref();
            let home = home.ok_or_else(|| Refused::Missing("No home folder".into()))?;
            return link.launch(
                home,
                command,
                values,
                protocol.unwrap_or(Protocol::Auto),
                desk,
            );
        }
        let directory = match (cwd.as_deref(), &self.home) {
            (None, _) => self.feed.directory.clone(),
            (Some("~"), Some(home)) => home.clone(),
            (Some(path), Some(home)) if path.starts_with("~/") => home.join(&path[2..]),
            (Some(path), _) => self.feed.directory.join(path),
        };
        let mut environment = environment.clone();
        let directory = match &self.direct {
            Some(root) => direct::isolate(root, &server.name, &mut environment)?,
            None => directory,
        };
        Ok(Launch {
            program: program.clone(),
            arguments: arguments.to_vec(),
            directory,
            environment,
            isolated: self.direct.is_some(),
            protocol: protocol.unwrap_or(Protocol::Auto),
            desk,
        })
    }

    /// One attempt. The caller holds the server's lock.
    async fn connect(self: &Arc<Self>, server: &Arc<Server>) {
        server.state.send_modify(|state| {
            if !matches!(state.phase, Phase::Starting) {
                state.started = Instant::now();
            }
            state.phase = Phase::Starting;
        });
        self.send("mcp.status.changed", server);
        let mut closing = self.closing.subscribe();
        let opened = tokio::select! {
            biased;
            _ = closing.wait_for(|closing| *closing) => return,
            opened = self.open(server) => opened,
        };
        match opened {
            Ok((client, changes, tools)) => {
                let client = Arc::new(client);
                server.state.send_modify(|state| {
                    state.instructions = client.instructions.clone();
                    state.resources = client.resources;
                    state.tools = Some(Arc::new(tools));
                    if !client.skills {
                        state.skills = Some(vec![]);
                    }
                    state.retry = None;
                    state.phase = Phase::Connected(client.clone());
                    state.worked = true;
                });
                self.study(server, &client);
                self.inquire(server, &client);
                if let Some(host) = self.host.get().and_then(Weak::upgrade) {
                    let (server, client) = (server.clone(), client.clone());
                    tokio::spawn(async move {
                        known::learn(&host, &server.name, &server.config, &client).await;
                    });
                }
                tokio::spawn(self.clone().follow(server.clone(), client, changes));
                self.send("mcp.tools.changed", server);
                self.send("mcp.resources.changed", server);
            }
            Err(refused) => {
                let local = server.target.is_none();
                let worked = server.state.borrow().worked;
                // The tools go, the server's own reason to try again, and what is shown.
                let (gone, answered, phase) = match refused {
                    // A remote server that worked has only restarted.
                    Refused::Missing(error) => (local || !worked, true, Phase::Failed(error)),
                    Refused::Login(error) => (true, true, Phase::Login(error)),
                    Refused::Answered(error) => (false, true, Phase::Failed(error)),
                    Refused::Failed(error) => (false, false, Phase::Failed(error)),
                };
                eprintln!("ArcCode could not connect to MCP server {}.", server.name);
                let mut lost = false;
                server.state.send_modify(|state| {
                    let failures = state.retry.map_or(0, |retry| retry.failures) + 1;
                    // A server that worked is tried again on each call that needs it, others ever less often.
                    let wait = match (&state.tools, failures) {
                        _ if gone => None,
                        (None, _) if answered => None,
                        (Some(_), failures) => Some((1 << (failures - 1).min(4)).min(10)),
                        (None, 1..=6) => Some(2 * 4_u64.pow(failures - 1)),
                        (None, _) => None,
                    };
                    state.retry = wait.map(|wait| Retry {
                        failures,
                        at: Instant::now() + Duration::from_secs(wait),
                    });
                    if gone {
                        lost = state.tools.is_some();
                        state.forget();
                    }
                    state.phase = phase;
                });
                if lost {
                    self.gone(server).await;
                }
            }
        }
        self.send("mcp.status.changed", server);
    }

    /// Keeps the lists current while a connection lasts, and records how it ends.
    async fn follow(
        self: Arc<Self>,
        server: Arc<Server>,
        client: Arc<Client>,
        mut changes: mpsc::UnboundedReceiver<Kind>,
    ) {
        loop {
            let first = tokio::select! {
                end = client.over() => {
                    let _guard = server.lock.lock().await;
                    if !server.holds(&client) {
                        return;
                    }
                    server.state.send_modify(|state| {
                        if end.login {
                            state.forget();
                            state.phase = Phase::Login(end.reason);
                        } else {
                            state.retry = Some(Retry { failures: 0, at: Instant::now() });
                            state.phase = Phase::Failed(format!("Connection closed: {}", end.reason));
                        }
                    });
                    if end.login {
                        self.gone(&server).await;
                    }
                    self.send("mcp.status.changed", &server);
                    return;
                }
                Some(kind) = changes.recv() => kind,
            };
            sleep(BURST).await;
            let mut kinds = BTreeSet::from([first]);
            while let Ok(kind) = changes.try_recv() {
                kinds.insert(kind);
            }
            for kind in kinds {
                match kind {
                    Kind::Tools => self.relist(&server, &client).await,
                    // A changed list of skills is announced as one of resources.
                    Kind::Resources => {
                        self.send("mcp.resources.changed", &server);
                        self.study(&server, &client);
                    }
                    Kind::Prompts => self.inquire(&server, &client),
                }
            }
        }
    }

    /// Lists the skills without holding anyone up.
    fn study(self: &Arc<Self>, server: &Arc<Server>, client: &Arc<Client>) {
        if client.skills {
            let (servers, server, client) = (self.clone(), server.clone(), client.clone());
            tokio::spawn(async move { servers.learn(&server, &client).await });
        }
    }

    /// Lists the prompts, again when they change.
    fn inquire(self: &Arc<Self>, server: &Arc<Server>, client: &Arc<Client>) {
        if !client.prompts {
            return;
        }
        let (servers, server, client) = (self.clone(), server.clone(), client.clone());
        tokio::spawn(async move {
            let _turn = server.asking.lock().await;
            let listed = client.prompts(servers.limits(&server).catalog()).await;
            // A failed refresh keeps the last list.
            let Ok(mut listed) = listed else {
                return;
            };
            listed.retain(|prompt| prompt["name"].is_string());
            listed.sort_by_cached_key(|prompt| prompt["name"].as_str().map(str::to_owned));
            if server.holds(&client) {
                server.state.send_modify(|state| state.prompts = listed);
                servers.told().await;
            }
        });
    }

    /// The prompts of every server, with the server's name.
    pub fn prompts(&self) -> Vec<(String, Value)> {
        let mut found = Vec::new();
        for server in self.all() {
            let state = server.state.borrow();
            let own = state.prompts.iter();
            found.extend(own.map(|prompt| (server.name.clone(), prompt.clone())));
        }
        found
    }

    pub async fn prompt(
        self: &Arc<Self>,
        server: &str,
        name: &str,
        given: Map<String, Value>,
    ) -> Result<Value, String> {
        let (server, client, _hold) = self.ready(server).await?;
        let limit = self.limits(&server).execution();
        client.prompt(name, given, limit).await
    }

    /// Says that what a server offered went away.
    async fn gone(&self, server: &Server) {
        self.send("mcp.tools.changed", server);
        self.told().await;
    }

    async fn relist(&self, server: &Arc<Server>, client: &Arc<Client>) {
        // A failed refresh keeps the last list.
        let Ok(listed) = client.tools(self.limits(server).catalog()).await else {
            return;
        };
        let _guard = server.lock.lock().await;
        if server.holds(client) {
            let tools = Arc::new(tools(&server.name, server.link.as_ref(), &listed));
            server.state.send_modify(|state| state.tools = Some(tools));
            self.send("mcp.tools.changed", server);
        }
    }

    fn limits(&self, server: &Server) -> Timeouts {
        match &server.config {
            Config::Local { timeout, .. } | Config::Remote { timeout, .. } => {
                timeout.over(self.timeout)
            }
        }
    }

    /// The remote servers the user can sign in to.
    pub fn logins(&self) -> Vec<Arc<Target>> {
        let servers = self.all();
        let targets = servers.iter().filter_map(|server| server.login().cloned());
        targets.collect()
    }

    /// Connects again the servers of an integration whose account changed. Another account's tools
    /// never carry over.
    pub fn switched(self: &Arc<Self>, integration: &str) {
        let own = |server: &Arc<Server>| {
            let login = server.login();
            login.is_some_and(|login| login.integration == integration)
        };
        for server in self.all().into_iter().filter(own) {
            let servers = self.clone();
            tokio::spawn(async move {
                let Some((server, _guard)) = servers.locked(&server.name).await else {
                    return;
                };
                if matches!(server.state.borrow().phase, Phase::Disabled) {
                    return;
                }
                servers.halt(&server, Phase::Starting).await;
                server.state.send_modify(|state| {
                    state.started = Instant::now();
                    state.forget();
                });
                servers.gone(&server).await;
                servers.connect(&server).await;
            });
        }
    }

    /// Ends the connection. The caller holds the server's lock and says what comes next.
    async fn halt(&self, server: &Server, phase: Phase) {
        let client = server.client();
        server.state.send_modify(|state| {
            state.retry = None;
            state.phase = phase;
        });
        if let Some(client) = client {
            client.stop().await;
        }
    }

    /// The connection a request needs, restored first if it was lost.
    async fn ready(
        self: &Arc<Self>,
        name: &str,
    ) -> Result<(Arc<Server>, Arc<Client>, Hold), String> {
        let gone = || format!("MCP server \"{name}\" is not available");
        let server = self.find(name).ok_or_else(gone)?;
        let hold = Hold::new(&server);
        if let Some(client) = server.client() {
            return Ok((server, client, hold));
        }
        let (server, _guard) = self.locked(name).await.ok_or_else(gone)?;
        let resting = matches!(server.state.borrow().phase, Phase::Resting);
        if resting || server.due() {
            self.connect(&server).await;
        }
        let client = server.client().ok_or_else(|| server.unavailable())?;
        let hold = Hold::new(&server);
        Ok((server, client, hold))
    }

    /// Gives servers that are still connecting a bounded chance to finish before a model call.
    pub async fn settle(self: &Arc<Self>) {
        let servers = self.all();
        for server in &servers {
            // One that never worked has no tools whose call could bring it back.
            if server.state.borrow().tools.is_none() && server.due() {
                let (servers, name) = (self.clone(), server.name.clone());
                tokio::spawn(async move {
                    if let Some((server, _guard)) = servers.locked(&name).await
                        && server.due()
                    {
                        servers.connect(&server).await;
                    }
                });
            }
        }
        let waiting = servers.iter().map(async |server| {
            let mut state = server.state.subscribe();
            let until = {
                let state = state.borrow_and_update();
                state.unsettled().then_some(state.started + PATIENCE)
            };
            if let Some(until) = until {
                let settled = state.wait_for(|state| !state.unsettled());
                let _ = timeout_at(until, settled).await;
            }
        });
        join_all(waiting).await;
    }

    /// What a model can call now.
    pub fn offer(&self, taken: &[&str]) -> Offer {
        let (mut names, mut tools, mut resources) = (BTreeSet::new(), Vec::new(), false);
        let mut accounts = BTreeMap::new();
        // The tool of a client goes before one of the same name.
        let mut coded = BTreeSet::new();
        let clients = self.clients.offered().into_iter();
        let mut offered = clients
            .map(|client| (client.server, client.tools))
            .collect::<Vec<_>>();
        coded.extend(offered.iter().map(|(server, _)| server.clone()));
        for server in self.all() {
            let state = server.state.borrow();
            resources |= state.resources && !matches!(state.phase, Phase::Disabled);
            let listed = state.tools.clone();
            if let Some(link) = &server.link {
                let about = (link.about(), state.instructions.clone());
                accounts.insert(plain(&server.name), about);
            }
            drop(state);
            if server.config.coded() {
                coded.insert(server.name.clone());
            }
            offered.extend(listed.map(|listed| (server.name.clone(), listed)));
        }
        offered.sort_by_cached_key(|(server, _)| (server.to_lowercase(), server.clone()));
        for (server, listed) in offered {
            let mut listed = (0..listed.len())
                .map(|index| (server.clone(), listed.clone(), index))
                .collect::<Vec<_>>();
            listed.sort_by(|a, b| a.1[a.2].own.cmp(&b.1[b.2].own));
            for item in listed {
                let name = &item.1[item.2].name;
                if !taken.contains(&name.as_str()) && names.insert(name.clone()) {
                    tools.push(item);
                }
            }
        }
        Offer {
            tools,
            resources,
            coded,
            accounts,
        }
    }

    /// The instructions of the servers a model can reach.
    pub fn guidance(&self, inventory: Option<&Inventory>) -> Seen {
        let clients = self.clients.offered();
        let own = |name: &str, text: &str| {
            let mut own = json!({"server":name,"instructions":text});
            if !inventory.is_some_and(|all| all.covers(&plain(name))) {
                own["codemode"] = json!(false);
            }
            own
        };
        let mut shown = clients
            .iter()
            .filter(|client| !client.tools.is_empty())
            .filter_map(|client| Some(own(&client.server, client.instructions.as_ref()?)))
            .collect::<Vec<_>>();
        let spoken = shown.len();
        // What accounts say about themselves is given once the model looks at them.
        for server in self.all().iter().filter(|server| server.link.is_none()) {
            let state = server.state.borrow();
            let Some(tools) = &state.tools else {
                if matches!(state.phase, Phase::Starting) {
                    // Too early to say that its instructions are gone.
                    return Seen::Unknown;
                }
                continue;
            };
            if let Some(text) = state
                .instructions
                .as_ref()
                .filter(|_| !tools.is_empty() && !matches!(state.phase, Phase::Disabled))
                // A client speaks for its name.
                .filter(|_| {
                    !shown[..spoken]
                        .iter()
                        .any(|own| own["server"] == server.name)
                })
            {
                shown.push(own(&server.name, text));
            }
        }
        shown.sort_by_cached_key(|own| {
            let name = own["server"].as_str().unwrap_or_default();
            (name.to_lowercase(), name.to_owned())
        });
        if shown.is_empty() {
            return Seen::Nothing;
        }
        Seen::Value(Value::Array(shown))
    }

    /// Resources and templates, for one server or all of them.
    async fn catalog(self: &Arc<Self>, name: Option<&str>) -> Result<Value, String> {
        let found = match name {
            Some(name) => vec![self.ready(name).await?],
            None => {
                let servers = self.all().into_iter();
                let live = servers.filter_map(|server| {
                    let client = server.client()?;
                    Some((server.clone(), client, Hold::new(&server)))
                });
                live.collect()
            }
        };
        let lists = found.iter().map(async |(server, client, _)| {
            let list = client.resources(self.limits(server).catalog()).await;
            (server.name.clone(), list)
        });
        let (mut resources, mut templates) = (Vec::new(), Vec::new());
        for (server, list) in join_all(lists).await {
            let (own, own_templates) = match list {
                Ok(list) => list,
                Err(error) if name.is_some() => return Err(error),
                Err(_) => continue,
            };
            let entry = |item: &Value, key: &str| {
                let mut entry = Map::from_iter([("server".to_owned(), json!(server))]);
                for field in ["name", key] {
                    entry.insert(field.into(), json!(item[field].as_str()?));
                }
                for field in ["description", "mimeType"] {
                    if let Some(text) = item[field].as_str() {
                        entry.insert(field.into(), json!(text));
                    }
                }
                Some(Value::Object(entry))
            };
            resources.extend(own.iter().filter_map(|item| entry(item, "uri")));
            let own = own_templates.iter();
            templates.extend(own.filter_map(|item| entry(item, "uriTemplate")));
        }
        Ok(json!({"resources":resources,"templates":templates}))
    }
}

/// The MCP tools of one model call.
#[derive(Default)]
pub struct Offer {
    tools: Vec<(String, Arc<Vec<Tool>>, usize)>,
    resources: bool,
    /// The servers whose tools go through `execute`.
    coded: BTreeSet<String>,
    /// Whose account is behind a namespace, and what its server says about itself.
    pub accounts: BTreeMap<String, (String, Option<String>)>,
}

impl Offer {
    /// Those called directly: all of them without `execute`.
    pub fn definitions(&self, execute: bool) -> Vec<Value> {
        let tools = self.tools.iter();
        let mut definitions = tools
            .filter(|(server, ..)| !(execute && self.coded.contains(server)))
            .map(|(_, tools, index)| tools[*index].definition.clone())
            .collect::<Vec<_>>();
        if self.resources && !execute {
            definitions.extend(run::resource_tools());
        }
        definitions
    }

    /// Whether a server gives this tool.
    pub fn has(&self, name: &str) -> bool {
        let mut tools = self.tools.iter();
        tools.any(|(_, tools, index)| tools[*index].definition["function"]["name"] == *name)
    }

    /// Those programs call.
    pub fn items(&self) -> Vec<Item> {
        let tools = self.tools.iter();
        let tools = tools.filter(|(server, ..)| self.coded.contains(server));
        let mut items = tools
            .map(|(server, tools, index)| {
                let tool = &tools[*index];
                let path = format!("{}.{}", plain(server), plain(&tool.own));
                let output = tool.output.clone().unwrap_or_else(|| json!({}));
                item(path, &tool.definition, output)
            })
            .collect::<Vec<_>>();
        if self.resources {
            let [list, read] = run::resource_tools();
            let [listed, contents] = run::resource_outputs();
            items.push(item("opencode.list_mcp_resources".into(), &list, listed));
            items.push(item("opencode.read_mcp_resource".into(), &read, contents));
        }
        items
    }

    /// What the access settings read about a call to it, before there is one.
    pub fn about(&self, servers: Option<&Servers>, name: &str) -> Value {
        let Some((server, tool)) = self.find(name) else {
            return json!({});
        };
        let mut about = json!({"arcMcp":format!("{server}.{tool}")});
        let entry = servers.and_then(|servers| servers.find(server));
        let link = entry.as_ref().and_then(|entry| entry.link.as_ref());
        if let Some(choice) = link.and_then(|link| link.choices.get(tool)) {
            about[CHOICE] = json!(choice);
        }
        about
    }

    fn find(&self, name: &str) -> Option<(&str, &str)> {
        let mut tools = self
            .tools
            .iter()
            .map(|(server, tools, index)| (server, &tools[*index]));
        let (server, tool) = tools.find(|(_, tool)| tool.name == name)?;
        Some((server, &tool.own))
    }

    /// What the account decides in place of the model.
    fn fixed(&self, name: &str) -> &[String] {
        let mut tools = self.tools.iter().map(|(_, tools, index)| &tools[*index]);
        let found = tools.find(|tool| tool.name == name);
        found.map_or(&[], |tool| &tool.fixed)
    }

    /// Whether it says what it returns.
    fn typed(&self, name: &str) -> bool {
        let mut tools = self.tools.iter().map(|(_, tools, index)| &tools[*index]);
        tools.any(|tool| tool.name == name && tool.output.is_some())
    }
}

impl Servers {
    /// What clients see of each.
    pub fn shown(&self) -> Vec<Value> {
        let servers = self.all().into_iter().map(|server| {
            let mut title = None;
            let status = match &server.state.borrow().phase {
                Phase::Starting => json!({"status":"pending"}),
                Phase::Connected(client) => {
                    title = client.title.clone();
                    json!({"status":"connected"})
                }
                // It answers as soon as it is called.
                Phase::Resting => json!({"status":"connected"}),
                Phase::Disabled => json!({"status":"disabled"}),
                Phase::Login(error) => json!({"status":"needs_auth","error":error}),
                Phase::Failed(error) => json!({"status":"failed","error":error}),
            };
            let mut item = json!({"name":server.name,"status":status});
            if let Some(link) = &server.link {
                let title = title.take().unwrap_or_else(|| server.name.clone());
                item["title"] = json!(format!("{title} ({})", link.label));
            } else if let Some(title) = title {
                item["title"] = json!(title);
            }
            if let Some(login) = server.login() {
                item["integrationID"] = json!(login.integration);
            }
            item
        });
        servers.collect()
    }
}

async fn servers(host: &Shared, scope: &Scope) -> Result<Arc<Servers>, Failure> {
    scope.select(host).await?.mcp.clone().ok_or_else(invalid)
}

pub async fn list(Extract(host): Extract<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    let servers = host.mcp.as_ref().map(|servers| servers.shown());
    let data = servers.unwrap_or_default();
    Ok(Json(json!({"location":host.location(),"data":data})))
}

pub async fn catalog(Extract(host): Extract<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    let data = match &host.mcp {
        Some(servers) => servers.catalog(None).await.map_err(|_| unavailable())?,
        None => json!({"resources":[],"templates":[]}),
    };
    Ok(Json(json!({"location":host.location(),"data":data})))
}

/// Finishes what a request asked for even when its client goes away, which would leave a server halfway.
async fn whole(
    work: impl Future<Output = Result<(), Failure>> + Send + 'static,
) -> Result<StatusCode, Failure> {
    tokio::spawn(work).await.map_err(|_| unavailable())??;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Addition {
    config: Config,
}

pub async fn add(
    Extract(host): Extract<Shared>,
    Path(name): Path<String>,
    Query(scope): Query<Scope>,
    Json(addition): Json<Addition>,
) -> Result<StatusCode, Failure> {
    let servers = servers(&host, &scope).await?;
    if servers.direct.is_some() || name.is_empty() || name.len() > 128 {
        return Err(invalid());
    }
    if host.setup.policies.denies(Action::Mcp, &name) {
        return Err(failure(
            StatusCode::BAD_REQUEST,
            "InvalidRequestError",
            BLOCKED,
        ));
    }
    whole(async move {
        let server = Server::new(
            name.clone(),
            addition.config,
            servers.account_scope.as_deref(),
            None,
        );
        let _guard = server.lock.lock().await;
        let previous = servers
            .entries
            .lock()
            .map_err(|_| unavailable())?
            .insert(name, server.clone());
        if let Some(previous) = previous {
            let _guard = previous.lock.lock().await;
            servers.halt(&previous, Phase::Disabled).await;
            servers.gone(&server).await;
        }
        if server.config.disabled() {
            servers.send("mcp.status.changed", &server);
        } else {
            servers.connect(&server).await;
        }
        servers.feed.send("integration.updated", &json!({}));
        Ok(())
    })
    .await
}

pub async fn remove(
    Extract(host): Extract<Shared>,
    Path(name): Path<String>,
    Query(scope): Query<Scope>,
) -> Result<StatusCode, Failure> {
    let servers = servers(&host, &scope).await?;
    if servers.direct.is_some() {
        return Err(invalid());
    }
    whole(async move {
        let (server, _guard) = servers.locked(&name).await.ok_or_else(|| missing(&name))?;
        servers
            .entries
            .lock()
            .map_err(|_| unavailable())?
            .remove(&name);
        servers.halt(&server, Phase::Disabled).await;
        servers.feed.send("integration.updated", &json!({}));
        servers.gone(&server).await;
        servers.send("mcp.status.changed", &server);
        Ok(())
    })
    .await
}

pub async fn connect(
    Extract(host): Extract<Shared>,
    Path(name): Path<String>,
    Query(scope): Query<Scope>,
) -> Result<StatusCode, Failure> {
    let servers = servers(&host, &scope).await?;
    whole(async move {
        let (server, _guard) = servers.locked(&name).await.ok_or_else(|| missing(&name))?;
        // A new start, with the patience of one.
        server
            .state
            .send_modify(|state| state.started = Instant::now());
        servers.halt(&server, Phase::Starting).await;
        servers.connect(&server).await;
        Ok(())
    })
    .await
}

pub async fn disconnect(
    Extract(host): Extract<Shared>,
    Path(name): Path<String>,
    Query(scope): Query<Scope>,
) -> Result<StatusCode, Failure> {
    let servers = servers(&host, &scope).await?;
    whole(async move {
        let (server, _guard) = servers.locked(&name).await.ok_or_else(|| missing(&name))?;
        servers.halt(&server, Phase::Disabled).await;
        server.state.send_modify(State::forget);
        servers.gone(&server).await;
        servers.send("mcp.status.changed", &server);
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_logins_never_fall_back_to_global_accounts() {
        let account = |scope| {
            let config =
                serde_json::from_value(json!({"type":"remote","url":"https://example.org/mcp"}))
                    .unwrap();
            Server::new("demo".into(), config, scope, None)
                .login()
                .unwrap()
                .integration
                .clone()
        };
        assert_ne!(account(Some("one")), account(None));
        assert_ne!(account(Some("one")), account(Some("two")));
        assert_eq!(account(Some("one")), account(Some("one")));
    }

    #[test]
    fn tools_get_safe_names_and_schemas() {
        let listed =
            json!({"name":"get.item","inputSchema":{"properties":[],"required":[1],"x":true}});
        let found = tool("My server", &listed).unwrap();
        assert_eq!(found.name, "My_server_get_item");
        assert_eq!(found.own, "get.item");
        assert_eq!(
            found.definition["function"]["parameters"],
            json!({"type":"object","x":true})
        );
        for listed in [
            json!({"name":"","inputSchema":{}}),
            json!({"name":"a"}),
            json!({"name":"a","inputSchema":{"type":"string"}}),
            json!("a"),
        ] {
            assert!(tool("s", &listed).is_none(), "{listed}");
        }
    }
}
