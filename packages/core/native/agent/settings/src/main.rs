//! Single-request macOS settings service. The build, never WebKit, selects the profile.
#![forbid(unsafe_code)]
mod catalog;
mod chats;
mod hub;
mod policy;

use arccode_settings::Rule;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

type Reply<T> = Result<T, &'static str>;
const INTERNAL: bool = cfg!(feature = "internal");
const BROWSER: &str = "builtin:rocketwright";

#[derive(Deserialize)]
struct Request {
    op: String,
    local: bool,
    state: Option<Settings>,
    action: Option<String>,
    value: Option<String>,
    offset: Option<usize>,
}

#[derive(Serialize, Deserialize)]
struct Item {
    kind: String,
    name: String,
    source: String,
    disabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    access: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Settings {
    items: Vec<Item>,
    rules: Vec<Rule>,
    memory: bool,
    instructions: String,
    preferences: String,
}

fn read_optional(path: &Path) -> Reply<Option<String>> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("settings"),
    }
}

fn settings(dir: Option<&Path>) -> Reply<Settings> {
    if let Some(dir) = dir
        && let Some(content) = read_optional(&dir.join("settings.json"))?
    {
        return serde_json::from_str(&content).map_err(|_| "settings");
    }
    Ok(Settings {
        items: Vec::new(),
        rules: Vec::new(),
        memory: true,
        instructions: String::new(),
        preferences: String::new(),
    })
}

fn private_dir(dir: &Path) -> Reply<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|_| "settings")
}

fn write(dir: &Path, file: &str, content: &[u8]) -> Reply<()> {
    private_dir(dir)?;
    let mut pending = tempfile::NamedTempFile::new_in(dir).map_err(|_| "settings")?;
    pending.write_all(content).map_err(|_| "settings")?;
    pending.persist(dir.join(file)).map_err(|_| "settings")?;
    Ok(())
}

struct Context {
    home: PathBuf,
    bin: PathBuf,
    root: PathBuf,
    folder: Option<PathBuf>,
    project: Option<PathBuf>,
    global: Settings,
    local: Settings,
}

impl Context {
    fn new(folder: PathBuf) -> Reply<Self> {
        let home = std::env::home_dir()
            .filter(|p| p.is_absolute())
            .ok_or("settings")?;
        let root = home
            .join("Library/Application Support/ArcCode")
            .join(if INTERNAL { "internal" } else { "assistant" });
        let bin = std::env::current_exe()
            .map_err(|_| "settings")?
            .parent()
            .ok_or("settings")?
            .to_owned();
        if !folder.as_os_str().is_empty() && !folder.is_absolute() {
            return Err("folder");
        }
        // Unmounted projects must never redirect a local write to the global profile.
        let folder = if folder.is_dir() {
            Some(folder.canonicalize().map_err(|_| "folder")?)
        } else {
            None
        };
        let project = folder
            .as_ref()
            .map(|folder| arccode_settings::store::folder(&root, folder));
        Ok(Self {
            global: settings(Some(&root))?,
            local: settings(project.as_deref())?,
            home,
            root,
            folder,
            project,
            bin,
        })
    }

    fn items(&self) -> impl Iterator<Item = &Item> {
        self.global
            .items
            .iter()
            .chain(&self.local.items)
            .map(|item| ((&item.kind, item.name.to_ascii_lowercase()), item))
            .collect::<BTreeMap<_, _>>()
            .into_values()
    }

    async fn dispatch(&self, request: Request) -> Reply<Value> {
        let (dir, state) = if request.local {
            (self.project.as_ref().ok_or("folder")?, &self.local)
        } else {
            (&self.root, &self.global)
        };
        match request.op.as_str() {
            "list" => {
                let lines = read_optional(&dir.join("history.jsonl"))?.unwrap_or_default();
                let history: Vec<Value> = lines
                    .lines()
                    .rev()
                    .filter(|line| !line.is_empty())
                    .take(200)
                    .map(serde_json::from_str)
                    .collect::<Result<_, _>>()
                    .map_err(|_| "settings")?;
                let (managed, inherited, catalog_error) = if INTERNAL {
                    catalog::load(self).await?
                } else {
                    (vec![], Value::Null, false)
                };
                Ok(json!({
                    "state":state, "global":self.global, "history":history, "internal":INTERNAL,
                    "folder":self.folder.as_deref().and_then(Path::file_name).and_then(|s|s.to_str()).unwrap_or(""),
                    "catalog":self.bin.parent().ok_or("settings")?.join("Resources/Arc/skills"),
                    "managed":managed,"inherited":inherited,"catalogError": catalog_error,
                    "standard":arccode_settings::standard(), "browserAvailable":!INTERNAL && hub::launcher(self).is_some(),
                    "bundled":!INTERNAL && self.bin.join("McpHub").is_file() && self.bin.join("MemoryPilot").is_file()
                }))
            }
            "save" => {
                let next = request.state.ok_or("settings")?;
                policy::validate(self, state, &next)?;
                let body = [next.instructions.as_str(), next.preferences.as_str()]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let encoded = serde_json::to_vec(&next).map_err(|_| "settings")?;
                write(dir, "instructions.md", body.as_bytes())?;
                write(dir, "settings.json", &encoded)?;
                Ok(json!({"saved":true}))
            }
            "simulate" => Ok(policy::simulate(
                self,
                request.local,
                request.action.as_deref().unwrap_or_default(),
                request.value.as_deref().unwrap_or_default(),
            )),
            "notes" if !INTERNAL && request.local => {
                hub::notes(self, dir, request.offset.unwrap_or_default()).await
            }
            "browser" => hub::browser(self).await,
            "connect" if !INTERNAL && self.project.is_some() => {
                hub::connect(self, request.value.as_deref().ok_or("name")?).await
            }
            _ => Err("settings"),
        }
    }
}

async fn run() -> Reply<Value> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--arc-settings")) {
        return Err("settings");
    }
    let folder = args.next().ok_or("folder")?;
    let mut buf = Vec::new();
    io::stdin()
        .take(1 << 20)
        .read_to_end(&mut buf)
        .map_err(|_| "settings")?;
    if buf.len() >= 1 << 20 {
        return Err("settings");
    }
    let request: Request = serde_json::from_slice(&buf).map_err(|_| "settings")?;
    if request.op == "archive" {
        return chats::run(serde_json::from_slice(&buf).map_err(|_| "archive")?).await;
    }
    Context::new(folder.into())?.dispatch(request).await
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--version")) {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let reply = run()
        .await
        .unwrap_or_else(|failure| json!({"failure":failure}));
    if serde_json::to_writer(io::stdout().lock(), &reply).is_err() {
        std::process::exit(1)
    }
}
