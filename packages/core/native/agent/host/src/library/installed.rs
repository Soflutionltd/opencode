//! What is installed, for every project or for one, and how it changes. A skill is a folder among the
//! user's or the project's own, a server an entry of their configuration.
use super::super::{
    Failure, Reply, Shared,
    config::shown::{self, TURN},
    invalid,
    policies::{BLOCKED, Policies},
    skills, unavailable,
};
use super::{
    MANIFEST, Shelf, folder, folders::Folders, hub, hub::Hub, missing, plugins, policy, refused,
    store,
};
use arccode_library::{Item, Kind, Need, Server};
use axum::{
    Json,
    extract::{Query, State as Extract},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
};

const RECORD: &str = ".arccode-library.json";
const SECRETS: &str = ".arccode-library";
/// Folders whose name starts with a dot are not read.
const OFF: &str = ".off";
/// Made by programs of a skill when they run.
const MADE: [&str; 3] = ["__pycache__", "node_modules", ".DS_Store"];

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Reach {
    /// Every project.
    All,
    Project,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Record {
    skills: BTreeMap<String, Skill>,
    plugins: BTreeMap<String, Skill>,
    servers: BTreeMap<String, Installed>,
}

/// A skill or a plugin: a folder of files.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Skill {
    id: String,
    revision: String,
    /// The digests of its files, to notice what the user changed.
    files: BTreeMap<String, String>,
    /// The folder of what the user gave.
    #[serde(skip_serializing_if = "Option::is_none")]
    secrets: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Installed {
    id: String,
    /// The folder of what the user gave.
    secrets: Option<String>,
}

/// The folders of one reach.
struct Own {
    reach: Reach,
    folder: PathBuf,
    /// Where its servers may be written too.
    beside: Option<PathBuf>,
    record: Record,
}

pub struct State {
    owns: Vec<Own>,
    /// The addresses of the servers that are set.
    addresses: Vec<(Reach, String)>,
    policies: Policies,
    /// The servers of a gateway.
    behind: Vec<String>,
}

/// The entries of a configuration, with the path of each.
fn servers(config: &Value) -> Vec<(String, bool, &Value)> {
    let own = |value: &Value| matches!(value["type"].as_str(), Some("local" | "remote"));
    let entries = |value: &'_ Value| value.as_object().cloned().unwrap_or_default();
    let nested = !own(&config["mcp"]["servers"]);
    let mut found = Vec::new();
    for name in entries(&config["mcp"]).keys() {
        if own(&config["mcp"][name]) {
            found.push((name.clone(), false, &config["mcp"][name]));
        }
    }
    if nested {
        for name in entries(&config["mcp"]["servers"]).keys() {
            found.retain(|(known, ..)| known != name);
            found.push((name.clone(), true, &config["mcp"]["servers"][name]));
        }
    }
    found
}

impl Own {
    fn new(reach: Reach, folder: PathBuf, beside: Option<PathBuf>) -> Self {
        let record = fs::read(folder.join(RECORD)).unwrap_or_default();
        Self {
            record: serde_json::from_slice(&record).unwrap_or_default(),
            reach,
            folder,
            beside,
        }
    }

    fn root(&self, kind: Kind) -> PathBuf {
        self.folder.join(match kind {
            Kind::Plugin => plugins::PLACE,
            _ => "skills",
        })
    }

    fn known(&mut self, kind: Kind) -> &mut BTreeMap<String, Skill> {
        match kind {
            Kind::Plugin => &mut self.record.plugins,
            _ => &mut self.record.skills,
        }
    }

    fn save(&self) -> io::Result<()> {
        let record = &self.record;
        for (kind, none) in [
            (Kind::Skill, record.skills.is_empty()),
            (Kind::Plugin, record.plugins.is_empty()),
        ] {
            // Only empty folders can be removed this way.
            if none {
                let _ = fs::remove_dir(self.root(kind).join(OFF));
                let _ = fs::remove_dir(self.root(kind));
            }
        }
        if record.skills.is_empty() && record.plugins.is_empty() && record.servers.is_empty() {
            match fs::remove_file(self.folder.join(RECORD)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            if self.reach == Reach::Project {
                let _ = fs::remove_dir(&self.folder);
            }
            return Ok(());
        }
        let text = serde_json::to_vec_pretty(&self.record)?;
        store(&self.folder.join(RECORD), &text)
    }

    /// Where a skill or a plugin is, and whether it is on.
    fn find(&self, kind: Kind, key: &str) -> Option<(PathBuf, bool)> {
        let on = self.root(kind).join(key);
        let off = self.root(kind).join(OFF).join(key);
        let there = |path: &Path| path.symlink_metadata().is_ok();
        if there(&on) {
            return Some((on, true));
        }
        there(&off).then_some((off, false))
    }

    fn list(&self, kind: Kind) -> Vec<(String, PathBuf, bool)> {
        let manifest = match kind {
            Kind::Plugin => plugins::RECORD,
            _ => MANIFEST,
        };
        let list = |folder: PathBuf, on: bool| {
            let entries = fs::read_dir(folder).into_iter().flatten().flatten();
            let entries = entries.filter_map(move |entry| {
                let name = entry.file_name().into_string().ok()?;
                let whole = !name.starts_with('.') && entry.path().join(manifest).is_file();
                whole.then(|| (name, entry.path(), on))
            });
            entries.collect::<Vec<_>>()
        };
        let mut found = list(self.root(kind), true);
        found.extend(list(self.root(kind).join(OFF), false));
        found.sort();
        found
    }

    /// The folder whose configuration has a server.
    fn holder(&self, name: &str) -> Option<(&Path, bool)> {
        let folders = [Some(&*self.folder), self.beside.as_deref()];
        folders.into_iter().flatten().find_map(|folder| {
            let config = shown::written(folder);
            let found = servers(&config).into_iter().find(|own| own.0 == name)?;
            Some((folder, found.1))
        })
    }

    fn configs(&self) -> Vec<Value> {
        let folders = [Some(&*self.folder), self.beside.as_deref()];
        folders.into_iter().flatten().map(shown::written).collect()
    }
}

impl State {
    fn load(host: &Shared) -> Self {
        let project = &host.feed.directory;
        let user = host.library.user.clone();
        let user = user.map(|folder| Own::new(Reach::All, folder, None));
        let own = Own::new(
            Reach::Project,
            project.join(".opencode"),
            Some(project.clone()),
        );
        let owns = user.into_iter().chain([own]).collect::<Vec<_>>();
        let mut addresses = Vec::new();
        for own in &owns {
            for config in own.configs() {
                let known = servers(&config).into_iter();
                let known = known.filter_map(|(_, _, value)| value["url"].as_str());
                addresses.extend(known.map(|url| (own.reach, plain(url))));
            }
        }
        Self {
            owns,
            addresses,
            policies: host.setup.policies.clone(),
            behind: Hub::find(host).map_or_else(Vec::new, |hub| {
                hub.servers()
                    .into_iter()
                    .map(|own| own.name.to_lowercase())
                    .collect()
            }),
        }
    }

    pub async fn read(host: &Shared) -> Result<Self, Failure> {
        let host = host.clone();
        let read = tokio::task::spawn_blocking(move || Self::load(&host)).await;
        read.map_err(|_| unavailable())
    }

    /// Where an item is installed.
    pub fn scope(&self, item: &Item) -> Option<Reach> {
        let mut owns = self.owns.iter().rev();
        let known = owns.find(|own| match item.kind {
            Kind::Skill | Kind::Plugin => {
                let known = match item.kind {
                    Kind::Plugin => &own.record.plugins,
                    _ => &own.record.skills,
                };
                let mut known = known.iter();
                known.any(|(key, one)| one.id == item.id && own.find(item.kind, key).is_some())
            }
            Kind::Mcp => {
                let mut known = own.record.servers.iter();
                known.any(|(key, server)| server.id == item.id && own.holder(key).is_some())
            }
        });
        let url = item.server.as_ref().and_then(|own| own.url.as_deref());
        let same = |url: &str| {
            let mut known = self.addresses.iter().rev();
            known.find(|(_, own)| *own == plain(url)).map(|own| own.0)
        };
        known.map(|own| own.reach).or_else(|| same(url?))
    }

    /// Whether a gateway of the user has it.
    pub fn behind(&self, item: &Item) -> bool {
        item.kind == Kind::Mcp && self.behind.iter().any(|name| is(item, name))
    }

    pub fn blocks(&self, item: &Item) -> bool {
        let key = match &item.server {
            Some(server) => server.name.clone(),
            None => key(&item.id),
        };
        self.policies.denies(policy(item.kind), &key)
    }

    fn own(self, reach: Reach) -> Result<Own, Failure> {
        let mut owns = self.owns.into_iter();
        owns.find(|own| own.reach == reach).ok_or_else(invalid)
    }
}

fn plain(url: &str) -> String {
    url.trim_end_matches('/').to_lowercase()
}

/// The folder of a skill, which is its name for the model.
fn key(id: &str) -> String {
    let name = id.rsplit('/').next().unwrap_or(id);
    let kept = |own: char| match own {
        'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' | '.' => own,
        _ => '-',
    };
    let name = name.chars().map(kept).take(64).collect::<String>();
    name.trim_start_matches('.').to_owned()
}

fn named(name: &str) -> bool {
    let right = |own: u8| own.is_ascii_alphanumeric() || b"-_.".contains(&own);
    (1..=64).contains(&name.len()) && !name.starts_with('.') && name.bytes().all(right)
}

fn digest(content: &[u8]) -> String {
    let own = Sha256::digest(content);
    own.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The files under a folder, except those that running it makes.
fn within(folder: &Path) -> io::Result<BTreeSet<String>> {
    let (mut found, mut left) = (BTreeSet::new(), vec![folder.to_owned()]);
    while let Some(own) = left.pop() {
        for entry in fs::read_dir(own)? {
            let entry = entry?;
            if MADE.iter().any(|name| entry.file_name() == *name) {
                continue;
            }
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                left.push(path);
            } else if let Ok(own) = path.strip_prefix(folder) {
                found.insert(own.to_string_lossy().into_owned());
            }
        }
    }
    Ok(found)
}

/// Whether the user changed what was installed.
fn changed(folder: &Path, known: &Skill) -> bool {
    let same = |(path, before): (&String, &String)| {
        fs::read(folder.join(path)).is_ok_and(|content| digest(&content) == *before)
    };
    let mut whole = within(folder).unwrap_or_default().into_iter();
    !known.files.iter().all(same) || !whole.all(|path| known.files.contains_key(&path))
}

fn conflict(reason: &str, text: &str) -> Failure {
    refused(StatusCode::CONFLICT, reason, text)
}

fn failed(error: io::Error) -> Failure {
    eprintln!("ArcCode cannot change what is installed: {error}");
    refused(
        StatusCode::SERVICE_UNAVAILABLE,
        "disk",
        "The files could not be changed",
    )
}

fn unwritten(text: String) -> Failure {
    let text = format!("The configuration was not changed: {text}");
    refused(StatusCode::BAD_REQUEST, "configuration", &text)
}

/// Everything the user has, with where each comes from.
pub async fn list(Extract(main): Extract<Shared>, Query(place): Query<super::Place>) -> Reply {
    let host = main.at(place.directory.as_deref()).await?;
    everything(&host).await.map(Json)
}

/// Whether an item goes by this name.
fn is(item: &Item, name: &str) -> bool {
    item.id == name || item.name.to_lowercase().replace(' ', "-") == name
}

/// The item of the library a server is, by its name when nothing else says it.
pub(super) fn called<'a>(shelf: &'a Shelf, name: &str) -> Option<&'a Item> {
    let name = name.to_lowercase();
    let first = name.split(['-', '_']).next().unwrap_or(&name);
    let mut known = shelf.catalog.items.iter();
    let known = known.find(|item| item.kind == Kind::Mcp && is(item, &name));
    known.or_else(|| {
        // `cloudflare-api` has the picture of Cloudflare.
        let mut near = shelf.catalog.items.iter();
        near.find(|item| {
            item.kind == Kind::Mcp
                && item.official
                && first.len() > 3
                && item.id.split('-').next() == Some(first)
        })
    })
}

