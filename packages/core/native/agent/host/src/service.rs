//! Runs without a parent, for the desktop app to find: `arccode-server serve --service`. Starts,
//! registers and ends as `packages/cli/src/server-process.ts` does, so the app treats both alike.
use rustix::stdio::dup2_stderr;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    net::{IpAddr, Ipv4Addr, TcpListener},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::oneshot,
};

/// Keeps this profile apart from the others of the user.
const CHANNEL: &str = "arccode-internal";
/// The one the main server gives this profile. Holding it is what makes a service the only one.
const PORT: u16 = 46282;
/// Another service may be bringing the conversations over, or ending.
const TAKEN: Duration = Duration::from_secs(110);
const CHECK: Duration = Duration::from_secs(5);
const LOG: u64 = 5 * 1024 * 1024;

pub struct Service {
    /// What a parent would have sent.
    pub launch: String,
    pub listener: TcpListener,
    file: PathBuf,
    log: PathBuf,
    password: String,
}

/// The folders of the user, as the main server finds them.
struct Folders {
    home: PathBuf,
    data: PathBuf,
    config: PathBuf,
    state: PathBuf,
}

fn set(name: &str) -> Option<PathBuf> {
    let value = env::var_os(name).filter(|value| !value.is_empty())?;
    Some(value.into())
}

impl Folders {
    fn find() -> Option<Self> {
        let home = set("HOME").filter(|home| home.is_absolute())?;
        let place = |name, own| set(name).unwrap_or_else(|| home.join(own)).join("opencode");
        Some(Self {
            data: place("XDG_DATA_HOME", ".local/share"),
            config: set("OPENCODE_CONFIG_DIR")
                .unwrap_or_else(|| place("XDG_CONFIG_HOME", ".config")),
            state: place("XDG_STATE_HOME", ".local/state"),
            home,
        })
    }
}

fn private(folder: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)
}

/// Replaces a file that holds a password in one go.
pub fn replace(file: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut name = file.as_os_str().to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    let draft = PathBuf::from(name);
    let _ = fs::remove_file(&draft);
    let mut open = fs::OpenOptions::new();
    open.write(true).create_new(true).mode(0o600);
    open.open(&draft)?.write_all(text.as_bytes())?;
    fs::rename(draft, file)
}

