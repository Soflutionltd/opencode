//! A private supervisor owns independent agent and terminal lifetimes.
//! All secrets travel over inherited pipes. No workspace discovery or disk registry.
use super::{
    Auth, Host, Start, events, generate, guard, supervisor_shutdown, terminal, terminal_routes,
};
use axum::{middleware, routing::get};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Open { key: String, launch: Value },
    Terminal { key: String, password: String },
    Suspend { key: String },
    Resume { key: String },
    Close { key: String },
    List,
}

struct Service {
    child: Child,
    url: String,
}
impl Drop for Service {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Service {
    fn start(payload: &Value, terminal: bool) -> Result<Self> {
        let packet = serde_json::to_vec(payload).map_err(|_| "configuration")?;
        if packet.len() >= 16384 {
            return Err("configuration too large");
        }
        let mut command = Command::new(std::env::current_exe().map_err(|_| "executable")?);
        if terminal {
            command.arg("--terminal-service");
        }
        command.env_clear().env("PATH", "");
        for name in ["HOME", "USER", "TMPDIR", "CODEX_HOME", "LANG"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| "service launch")?;
        let mut service = Self {
            child,
            url: String::new(),
        };
        let input = service.child.stdin.as_mut().ok_or("pipe")?;
        input
            .write_all(&packet)
            .and_then(|_| input.write_all(b"\n"))
            .map_err(|_| "service input")?;
        let output = service.child.stdout.take().ok_or("pipe")?;
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .spawn(move || {
                let mut line = String::new();
                if BufReader::new(output)
                    .take(4096)
                    .read_line(&mut line)
                    .is_ok()
                {
                    let _ = tx.send(line);
                }
            })
            .map_err(|_| "reader")?;
        let line = rx
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| "service readiness")?;
        let ready: Value = serde_json::from_str(&line).map_err(|_| "service unavailable")?;
        let url = ready["url"].as_str().ok_or("service address")?;
        if !url
            .strip_prefix("http://127.0.0.1:")
            .is_some_and(|port| port.parse::<std::num::NonZeroU16>().is_ok())
        {
            return Err("service address");
        }
        service.url = url.to_owned();
        Ok(service)
    }
}

struct Project {
    directory: PathBuf,
    data: PathBuf,
    launch: Value,
    engine: Option<Service>,
    terminal: Option<Service>,
    terminal_password: Option<String>,
}
impl Project {
    fn status(&mut self, key: &str) -> Value {
        for service in [&mut self.engine, &mut self.terminal] {
            if service
                .as_mut()
                .is_some_and(|s| matches!(s.child.try_wait(), Ok(Some(_))))
            {
                *service = None;
            }
        }
        json!({"key":key,"directory":self.directory,"url":self.engine.as_ref().map(|s|&s.url),
            "terminalURL":self.terminal.as_ref().map(|s|&s.url)})
    }
}
#[derive(Default)]
struct Workspace(BTreeMap<String, Project>);
impl Workspace {
    fn unique(&self, password: &str) -> bool {
        !self.0.values().any(|entry| {
            entry.launch["password"] == password
                || entry.terminal_password.as_deref() == Some(password)
        })
    }
    fn project(&mut self, key: &str) -> Result<&mut Project> {
        self.0.get_mut(key).ok_or("unknown project")
    }
    fn handle(&mut self, request: Request) -> Result<Value> {
        match request {
            Request::Open { key, launch } => {
                if key.is_empty()
                    || key.len() > 80
                    || !key
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
                    || self.0.len() >= 16
                    || self.0.contains_key(&key)
                {
                    return Err("invalid or duplicate project");
                }
                let start: Start =
                    serde_json::from_value(launch.clone()).map_err(|_| "configuration")?;
                let profile = start.interactive.ok_or("interactive project required")?;
                if profile.terminal || !profile.projects.is_empty() || !self.unique(&start.password)
                {
                    return Err("separate credentials required");
                }
                let directory = profile.directory.canonicalize().map_err(|_| "directory")?;
                let data = start.data_dir.canonicalize().map_err(|_| "profile")?;
                if profile.directory != directory
                    || start.data_dir != data
                    || data.starts_with(&directory)
                    || directory.starts_with(&data)
                {
                    return Err("use separate canonical directories");
                }
                if self.0.values().any(|item| {
                    item.directory == directory
                        || item.data.starts_with(&data)
                        || data.starts_with(&item.data)
                        || item.data.starts_with(&directory)
                        || directory.starts_with(&item.data)
                        || data.starts_with(&item.directory)
                        || item.directory.starts_with(&data)
                }) {
                    return Err("project already managed");
                }
                let engine = Some(Service::start(&launch, false)?);
                let mut project = Project {
                    directory,
                    data,
                    launch,
                    engine,
                    terminal: None,
                    terminal_password: None,
                };
                let status = project.status(&key);
                self.0.insert(key, project);
                Ok(status)
            }
            Request::Terminal { key, password } => {
                if !self.unique(&password) {
                    return Err("separate credentials required");
                }
                let project = self.project(&key)?;
                project.status(&key);
                if project.directory.canonicalize().ok().as_ref() != Some(&project.directory) {
                    return Err("project path changed");
                }
                if project.terminal.is_some() {
                    return Err("terminal already running");
                }
                let config = json!({"directory":project.directory,"password":password});
                project.terminal = Some(Service::start(&config, true)?);
                project.terminal_password = Some(password);
                Ok(project.status(&key))
            }
            Request::Suspend { key } => {
                let project = self.project(&key)?;
                project.engine = None;
                Ok(project.status(&key))
            }
            Request::Resume { key } => {
                let project = self.project(&key)?;
                project.status(&key);
                if project.directory.canonicalize().ok().as_ref() != Some(&project.directory)
                    || project.data.canonicalize().ok().as_ref() != Some(&project.data)
                {
                    return Err("project path changed");
                }
                if project.engine.is_none() {
                    project.engine = Some(Service::start(&project.launch, false)?);
                }
                Ok(project.status(&key))
            }
            Request::Close { key } => {
                self.0.remove(&key).ok_or("unknown project")?;
                Ok(json!({"closed":key}))
            }
            Request::List => Ok(Value::Array(
                self.0
                    .iter_mut()
                    .map(|(key, item)| item.status(key))
                    .collect(),
            )),
        }
    }
}