pub async fn everything(host: &Shared) -> Result<Value, Failure> {
    let host = host.clone();
    let known = skills::all(&host).await?;
    let live = host.mcp.as_ref().map(|servers| servers.shown());
    // What is installed is shown without the catalog too.
    let shelf = super::soon(&host).await;
    let work = move || {
        let state = State::load(&host);
        let describe = |kind, id: &str| {
            let item = shelf.as_ref()?.find(kind, id)?;
            Some((
                shelf.as_ref()?.describe(item, &state),
                item.revision.clone(),
            ))
        };
        let (mut skills, mut roots) = (Vec::new(), Vec::new());
        let (mut bundles, mut brought) = (Vec::new(), Vec::new());
        for own in &state.owns {
            for (key, path, on) in own.list(Kind::Plugin) {
                let record = own.record.plugins.get(&key);
                let item = record.and_then(|record| describe(Kind::Plugin, &record.id));
                let update = record
                    .zip(item.as_ref())
                    .is_some_and(|(own, (_, now))| own.revision != *now);
                let files = record.iter().flat_map(|own| own.files.keys());
                let parts = plugins::parts(files.map(String::as_str));
                let config = fs::read(path.join(plugins::RECORD)).unwrap_or_default();
                let config = serde_json::from_slice::<Value>(&config).unwrap_or_default();
                let names = self::servers(&config).into_iter().map(|own| own.0);
                let names = names.collect::<Vec<_>>();
                bundles.push(json!({"key":key,"scope":own.reach,"on":on,"update":update,
                    "origin":"library","parts":parts,"servers":names,
                    "blocked":state.policies.denies(policy(Kind::Plugin), &key),
                    "item":item.map(|(item, _)| item)}));
                if on {
                    brought.extend(names.into_iter().map(|name| (name, key.clone())));
                }
                roots.push(path);
            }
            for (key, path, on) in own.list(Kind::Skill) {
                let record = own.record.skills.get(&key);
                let item = record.and_then(|record| describe(Kind::Skill, &record.id));
                let mut row = skills::look(&path.join(MANIFEST)).unwrap_or_else(|| json!({}));
                let update = record
                    .zip(item.as_ref())
                    .is_some_and(|(own, (_, now))| own.revision != *now);
                let origin = match record {
                    Some(_) => "library",
                    None if path.is_symlink() => "link",
                    None => "own",
                };
                row["key"] = json!(key);
                row["scope"] = json!(own.reach);
                row["on"] = json!(on);
                row["update"] = json!(update);
                row["origin"] = json!(origin);
                row["blocked"] = json!(state.policies.denies(policy(Kind::Skill), &key));
                row["item"] = json!(item.map(|(item, _)| item));
                skills.push(row);
                roots.push(path.join(MANIFEST));
            }
        }
        for skill in known {
            let row = skill.describe();
            let path = row["path"].as_str().unwrap_or_default();
            if roots.iter().any(|own| Path::new(path).starts_with(own)) {
                continue;
            }
            let origin = match skill.place() {
                skills::Place::Files => "other",
                skills::Place::Built => "app",
                skills::Place::Server => "server",
            };
            skills.push(
                json!({"key":skill.id,"name":skill.name,"description":row["description"],
                "path":path,"on":true,"origin":origin}),
            );
        }

        let mut live = live.unwrap_or_default();
        let mut servers = Vec::new();
        for own in &state.owns {
            for config in own.configs() {
                for (key, _, value) in self::servers(&config) {
                    let status = live.iter().position(|own| own["name"] == key);
                    let status = status.map(|at| live.remove(at));
                    let id = own.record.servers.get(&key).map(|own| own.id.clone());
                    let same = || {
                        let url = plain(value["url"].as_str()?);
                        let mut items = shelf.as_ref()?.catalog.items.iter();
                        let own = |item: &&Item| {
                            let server = item.server.as_ref().and_then(|own| own.url.as_deref());
                            server.is_some_and(|own| plain(own) == url)
                        };
                        items.find(own).map(|item| item.id.clone())
                    };
                    let item = id.or_else(same);
                    let item = item.and_then(|id| describe(Kind::Mcp, &id));
                    let command = value["command"].as_array().map(|own| {
                        let words = own.iter().filter_map(Value::as_str);
                        words.collect::<Vec<_>>().join(" ")
                    });
                    servers.push(json!({
                        "key":key,"scope":own.reach,"origin":"own","url":value["url"],"command":command,
                        "on":value["disabled"] != true && value["enabled"] != false,
                        "blocked":state.policies.denies(policy(Kind::Mcp), &key),
                        "live":status,"item":item.map(|(item, _)| item),
                    }));
                }
            }
        }
        servers.extend(live.into_iter().map(|own| {
            let on = own["status"]["status"] != "disabled";
            let from = brought.iter().find(|(name, _)| own["name"] == **name);
            let from = from.map(|(_, plugin)| plugin);
            let origin = if from.is_some() { "plugin" } else { "managed" };
            json!({"key":own["name"],"origin":origin,"plugin":from,"on":on,"live":own})
        }));
        if let Some(hub) = Hub::find(&host) {
            for own in &mut servers {
                let name = own["key"].as_str().unwrap_or_default();
                if name.eq_ignore_ascii_case(hub::NAME) {
                    own["gateway"] = json!(true);
                }
            }
            for own in hub.servers() {
                let item = shelf.as_ref().and_then(|shelf| {
                    let item = called(shelf, &own.name)?;
                    Some(shelf.describe(item, &state))
                });
                servers.push(
                    json!({"key":own.name,"name":own.name,"description":own.about,
                    "origin":"hub","on":own.on,"item":item}),
                );
            }
            let (read, more) = hub.agents();
            let known =
                |rows: &[Value], own: &Value| rows.iter().any(|row| row["key"] == own["key"]);
            for (rows, more) in [(&mut skills, read), (&mut bundles, more)] {
                let more = more.into_iter().filter(|own| !known(rows, own));
                let more = more.collect::<Vec<_>>();
                rows.extend(more);
            }
        }
        let folders = Folders::read(&host.library.folder);
        for (kind, rows) in [
            (Kind::Skill, &mut skills),
            (Kind::Mcp, &mut servers),
            (Kind::Plugin, &mut bundles),
        ] {
            for row in rows {
                row["folder"] = json!(folders.of(kind, row));
            }
        }
        json!({"skills":skills,"servers":servers,"plugins":bundles,"folders":folders.show()})
    };
    let found = tokio::task::spawn_blocking(work).await;
    found.map_err(|_| unavailable())
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Adding {
    /// From the library.
    Item {
        of: Kind,
        id: String,
        scope: Reach,
        /// What it needs, by name.
        #[serde(default)]
        values: BTreeMap<String, String>,
        /// Whether the changes of the user may go.
        #[serde(default)]
        force: bool,
    },
    /// A server of the user, by its address.
    Mcp {
        name: String,
        url: String,
        scope: Reach,
    },
    /// A folder that stays where it is.
    Skill { path: PathBuf, scope: Reach },
}

/// Finishes a change even when the app leaves, then lets the projects follow it.
async fn change<F: Future<Output = Result<Value, Failure>> + Send>(
    main: Shared,
    directory: Option<PathBuf>,
    work: impl FnOnce(Shared) -> F + Send + 'static,
) -> Reply {
    let whole = async move {
        let host = main.at(directory.as_deref()).await?;
        let answer = work(host).await?;
        main.renew_all(None).await?;
        Ok(Json(answer))
    };
    tokio::spawn(whole).await.map_err(|_| unavailable())?
}

pub async fn add(
    Extract(main): Extract<Shared>,
    Query(place): Query<super::Place>,
    Json(adding): Json<Adding>,
) -> Reply {
    change(main, place.directory, move |host| adding.apply(host)).await
}

impl Adding {
    async fn apply(self, host: Shared) -> Result<Value, Failure> {
        match self {
            Self::Item {
                of: of @ (Kind::Skill | Kind::Plugin),
                id,
                scope,
                force,
                values,
            } => bring(&host, (of, &id), scope, force, values).await,
            Self::Item {
                of: Kind::Mcp,
                id,
                scope,
                values,
                ..
            } => {
                let shelf = super::shelf(&host).await?;
                let item = shelf.find(Kind::Mcp, &id).ok_or_else(missing)?;
                let server = item.server.clone().ok_or_else(missing)?;
                entry(&host, server, Some(id), scope, values).await
            }
            Self::Mcp { name, url, scope } => {
                let bad = |reason, text| refused(StatusCode::BAD_REQUEST, reason, text);
                let known = url::Url::parse(url.trim()).ok().filter(|url| {
                    let own = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
                    let secure = url.scheme() == "https" || (url.scheme() == "http" && own);
                    secure && url.username().is_empty() && url.password().is_none()
                });
                let known = known.ok_or_else(|| bad("url", "A secure address is needed"))?;
                if !named(&name) {
                    return Err(bad("name", "Another name is needed"));
                }
                let server = Server {
                    name,
                    url: Some(known.into()),
                    ..Server::default()
                };
                entry(&host, server, None, scope, BTreeMap::new()).await
            }
            Self::Skill { path, scope } => link(&host, path, scope).await,
        }
    }
}

fn permitted(state: &State, kind: Kind, key: &str) -> Result<(), Failure> {
    if state.policies.denies(policy(kind), key) {
        return Err(refused(StatusCode::BAD_REQUEST, "blocked", BLOCKED));
    }
    Ok(())
}

/// Puts the files of a skill or of a plugin in place.
async fn bring(
    host: &Shared,
    (kind, id): (Kind, &str),
    reach: Reach,
    force: bool,
    values: BTreeMap<String, String>,
) -> Result<Value, Failure> {
    let key = key(id);
    if !named(&key) {
        return Err(invalid());
    }
    let state = State::read(host).await?;
    permitted(&state, kind, &key)?;
    let (shelf, item, folder) = folder(host, kind, id).await?;
    let repository = shelf.repository(&item).ok_or_else(missing)?;
    let mut files = super::files(&host.library, repository, &folder).await?;
    let read = |name: &str| {
        let own = files.iter().find(|(path, _)| path == name);
        own.map(|(_, content)| &**content)
    };
    if kind == Kind::Skill && read(MANIFEST).is_none_or(<[u8]>::is_empty) {
        return Err(missing());
    }
    let servers = match kind {
        Kind::Plugin => plugins::servers(read(plugins::ABOUT), read(plugins::SERVERS)),
        _ => Map::new(),
    };
    let needs = plugins::needs(&servers);
    let wrong = |reason, text| refused(StatusCode::BAD_REQUEST, reason, text);
    if !needs.iter().all(|need| given(need, &values)) {
        return Err(wrong("needs", "What this plugin needs is missing"));
    }
    if servers.keys().any(|name| !named(name)) {
        return Err(wrong("unsafe", "This plugin cannot be installed safely"));
    }
    let _turn = TURN.lock().await;
    let host = host.clone();
    let work = move || {
        let mut own = State::load(&host).own(reach)?;
        let before = own.find(kind, &key);
        if let Some((path, _)) = &before {
            let known = own.known(kind).get(&key);
            match known.filter(|own| own.id == item.id) {
                None => {
                    return Err(conflict("taken", "Another one already has this name"));
                }
                Some(known) if !force && changed(path, known) => {
                    return Err(conflict("changed", "You changed its files"));
                }
                Some(_) => {}
            }
        }
        let root = own.root(kind);
        fs::create_dir_all(&root).map_err(failed)?;
        let mut secrets = None;
        if kind == Kind::Plugin {
            // It works from here, also when it is off for now.
            let home = root.join(&key);
            let mut names = BTreeMap::new();
            if !needs.is_empty() {
                let user = host.library.user.clone().ok_or_else(invalid)?;
                let (name, kept) = secret(&user, &needs, &values)?;
                let kept = kept.into_iter();
                names.extend(kept.map(|(name, own)| (name, own.as_str().unwrap_or("").to_owned())));
                secrets = Some(name);
            }
            let config = plugins::configured(servers, &home, &names);
            let config = config.ok_or_else(|| {
                let text = "This plugin cannot be installed safely";
                refused(StatusCode::BAD_REQUEST, "unsafe", text)
            })?;
            files.retain(|(path, _)| path != plugins::RECORD);
            let placed = files.into_iter().map(|(path, content)| {
                let content = plugins::placed(&path, content, &home);
                (path, content)
            });
            files = placed.collect();
            files.push((plugins::RECORD.to_owned(), config.to_string().into_bytes()));
        }
        // Beside its place, so that it arrives whole.
        let pending = tempfile::Builder::new().prefix(".new-").tempdir_in(&root);
        let pending = pending.map_err(failed)?;
        let fresh = pending.path().join("fresh");
        let write = || {
            for (path, content) in &files {
                let file = fresh.join(path);
                fs::create_dir_all(file.parent().unwrap_or(&fresh))?;
                fs::write(&file, content)?;
                if content.starts_with(b"#!") {
                    fs::set_permissions(&file, fs::Permissions::from_mode(0o755))?;
                }
            }
            let place = before.as_ref().map(|(path, _)| path.clone());
            let place = place.unwrap_or_else(|| root.join(&key));
            if before.is_some() {
                let old = pending.path().join("old");
                fs::rename(&place, &old)?;
                return fs::rename(&fresh, &place).or_else(|error| {
                    fs::rename(&old, &place)?;
                    Err(error)
                });
            }
            fs::rename(&fresh, &place)
        };
        write().map_err(failed)?;
        let digests = files.iter().map(|(path, own)| (path.clone(), digest(own)));
        let known = Skill {
            id: item.id.clone(),
            revision: item.revision.clone(),
            files: digests.collect(),
            secrets,
        };
        let old = own.known(kind).insert(key.clone(), known);
        forget(
            host.library.user.as_deref(),
            old.and_then(|old| old.secrets),
        );
        own.save().map_err(failed)?;
        Ok(json!({"key":key,"scope":reach}))
    };
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|_| unavailable())?
}

