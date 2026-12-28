//! What a gateway to other MCP servers offers. It is one server for the model, and the user thinks in
//! what is behind it. Only names, states and figures are read from its folder, never how it connects.
use super::{Shared, skills};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
};

/// Its name in a configuration.
pub const NAME: &str = "mcphub";
/// Servers it adds for itself.
const OWN: [&str; 2] = ["mcphub", "_"];
/// The files of its journal, the oldest first.
const JOURNAL: [&str; 6] = [
    "audit.5.jsonl",
    "audit.4.jsonl",
    "audit.3.jsonl",
    "audit.2.jsonl",
    "audit.1.jsonl",
    "audit.jsonl",
];

pub struct Hub {
    folder: PathBuf,
}

/// One of its servers.
pub struct Behind {
    pub name: String,
    pub on: bool,
    /// What it is for, in the words of whoever set it.
    pub about: Option<String>,
}

#[derive(Deserialize)]
struct Config {
    #[serde(alias = "mcpServers", default)]
    servers: BTreeMap<String, Entry>,
}

/// The rest of an entry can hold secrets, so nothing else of it is read.
#[derive(Deserialize)]
struct Entry {
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    intent: Option<String>,
}

#[derive(Deserialize)]
struct Agents {
    items: Vec<Listed>,
}

#[derive(Deserialize)]
struct Listed {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    path: Option<PathBuf>,
}

/// A line of its journal. What was sent is not read.
#[derive(Deserialize)]
pub struct Line {
    pub ts: String,
    pub server: String,
    pub tool: String,
    pub status: String,
    #[serde(default)]
    pub duration_ms: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Deserialize)]
struct Daily {
    days: BTreeMap<String, BTreeMap<String, Day>>,
}

#[derive(Deserialize, Clone, Copy)]
pub struct Day {
    #[serde(default)]
    pub calls: u64,
    #[serde(default)]
    pub errors: u64,
}

impl Hub {
    /// The one of this computer, once it is among the servers of the user.
    pub fn find(host: &Shared) -> Option<Self> {
        let folder = std::env::home_dir()?.join(".McpHub");
        let servers = host.mcp.as_ref()?.shown();
        let mut names = servers.iter().filter_map(|own| own["name"].as_str());
        let set = names.any(|name| name.eq_ignore_ascii_case(NAME));
        (set && folder.join("config.json").is_file()).then_some(Self { folder })
    }

    pub fn servers(&self) -> Vec<Behind> {
        let text = fs::read(self.folder.join("config.json")).unwrap_or_default();
        let Ok(config) = serde_json::from_slice::<Config>(&text) else {
            return Vec::new();
        };
        let known = config.servers.into_iter().filter(|(name, _)| {
            let name = name.to_lowercase();
            !OWN.iter().any(|own| name.starts_with(own))
        });
        let known = known.map(|(name, own)| Behind {
            name,
            on: !own.disabled,
            about: own.intent,
        });
        known.collect()
    }

    /// Its skills and its plugins, with what each says of itself.
    pub fn agents(&self) -> (Vec<Value>, Vec<Value>) {
        let home = self.folder.join("agents");
        let text = fs::read(home.join("catalog.json")).unwrap_or_default();
        let Ok(known) = serde_json::from_slice::<Agents>(&text) else {
            return Default::default();
        };
        let (mut read, mut plugins) = (Vec::new(), Vec::new());
        for own in known.items {
            match &*own.kind {
                "skill" => {
                    let path = own.path.unwrap_or_default();
                    let path = match path.is_absolute() {
                        true => path,
                        false => home.join(path),
                    };
                    let path = match path.is_dir() {
                        true => path.join(super::MANIFEST),
                        false => path,
                    };
                    let about = path.starts_with(&home).then(|| skills::look(&path));
                    let about = about.flatten().map(|own| own["description"].clone());
                    read.push(json!({"key":own.name,"name":own.name,"description":about,
                        "path":path,"on":true,"origin":"hub"}));
                }
                "plugin" => plugins.push(json!({"key":own.name,"name":own.name,"on":true,
                    "origin":"hub","servers":[]})),
                _ => {}
            }
        }
        (read, plugins)
    }

    /// Goes through its journal since a time, as `2026-12-28T00:00:00`.
    pub fn journal(&self, since: &str, mut each: impl FnMut(Line)) {
        for name in JOURNAL {
            let Ok(file) = fs::File::open(self.folder.join(name)) else {
                continue;
            };
            let lines = BufReader::new(file).split(b'\n').map_while(Result::ok);
            for line in lines {
                match serde_json::from_slice::<Line>(&line) {
                    Ok(line) if line.ts.as_str() >= since => each(line),
                    _ => {}
                }
            }
        }
    }

    /// What it counted each day, also for the days its journal does not have any more.
    pub fn daily(&self) -> BTreeMap<String, BTreeMap<String, Day>> {
        let text = fs::read(Path::new(&self.folder).join("usage-daily.json")).unwrap_or_default();
        serde_json::from_slice::<Daily>(&text).map_or_else(|_| BTreeMap::new(), |own| own.days)
    }
}