pub fn supervise() -> Result<()> {
    let mut projects = Workspace::default();
    let mut input = io::stdin().lock();
    loop {
        let mut line = String::new();
        if input
            .by_ref()
            .take(32769)
            .read_line(&mut line)
            .map_err(|_| "read command")?
            == 0
        {
            return Ok(());
        }
        if !line.ends_with('\n') || line.len() > 32768 {
            return Err("command too large");
        }
        let response = match serde_json::from_str(&line)
            .map_err(|_| "invalid command")
            .and_then(|request| projects.handle(request))
        {
            Ok(body) => json!({"ok":body}),
            Err(reason) => json!({"error":reason}),
        };
        writeln!(io::stdout(), "{response}")
            .and_then(|_| io::stdout().flush())
            .map_err(|_| "write response")?;
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TerminalLaunch {
    directory: PathBuf,
    password: String,
}

pub async fn terminals(input: String) -> Result<()> {
    let config: TerminalLaunch =
        serde_json::from_str(&input).map_err(|_| "terminal configuration")?;
    drop(input);
    if !config.directory.is_absolute()
        || !config.directory.is_dir()
        || config.directory.canonicalize().ok().as_ref() != Some(&config.directory)
        || !(32..=256).contains(&config.password.len())
        || config.password.chars().any(char::is_control)
    {
        return Err("terminal configuration");
    }
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| "listener")?;
    let reach = super::reach::Reach::new(listener.local_addr().map_err(|_| "address")?);
    let mut terminals = terminal::Terminals::default();
    terminals.enabled = true;
    let phones = super::phones::Phones::new(&config.directory);
    let statistics = super::statistics::Statistics::new(&config.directory);
    let limits = super::limits::Limits::new(&config.directory);
    let feed = events::Feed::new(config.directory);
    let host = Arc::new(Host {
        accounts: Default::default(),
        auth: Arc::new(Auth::new(&config.password)),
        phones: Arc::new(phones),
        statistics: Arc::new(statistics),
        limits: Arc::new(limits),
        project: "global".into(),
        places: Default::default(),
        checkout: None,
        forms: super::forms::Forms::new(feed.clone()),
        feed,
        terminals: Arc::new(terminals),
        persistent: None,
        models: Arc::new(generate::Models::new(vec![], Default::default())?),
        sources: vec![],
        setup: Default::default(),
        tools: None,
        mcp: None,
        access: Default::default(),
        timers: Default::default(),
        works: Default::default(),
        searches: Default::default(),
        library: Default::default(),
        browsers: Default::default(),
        shells: Default::default(),
        snapshots: Default::default(),
        names: Default::default(),
        plugins: Default::default(),
        surroundings: Default::default(),
        interactive: None,
        epoch: String::new(),
        reach: reach.clone(),
        jobs: tokio::sync::mpsc::channel(1).0,
    });
    let app = terminal_routes()
        .route("/api/event", get(events::subscribe))
        .layer(middleware::from_fn_with_state(host.clone(), guard))
        .with_state(host.clone());
    let shutdown = supervisor_shutdown()?;
    writeln!(
        io::stdout(),
        "{}",
        json!({"url":format!("http://{}", reach.local())})
    )
    .and_then(|_| io::stdout().flush())
    .map_err(|_| "ready")?;
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = shutdown.await;
            host.feed.stop.send_replace(true);
            host.terminals.stop();
        })
        .await
        .map_err(|_| "terminal HTTP")
}