async fn link(host: &Shared, path: PathBuf, reach: Reach) -> Result<Value, Failure> {
    let _turn = TURN.lock().await;
    let host = host.clone();
    let work = move || {
        let real = path.canonicalize().ok().filter(|_| path.is_absolute());
        let real = real.filter(|own| skills::look(&own.join(MANIFEST)).is_some());
        let real = real.ok_or_else(|| {
            let text = "This folder has no SKILL.md that can be read";
            refused(StatusCode::BAD_REQUEST, "folder", text)
        })?;
        let key = key(&real.to_string_lossy());
        let state = State::load(&host);
        permitted(&state, Kind::Skill, &key)?;
        let own = state.own(reach)?;
        if !named(&key)
            || own.find(Kind::Skill, &key).is_some()
            || real.starts_with(own.root(Kind::Skill))
        {
            return Err(conflict("taken", "Another skill already has this name"));
        }
        let root = own.root(Kind::Skill);
        fs::create_dir_all(&root).map_err(failed)?;
        symlink(real, root.join(&key)).map_err(failed)?;
        Ok(json!({"key":key,"scope":reach}))
    };
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|_| unavailable())?
}

/// Keeps what the user gives in files only they can read, and says how the configuration names them.
fn keep(
    folder: &Path,
    needs: &[Need],
    values: &BTreeMap<String, String>,
) -> io::Result<Map<String, Value>> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    let mut named = Map::new();
    for (at, need) in needs.iter().enumerate() {
        let Some(value) = values.get(&need.name) else {
            continue;
        };
        // Made with rights for its owner only.
        let file = folder.join(at.to_string());
        store(&file, value.trim().as_bytes())?;
        let own = format!("{}{{file:{}}}", need.prefix, file.display());
        named.insert(need.name.clone(), json!(own));
    }
    Ok(named)
}