fn read(file: &Path) -> io::Result<Option<Value>> {
    match fs::read(file) {
        Ok(text) => Ok(Some(serde_json::from_slice(&text)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// One credential across restarts, so clients can connect again.
fn password(config: &mut Value) -> io::Result<(String, bool)> {
    if let Some(known) = config["password"].as_str().filter(|own| !own.is_empty()) {
        return Ok((known.to_owned(), false));
    }
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)?;
    let made = URL_SAFE_NO_PAD.encode(bytes);
    config["password"] = json!(made);
    Ok((made, true))
}

/// Whether the registered service answers at this address.
async fn incumbent(file: &Path, port: u16) -> bool {
    let Ok(Some(known)) = read(file) else {
        return false;
    };
    let client = reqwest::Client::builder().no_proxy();
    let Ok(client) = client.timeout(Duration::from_secs(2)).build() else {
        return false;
    };
    let asked = client
        .get(format!("http://127.0.0.1:{port}/api/info"))
        .basic_auth("opencode", known["password"].as_str())
        .send();
    let Ok(answer) = asked.await else {
        return false;
    };
    let Ok(text) = answer.bytes().await else {
        return false;
    };
    let info = serde_json::from_slice::<Value>(&text).unwrap_or_default();
    info["pid"].is_u64() && info["pid"] == known["pid"]
}

/// The address of the service, or nothing when another one has it.
async fn bind(file: &Path, host: IpAddr, port: u16) -> Result<Option<TcpListener>, &'static str> {
    let until = Instant::now() + TAKEN;
    loop {
        if incumbent(file, port).await {
            return Ok(None);
        }
        match TcpListener::bind((host, port)) {
            Ok(listener) => return Ok(Some(listener)),
            Err(error) if error.kind() != io::ErrorKind::AddrInUse => return Err("listener"),
            Err(_) if Instant::now() > until => {
                eprintln!("Managed service port {port} on 127.0.0.1 is already in use.");
                return Err("listener");
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

/// Everything a start needs. Nothing when a service is already there.
pub async fn begin(options: &[String]) -> Result<Option<Service>, &'static str> {
    let port = match options {
        [] => None,
        [name, port] if name == "--port" => Some(port.parse::<u16>().map_err(|_| "port")?),
        _ => return Err("options"),
    };
    let folders = Folders::find().ok_or("home folder")?;
    let name = format!("service-{CHANNEL}.json");
    let file = folders.state.join(&name);
    let kept = folders.config.join(&name);
    let config = read(&kept).map_err(|_| "service configuration")?;
    let mut config = config.unwrap_or_else(|| json!({}));
    if !config.is_object() {
        return Err("service configuration");
    }
    if !config["remote"].is_null() {
        // Better than to look available from the internet and not be.
        eprintln!("This service has no tunnel. Unset `remote` to start it.");
        return Err("service configuration");
    }
    let host = match config["hostname"].as_str() {
        None | Some("localhost") => Ipv4Addr::LOCALHOST.into(),
        Some(own) => own
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .map_err(|_| {
                eprintln!("`hostname` must be an address, such as 0.0.0.0 for every network.");
                "service configuration"
            })?,
    };
    let own = config["port"].as_u64().and_then(|own| own.try_into().ok());
    let port = port.or(own).unwrap_or(PORT);
    let Some(listener) = bind(&file, host, port).await? else {
        return Ok(None);
    };
    let (password, new) = password(&mut config).map_err(|_| "password")?;
    if new {
        let text = serde_json::to_string_pretty(&config).map_err(|_| "password")?;
        replace(&kept, &format!("{text}\n")).map_err(|_| "password")?;
    }

    let data = folders.data.join(CHANNEL);
    private(&data).map_err(|_| "data folder")?;
    let database = data.join("interactive.sqlite");
    let before = folders.data.join(format!("opencode-{CHANNEL}.db"));
    if !database.exists() && before.exists() {
        let from = folders.data.clone();
        let to = data.clone();
        let copy = move || arccode_server::import::import(&before, &from, &to, true);
        let done = tokio::task::spawn_blocking(copy).await;
        // Starting without the conversations would look like losing them.
        done.map_err(|_| "import")?.map_err(|refused| {
            eprintln!("The conversations could not be brought over: {refused}");
            "import"
        })?;
    }

    let mut launch = json!({
        "database":database,"dataDir":data,"foldersDir":folders.data,"password":password,"catalog":{},"library":{},"claude":{},
        "interactive":{
            "directory":folders.home,"open":true,"tools":true,"terminal":true,
            "config":{"directory":folders.config,"file":set("OPENCODE_CONFIG")},
            "control":{"folder":folders.home.join("Library/Application Support/ArcCode/internal"),"internal":true},
        }
    });
    let program = env::current_exe().map_err(|_| "program")?;
    let terminals = program.with_file_name("opencode-pty");
    if terminals.is_file() {
        launch["terminals"] = json!({"executable":terminals,"directory":folders.state.join("pty")});
        let given = env::var("OPENCODE_PTY_HANDOFF").ok();
        let given = given.and_then(|given| serde_json::from_str::<Value>(&given).ok());
        if let Some(given) = given {
            launch["terminals"]["handoff"] = given;
        }
    }
    Ok(Some(Service {
        launch: launch.to_string(),
        listener,
        file,
        log: folders.data.join("log").join("arccode-server.log"),
        password,
    }))
}

/// Tells clients where the service is, until it ends or another one takes its place.
pub struct Registered {
    file: PathBuf,
    text: String,
    /// Keeps the address until everything is written, so the next service waits for it.
    _address: TcpListener,
    pub over: oneshot::Receiver<()>,
}

impl Service {
    /// From here on nobody reads what is printed, so it goes to a file.
    pub fn register(self) -> io::Result<Registered> {
        let mut id = [0; 16];
        getrandom::fill(&mut id)?;
        let text = json!({
            "id":format!("{:032x}", u128::from_be_bytes(id)),"version":env!("CARGO_PKG_VERSION"),
            "url":format!("http://{}", super::reach::Reach::new(self.listener.local_addr()?).local()),"pid":std::process::id(),
            "password":self.password})
        .to_string();
        let (stop, over) = oneshot::channel();
        let mut ended = signal(SignalKind::terminate())?;
        let mut cut = signal(SignalKind::interrupt())?;
        let (file, own) = (self.file.clone(), text.clone());
        replace(&file, &text)?;
        tokio::spawn(async move {
            let replaced = async {
                loop {
                    tokio::time::sleep(CHECK).await;
                    if !matches!(fs::read_to_string(&file), Ok(found) if found == own) {
                        eprintln!("ArcCode server ends: another one is registered");
                        return;
                    }
                }
            };
            tokio::select! { _ = ended.recv() => {}, _ = cut.recv() => {}, _ = replaced => {} }
            let _ = stop.send(());
        });
        if let Some(folder) = self.log.parent() {
            fs::create_dir_all(folder)?;
        }
        let long = fs::metadata(&self.log).is_ok_and(|log| log.len() > LOG);
        let mut open = fs::OpenOptions::new();
        open.create(true).write(true).truncate(long).mode(0o600);
        if !long {
            open.append(true);
        }
        dup2_stderr(open.open(&self.log)?)?;
        eprintln!("ArcCode server {} starts", env!("CARGO_PKG_VERSION"));
        Ok(Registered {
            file: self.file,
            text,
            _address: self.listener,
            over,
        })
    }
}

impl Drop for Registered {
    fn drop(&mut self) {
        if fs::read_to_string(&self.file).is_ok_and(|found| found == self.text) {
            let _ = fs::remove_file(&self.file);
        }
    }
}