fn given(need: &Need, values: &BTreeMap<String, String>) -> bool {
    let own = values.get(&need.name).map(|own| own.trim());
    own.is_some_and(|own| !own.is_empty() && own.len() <= 8_192 && !own.contains(char::is_control))
}

/// Keeps what the user gives under a new name, which is returned with how the configuration says it.
fn secret(
    user: &Path,
    needs: &[Need],
    values: &BTreeMap<String, String>,
) -> Result<(String, Map<String, Value>), Failure> {
    let mut name = [0; 8];
    getrandom::fill(&mut name).map_err(|_| unavailable())?;
    let name = format!("{:016x}", u64::from_be_bytes(name));
    let named = keep(&user.join(SECRETS).join(&name), needs, values).map_err(failed)?;
    Ok((name, named))
}

async fn entry(
    host: &Shared,
    server: Server,
    id: Option<String>,
    reach: Reach,
    values: BTreeMap<String, String>,
) -> Result<Value, Failure> {
    if !server.needs.iter().all(|need| given(need, &values)) {
        let text = "What this server needs is missing";
        return Err(refused(StatusCode::BAD_REQUEST, "needs", text));
    }
    let _turn = TURN.lock().await;
    let host = host.clone();
    let work = move || {
        let state = State::load(&host);
        let taken = |key: &str| state.owns.iter().any(|own| own.holder(key).is_some());
        let again = id.as_ref().and_then(|id| {
            let own = state.owns.iter().find(|own| own.reach == reach)?;
            let mut known = own.record.servers.iter();
            let (key, _) = known.find(|(key, own)| own.id == *id && taken(key))?;
            Some(key.clone())
        });
        let key = match again {
            Some(key) => key,
            None if id.is_none() && taken(&server.name) => {
                return Err(conflict("taken", "Another server already has this name"));
            }
            None => {
                let more = (2..100).map(|at| format!("{}-{at}", server.name));
                let mut names = std::iter::once(server.name.clone()).chain(more);
                names.find(|name| !taken(name)).ok_or_else(invalid)?
            }
        };
        permitted(&state, Kind::Mcp, &key)?;
        let user = host.library.user.clone().ok_or_else(invalid)?;
        let mut own = state.own(reach)?;
        let mut secrets = None;
        let mut named = Map::new();
        if !server.needs.is_empty() {
            let (name, kept) = secret(&user, &server.needs, &values)?;
            (secrets, named) = (Some(name), kept);
        }
        let mut value = match &server.url {
            Some(url) => json!({"type":"remote","url":url}),
            None => json!({"type":"local","command":server.command}),
        };
        if !named.is_empty() {
            let place = if server.url.is_some() {
                "headers"
            } else {
                "environment"
            };
            value[place] = named.into();
        }
        shown::edit(&own.folder, |file| {
            file.set(&["mcp", "servers", &key], Some(&value))
        })
        .map_err(unwritten)?;
        let known = Installed {
            id: id.unwrap_or_default(),
            secrets,
        };
        let old = own.record.servers.insert(key.clone(), known);
        forget(Some(&user), old.and_then(|old| old.secrets));
        own.save().map_err(failed)?;
        Ok(json!({"key":key,"scope":reach}))
    };
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|_| unavailable())?
}

fn forget(user: Option<&Path>, secrets: Option<String>) {
    let Some((user, name)) = user.zip(secrets.filter(|name| named(name))) else {
        return;
    };
    if let Err(error) = fs::remove_dir_all(user.join(SECRETS).join(name)) {
        eprintln!("ArcCode cannot remove what a server used: {error}");
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    kind: Kind,
    key: String,
    scope: Reach,
    #[serde(default)]
    force: bool,
    /// Whether it is on, when that is what changes.
    on: Option<bool>,
}

pub async fn remove(
    Extract(main): Extract<Shared>,
    Query(place): Query<super::Place>,
    Json(target): Json<Target>,
) -> Reply {
    apply(main, place.directory, target, |host, target| {
        let mut own = State::load(host).own(target.scope)?;
        let key = &target.key;
        if target.kind == Kind::Mcp {
            let (folder, new) = own.holder(key).ok_or_else(missing)?;
            shown::edit(folder, |file| match new {
                true => file.clear(&["mcp", "servers", key]),
                false => file.clear(&["mcp", key]),
            })
            .map_err(unwritten)?;
            let old = own.record.servers.remove(key);
            if let Some(old) = old {
                forget(host.library.user.as_deref(), old.secrets);
                own.save().map_err(failed)?;
            }
            return Ok(());
        }
        let kind = target.kind;
        let (path, _) = own.find(kind, key).ok_or_else(missing)?;
        if path.is_symlink() {
            return fs::remove_file(path).map_err(failed);
        }
        let known = own.known(kind).get(key);
        let known = known.ok_or_else(|| conflict("own", "ArcCode did not install this one"))?;
        if !target.force && changed(&path, known) {
            return Err(conflict("changed", "You changed its files"));
        }
        fs::remove_dir_all(path).map_err(failed)?;
        let old = own.known(kind).remove(key);
        forget(
            host.library.user.as_deref(),
            old.and_then(|old| old.secrets),
        );
        own.save().map_err(failed)
    })
    .await
}

/// Turns one on or off, without losing it.
pub async fn switch(
    Extract(main): Extract<Shared>,
    Query(place): Query<super::Place>,
    Json(target): Json<Target>,
) -> Reply {
    apply(main, place.directory, target, |host, target| {
        let own = State::load(host).own(target.scope)?;
        let (key, on) = (&target.key, target.on.ok_or_else(invalid)?);
        if target.kind == Kind::Mcp {
            let (folder, new) = own.holder(key).ok_or_else(missing)?;
            let done = shown::edit(folder, |file| match new {
                true => {
                    let off = (!on).then(|| json!(true));
                    file.set(&["mcp", "servers", key, "enabled"], None)?;
                    file.set(&["mcp", "servers", key, "disabled"], off.as_ref())
                }
                false => file.set(&["mcp", key, "enabled"], Some(&json!(on))),
            });
            return done.map_err(unwritten);
        }
        let (path, was) = own.find(target.kind, key).ok_or_else(missing)?;
        if was == on {
            return Ok(());
        }
        let root = own.root(target.kind);
        let off = root.join(OFF);
        fs::create_dir_all(&off).map_err(failed)?;
        let place = if on { root } else { off };
        fs::rename(path, place.join(key)).map_err(failed)
    })
    .await
}

async fn apply(
    main: Shared,
    directory: Option<PathBuf>,
    target: Target,
    work: fn(&Shared, &Target) -> Result<(), Failure>,
) -> Reply {
    if !named(&target.key) {
        return Err(invalid());
    }
    change(main, directory, move |host| async move {
        let _turn = TURN.lock().await;
        let done = tokio::task::spawn_blocking(move || work(&host, &target)).await;
        done.map_err(|_| unavailable())??;
        Ok(json!({}))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_of_both_forms_are_known() {
        let config = json!({"mcp":{"timeout":3,"old":{"type":"local","command":["a"],"enabled":false},
            "servers":{"new":{"type":"remote","url":"https://a.b"}}}});
        let found = servers(&config);
        let names = found.iter().map(|own| (&*own.0, own.1));
        assert_eq!(names.collect::<Vec<_>>(), [("old", false), ("new", true)]);
        assert!(servers(&Value::Null).is_empty());
    }

    #[test]
    fn names_are_folders() {
        assert_eq!(key("owner/repo/react:hooks"), "react-hooks");
        assert_eq!(key("o/r/..secret"), "secret");
        assert!(named("a.b-c_1") && !named("") && !named(".a") && !named("a/b"));
    }

    #[test]
    fn what_the_user_changed_is_noticed() {
        let folder = tempfile::tempdir().unwrap();
        let own = folder.path();
        fs::write(own.join(MANIFEST), "one").unwrap();
        let files = BTreeMap::from([(MANIFEST.to_owned(), digest(b"one"))]);
        let known = Skill {
            files,
            ..Skill::default()
        };
        assert!(!changed(own, &known));
        fs::create_dir(own.join("__pycache__")).unwrap();
        fs::write(own.join("__pycache__/a.pyc"), "x").unwrap();
        assert!(!changed(own, &known));
        fs::write(own.join("mine.md"), "x").unwrap();
        assert!(changed(own, &known));
        fs::remove_file(own.join("mine.md")).unwrap();
        fs::write(own.join(MANIFEST), "two").unwrap();
        assert!(changed(own, &known));
    }
}
