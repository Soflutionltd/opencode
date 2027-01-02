//! The library of skills and MCP servers. Its catalog is made once a day by `arccode-library`, read when
//! the library is opened, and let go of when it is not looked at any more.
use super::{
    Failure, Reply, Shared, failure, invalid, locked, policies::Action, skills, unavailable,
};
use arccode_library::{Catalog, Category, Files, Folder, Item, Kind, Repository, Server, VERSION};
use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use futures_util::{StreamExt, TryStreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    num::NonZeroU16,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub mod figures;
pub mod files;
pub mod folders;
mod hub;
pub mod installed;
pub mod plugins;
mod suggest;

const SOURCE: &str = "https://github.com/Soflutionltd/arccode-library/releases/download/catalog";
const RAW: &str = "https://raw.githubusercontent.com";
const CATALOG: &str = "catalog.json.zst";
const FILES: &str = "files.json.zst";
/// A copy older than this is asked about again.
const FRESH: Duration = Duration::from_secs(12 * 60 * 60);
const IDLE: Duration = Duration::from_secs(5 * 60);
const PATIENCE: Duration = Duration::from_secs(30);
const SOON: Duration = Duration::from_secs(2);
const PACKED: usize = 32 * 1024 * 1024;
const PLAIN: u64 = 128 * 1024 * 1024;
/// A skill, with all of its files.
const WEIGHT: usize = 10 * 1024 * 1024;
const TEXT: usize = 256 * 1024;
const AT_ONCE: usize = 8;
const PAGE: usize = 50;
/// Installs a skill needs to be ranked by stars. Large projects keep skills only made for working on them.
const USED: u32 = 5_000;
const FOLLOWED: u32 = 500;
const MANIFEST: &str = "SKILL.md";

/// Offers the library.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    /// A port of this computer that stands in for GitHub, for fixtures.
    port: Option<NonZeroU16>,
}

/// What is known of the copy on disk.
#[derive(Serialize, Deserialize, Default)]
struct Copy {
    etag: Option<String>,
    checked: u64,
}

struct Held {
    shelf: Arc<Shelf>,
    used: Instant,
}

#[derive(Default)]
pub struct Library {
    source: Option<(String, String)>,
    folder: PathBuf,
    /// The user's own configuration folder.
    user: Option<PathBuf>,
    held: Mutex<Option<Held>>,
    /// Held while a copy is replaced.
    turn: tokio::sync::Mutex<()>,
}

/// The catalog with what its lists need.
pub struct Shelf {
    catalog: Catalog,
    /// How many of its kind a repository has, and the place of the one installed most.
    groups: HashMap<(Kind, usize), (usize, usize)>,
}

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.unwrap_or_default().as_secs()
}

fn offline() -> Failure {
    refused(
        StatusCode::SERVICE_UNAVAILABLE,
        "offline",
        "The library cannot be reached",
    )
}

/// A refusal the app has words for.
fn refused(status: StatusCode, reason: &str, text: &str) -> Failure {
    let tag = match status {
        StatusCode::CONFLICT => "ConflictError",
        StatusCode::NOT_FOUND => "NotFoundError",
        StatusCode::SERVICE_UNAVAILABLE => "ServiceUnavailableError",
        _ => "InvalidRequestError",
    };
    let mut refused = failure(status, tag, text);
    refused.1["reason"] = json!(reason);
    refused
}

fn missing() -> Failure {
    refused(
        StatusCode::NOT_FOUND,
        "missing",
        "This is not in the library any more",
    )
}

/// Replaced in one step, so a crash never leaves half a file.
fn store(file: &Path, content: &[u8]) -> std::io::Result<()> {
    let folder = file.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;
    let mut copy = tempfile::NamedTempFile::new_in(folder)?;
    copy.write_all(content)?;
    copy.persist(file)?;
    Ok(())
}

fn unpack<T: serde::de::DeserializeOwned>(packed: &[u8]) -> Option<T> {
    let mut text = Vec::new();
    let reader = zstd::Decoder::new(packed).ok()?;
    reader.take(PLAIN).read_to_end(&mut text).ok()?;
    serde_json::from_slice(&text).ok()
}

impl Shelf {
    fn new(catalog: Catalog) -> Option<Self> {
        let known = catalog.repositories.len();
        let whole = |item: &Item| item.repository.is_none_or(|at| at < known);
        if catalog.version > VERSION || !catalog.items.iter().all(whole) {
            return None;
        }
        let mut groups = HashMap::new();
        for (place, item) in catalog.items.iter().enumerate() {
            let Some(repository) = item.repository else {
                continue;
            };
            let (count, best) = groups
                .entry((item.kind, repository))
                .or_insert((0_usize, place));
            *count += 1;
            if catalog.items[*best].installs < item.installs {
                *best = place;
            }
        }
        Some(Self { catalog, groups })
    }

    fn repository(&self, item: &Item) -> Option<&Repository> {
        self.catalog.repositories.get(item.repository?)
    }

    fn stars(&self, item: &Item) -> u32 {
        self.repository(item).map_or(0, |own| own.stars)
    }

    fn find(&self, kind: Kind, id: &str) -> Option<&Item> {
        let mut items = self.catalog.items.iter();
        items.find(|item| item.kind == kind && item.id == id)
    }

    /// The one its repository is shown by.
    fn leads(&self, place: usize) -> bool {
        let item = &self.catalog.items[place];
        let group = item
            .repository
            .and_then(|own| self.groups.get(&(item.kind, own)));
        group.is_none_or(|(_, best)| *best == place)
    }

    fn ranked(&self, place: usize) -> bool {
        let item = &self.catalog.items[place];
        item.kind != Kind::Skill || item.installs >= USED
    }

    fn describe(&self, item: &Item, state: &installed::State) -> Value {
        let own = self.repository(item);
        let owner = own.and_then(|own| own.name.split('/').next());
        let server = item.server.as_ref();
        json!({
            "kind":item.kind,"id":item.id,"name":item.name,"about":item.about,"category":item.category,
            "publisher":item.publisher.as_deref().or(owner),
            "repository":own.map(|own| &own.name),
            "icon":item.icon.as_ref().or(own.map(|own| &own.icon)),
            "stars":self.stars(item),"updated":own.map(|own| &own.pushed),
            "license":own.and_then(|own| own.license.as_ref()),
            "official":item.official,"installs":item.installs,"weeks":item.weeks,"scripts":item.scripts,
            "more":item.repository.and_then(|own| self.groups.get(&(item.kind, own))).map_or(0, |(count, _)| count - 1),
            "local":server.is_some_and(|own| own.url.is_none()),
            "installed":state.scope(item).map(|own| json!(own)).or_else(|| state.behind(item).then(|| json!("hub"))),"blocked":state.blocks(item),
        })
    }
}

/// A day such as `2026-12-27` as a number that grows.
fn day(text: &str) -> f64 {
    text.replace('-', "").parse().unwrap_or_default()
}

/// How much faster it is installed than before.
fn growth(item: &Item) -> f64 {
    let Some((last, before)) = item.weeks.split_last().filter(|(_, own)| own.len() > 1) else {
        return 0.0;
    };
    let usual = before.iter().copied().map(f64::from).sum::<f64>() / before.len() as f64;
    // A few installs more double a small number.
    if *last < 1_500 || usual < 300.0 {
        return 0.0;
    }
    f64::from(*last) / usual - 1.0
}

impl Library {
    pub fn new(launch: Option<Launch>, storage: &Path, user: Option<PathBuf>) -> Self {
        let source = launch.map(|launch| match launch.port {
            Some(port) => {
                let own = format!("http://127.0.0.1:{port}");
                (own.clone(), own)
            }
            None => (SOURCE.to_owned(), RAW.to_owned()),
        });
        Self {
            source,
            folder: storage.join("library"),
            user,
            ..Self::default()
        }
    }

    fn sources(&self) -> Result<&(String, String), Failure> {
        self.source.as_ref().ok_or_else(invalid)
    }

    fn web(&self) -> Result<reqwest::Client, Failure> {
        let web = reqwest::Client::builder()
            .user_agent("arccode")
            .timeout(PATIENCE);
        web.build().map_err(|_| unavailable())
    }

    async fn download(
        &self,
        address: &str,
        etag: Option<&str>,
        limit: usize,
    ) -> Option<(StatusCode, Option<String>, Vec<u8>)> {
        let mut request = self.web().ok()?.get(address);
        if let Some(etag) = etag {
            request = request.header("if-none-match", etag);
        }
        let mut reply = request.send().await.ok()?;
        let status = reply.status();
        let etag = reply.headers().get("etag");
        let etag = etag.and_then(|own| own.to_str().ok()).map(str::to_owned);
        let mut body = Vec::new();
        while let Some(part) = reply.chunk().await.ok()? {
            if body.len() + part.len() > limit {
                return None;
            }
            body.extend_from_slice(&part);
        }
        Some((status, etag, body))
    }

    fn copy(&self) -> Copy {
        let text = fs::read(self.folder.join("state.json")).unwrap_or_default();
        serde_json::from_slice(&text).unwrap_or_default()
    }

    async fn stored(&self, name: &'static str, content: Vec<u8>) {
        let file = self.folder.join(name);
        let done = tokio::task::spawn_blocking(move || store(&file, &content)).await;
        // Without its copy the next opening downloads it again.
        if !matches!(done, Ok(Ok(()))) {
            eprintln!("ArcCode cannot keep its copy of the library");
        }
    }

    /// The catalog of today, or nothing when the copy already is.
    async fn refresh(&self) -> Result<Option<Shelf>, Failure> {
        let mut copy = self.copy();
        let kept = self.folder.join(CATALOG).is_file();
        let etag = copy.etag.take().filter(|_| kept);
        let address = format!("{}/{CATALOG}", self.sources()?.0);
        let reply = self.download(&address, etag.as_deref(), PACKED).await;
        let (status, fresh, packed) = reply.ok_or_else(offline)?;
        let shelf = match status {
            StatusCode::NOT_MODIFIED if etag.is_some() => {
                copy.etag = etag;
                None
            }
            StatusCode::OK => {
                copy.etag = fresh;
                let read = packed.clone();
                let read = tokio::task::spawn_blocking(move || Shelf::new(unpack(&read)?));
                let shelf = read.await.map_err(|_| unavailable())?;
                let shelf = shelf.ok_or_else(offline)?;
                self.stored(CATALOG, packed).await;
                Some(shelf)
            }
            _ => return Err(offline()),
        };
        copy.checked = now();
        let state = serde_json::to_vec(&copy).map_err(|_| unavailable())?;
        self.stored("state.json", state).await;
        Ok(shelf)
    }

    fn hold(&self, shelf: Shelf) -> Arc<Shelf> {
        let shelf = Arc::new(shelf);
        let used = Instant::now();
        *locked(&self.held) = Some(Held {
            shelf: shelf.clone(),
            used,
        });
        shelf
    }

    fn held(&self) -> Option<Arc<Shelf>> {
        let mut held = locked(&self.held);
        let held = held.as_mut()?;
        held.used = Instant::now();
        Some(held.shelf.clone())
    }
}

/// The catalog. An old copy is shown while the one of today is read.
async fn shelf(host: &Shared) -> Result<Arc<Shelf>, Failure> {
    let library = &host.library;
    library.sources()?;
    if let Some(shelf) = library.held() {
        return Ok(shelf);
    }
    let _turn = library.turn.lock().await;
    if let Some(shelf) = library.held() {
        return Ok(shelf);
    }
    let file = library.folder.join(CATALOG);
    let read = tokio::task::spawn_blocking(move || Shelf::new(unpack(&fs::read(file).ok()?)?));
    let shelf = match read.await.map_err(|_| unavailable())? {
        Some(shelf) => library.hold(shelf),
        None => {
            // A copy that cannot be read is not one.
            let _ = fs::remove_file(library.folder.join(CATALOG));
            let fresh = library.refresh().await?;
            let shelf = library.hold(fresh.ok_or_else(offline)?);
            host.feed.send("library.updated", &json!({}));
            shelf
        }
    };
    let host = host.clone();
    tokio::spawn(async move { keep(host).await });
    Ok(shelf)
}

/// The package a command runs, without its version.
fn package(command: &[String]) -> Option<&str> {
    let (_, rest) = command.split_first()?;
    let own = rest.iter().find(|own| !own.starts_with('-'))?;
    let end = own.char_indices().skip(1).find(|(_, own)| *own == '@');
    Some(&own[..end.map_or(own.len(), |(at, _)| at)])
}

/// The copy of the catalog, when there is one. Nothing is downloaded for that.
async fn copy(host: &Shared) -> Option<Arc<Shelf>> {
    if let Some(shelf) = host.library.held() {
        return Some(shelf);
    }
    let file = host.library.folder.join(CATALOG);
    let read = tokio::task::spawn_blocking(move || Shelf::new(unpack(&fs::read(file).ok()?)?));
    Some(Arc::new(read.await.ok()??))
}

/// The items of the catalog for a server that is set, those of who makes the service first.
fn alike<'a>(shelf: &'a Shelf, url: Option<&str>, command: &[String]) -> Vec<&'a Item> {
    let same = |item: &&Item| {
        let own = item.server.as_ref().filter(|_| item.kind == Kind::Mcp);
        own.is_some_and(|own| match url {
            Some(url) => own.url.as_ref().is_some_and(|own| {
                own.trim_end_matches('/')
                    .eq_ignore_ascii_case(url.trim_end_matches('/'))
            }),
            None => {
                let known = package(&own.command);
                known.is_some() && known == package(command)
            }
        })
    };
    let mut same = shelf.catalog.items.iter().filter(same).collect::<Vec<_>>();
    same.sort_by_key(|item| !item.official);
    same
}

/// Who makes a server that is set and where its code is, when the copy of the catalog has it.
pub async fn known(host: &Shared, url: Option<&str>, command: &[String]) -> Option<Value> {
    let shelf = copy(host).await?;
    let item = *alike(&shelf, url, command).first()?;
    let repository = shelf.repository(item).map(|own| &own.name);
    Some(json!({"about":item.about,"official":item.official,"repository":repository}))
}

/// The name and the picture of a server that is set, when the copy of the catalog has it.
pub async fn shown(
    host: &Shared,
    name: &str,
    url: Option<&str>,
    command: &[String],
) -> Option<(Option<String>, Option<String>)> {
    let shelf = copy(host).await?;
    let icon = |item: &Item| {
        let own = shelf.repository(item).map(|own| &own.icon);
        item.icon.as_ref().or(own).cloned()
    };
    match alike(&shelf, url, command).first() {
        Some(item) => Some((Some(item.name.clone()), icon(item))),
        // Only the name is alike: the picture may be right, but the name is the one of the user.
        None => installed::called(&shelf, name).map(|item| (None, icon(item))),
    }
}

/// The catalog when it is here soon. What is on this computer does not wait for the network: the page is
/// told once the catalog comes.
async fn soon(host: &Shared) -> Option<Arc<Shelf>> {
    let own = host.clone();
    let reading = tokio::spawn(async move { shelf(&own).await.ok() });
    let reading = tokio::time::timeout(SOON, reading).await;
    reading.ok()?.ok()?
}

/// Looks after the catalog while it is used.
async fn keep(host: Shared) {
    let library = host.library.clone();
    let feed = host.feed.clone();
    // The library outlives a folder that is closed.
    drop(host);
    loop {
        if now().saturating_sub(library.copy().checked) > FRESH.as_secs() {
            let _turn = library.turn.lock().await;
            if let Ok(Some(shelf)) = library.refresh().await {
                library.hold(shelf);
                feed.send("library.updated", &json!({}));
            }
        }
        tokio::time::sleep(IDLE).await;
        let mut held = locked(&library.held);
        if held.as_ref().is_none_or(|own| own.used.elapsed() >= IDLE) {
            *held = None;
            return;
        }
    }
}

/// The files of an item, with the catalog of the same day.
async fn folder(
    host: &Shared,
    kind: Kind,
    id: &str,
) -> Result<(Arc<Shelf>, Item, Folder), Failure> {
    let library = &host.library;
    let mut shelf = shelf(host).await?;
    let key = match kind {
        Kind::Plugin => format!("plugin:{id}"),
        _ => id.to_owned(),
    };
    let pick = |packed: Vec<u8>| {
        let key = key.clone();
        let work = move || {
            let mut files = unpack::<Files>(&packed)?;
            Some((files.made, files.items.remove(&key)))
        };
        async { tokio::task::spawn_blocking(work).await.ok().flatten() }
    };
    let file = library.folder.join(FILES);
    let kept = pick(tokio::fs::read(&file).await.unwrap_or_default()).await;
    let found = match kept.filter(|(made, _)| *made == shelf.catalog.made) {
        Some((_, found)) => found,
        None => {
            let _turn = library.turn.lock().await;
            let address = format!("{}/{FILES}", library.sources()?.0);
            let reply = library.download(&address, None, PACKED).await;
            let (_, _, packed) = reply
                .filter(|(status, ..)| *status == StatusCode::OK)
                .ok_or_else(offline)?;
            let (made, found) = pick(packed.clone()).await.ok_or_else(offline)?;
            if made != shelf.catalog.made {
                let fresh = library.refresh().await?.ok_or_else(offline)?;
                shelf = library.hold(fresh);
            }
            library.stored(FILES, packed).await;
            found
        }
    };
    let item = shelf.find(kind, id).ok_or_else(missing)?.clone();
    Ok((shelf, item, found.ok_or_else(missing)?))
}

/// A path that stays in its folder.
fn safe(path: &str) -> bool {
    !path.contains(['\\', '\0', ':'])
        && path.split('/').all(|own| {
            !own.is_empty() && own != "." && own != ".." && !own.eq_ignore_ascii_case(".git")
        })
}

/// One file as it was when the catalog was made.
async fn file(
    library: &Library,
    repository: &Repository,
    path: &str,
    limit: usize,
) -> Result<Vec<u8>, Failure> {
    let mut address = url::Url::parse(&library.sources()?.1).map_err(|_| unavailable())?;
    address
        .path_segments_mut()
        .map_err(|()| unavailable())?
        .pop_if_empty()
        .extend(repository.name.split('/'))
        .push(&repository.commit)
        .extend(path.split('/'));
    let reply = library.download(address.as_str(), None, limit).await;
    let (status, _, content) = reply.ok_or_else(offline)?;
    if status == StatusCode::NOT_FOUND {
        return Err(missing());
    }
    if status != StatusCode::OK {
        return Err(offline());
    }
    Ok(content)
}

fn join(folder: &Folder, path: &str) -> String {
    match &*folder.path {
        "" => path.to_owned(),
        own => format!("{own}/{path}"),
    }
}

/// All the files of a skill.
async fn files(
    library: &Library,
    repository: &Repository,
    folder: &Folder,
) -> Result<Vec<(String, Vec<u8>)>, Failure> {
    let weight = folder.files.iter().map(|(_, size)| *size as usize);
    let safe = folder.files.iter().all(|(path, _)| safe(path));
    if !safe || weight.sum::<usize>() > WEIGHT {
        return Err(refused(
            StatusCode::BAD_REQUEST,
            "unsafe",
            "This skill cannot be installed safely",
        ));
    }
    let work = folder
        .files
        .clone()
        .into_iter()
        .map(|(path, size)| async move {
            let content = file(library, repository, &join(folder, &path), size as usize).await?;
            Ok((path, content))
        });
    stream::iter(work).buffered(AT_ONCE).try_collect().await
}

#[derive(Deserialize, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Sort {
    #[default]
    Stars,
    Installs,
    Rising,
    /// Changed last.
    Recent,
}

#[derive(Deserialize)]
pub struct Asked {
    #[serde(rename = "location[directory]")]
    directory: Option<PathBuf>,
    kind: Option<Kind>,
    category: Option<Category>,
    #[serde(default)]
    sort: Sort,
    #[serde(default)]
    text: String,
    /// Only what this repository has.
    repository: Option<String>,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

/// How well an item answers a search. Every word must be found.
fn matching(item: &Item, repository: Option<&Repository>, words: &[String]) -> Option<u32> {
    let (name, about) = (item.name.to_lowercase(), item.about.to_lowercase());
    let id = item.id.to_lowercase();
    let owner = repository.map(|own| own.name.to_lowercase());
    let mut score = 0;
    for word in words {
        score += if name == *word {
            8
        } else if name.split(' ').any(|own| own == word) {
            5
        } else if name.contains(word) {
            4
        } else if id.contains(word) || owner.as_ref().is_some_and(|own| own.contains(word)) {
            2
        } else if about.contains(word) {
            1
        } else {
            return None;
        };
    }
    Some(score + 6 * u32::from(name == words.join(" ")))
}

pub async fn list(State(host): State<Shared>, Query(asked): Query<Asked>) -> Reply {
    let host = host.at(asked.directory.as_deref()).await?;
    let shelf = shelf(&host).await?;
    let state = installed::State::read(&host).await?;
    let words = asked.text.to_lowercase();
    let words = words.split_whitespace().map(str::to_owned);
    let words = words.collect::<Vec<_>>();
    // Stars belong to a repository: it is shown once, by its best skill.
    let grouped = asked.sort == Sort::Stars && words.is_empty() && asked.repository.is_none();
    let items = shelf.catalog.items.iter().enumerate();
    let items = items.filter(|(place, item)| {
        asked.kind.is_none_or(|kind| kind == item.kind)
            && asked.category.is_none_or(|own| own == item.category)
            && asked.repository.as_ref().is_none_or(|own| {
                shelf
                    .repository(item)
                    .is_some_and(|known| known.name == *own)
            })
            && (!grouped || shelf.ranked(*place))
            && (!grouped
                || item.kind != Kind::Skill
                || asked.category.is_some()
                || shelf.leads(*place))
    });
    let mut found = items
        .filter_map(|(_, item)| {
            let score = matching(item, shelf.repository(item), &words)?;
            let order = match asked.sort {
                Sort::Stars => f64::from(shelf.stars(item)),
                Sort::Installs => f64::from(item.installs),
                Sort::Rising => growth(item),
                Sort::Recent => shelf.repository(item).map_or(0.0, |own| day(&own.pushed)),
            };
            Some((item, score, order))
        })
        .filter(|(.., order)| asked.sort != Sort::Rising || *order > 0.0)
        .collect::<Vec<_>>();
    found.sort_by(|a, b| {
        let popular = |item: &Item| (item.installs, item.official);
        b.1.cmp(&a.1)
            .then(b.2.total_cmp(&a.2))
            .then_with(|| popular(b.0).cmp(&popular(a.0)))
    });
    if grouped && asked.category.is_some() {
        let mut seen = std::collections::HashSet::new();
        found.retain(|(item, ..)| {
            item.kind != Kind::Skill || item.repository.is_none_or(|own| seen.insert(own))
        });
    }
    let total = found.len();
    let page = found.into_iter().skip(asked.offset);
    let page = page.take(asked.limit.unwrap_or(PAGE).min(200));
    let items = page.map(|(item, ..)| shelf.describe(item, &state));
    let items = items.collect::<Vec<_>>();
    Ok(Json(
        json!({"total":total,"made":shelf.catalog.made,"items":items}),
    ))
}

/// The server of the library with this identifier, or the best known one of that name.
pub async fn server(host: &Shared, wanted: &str) -> Result<Option<(Item, Server)>, Failure> {
    let shelf = shelf(host).await?;
    let found = shelf.find(Kind::Mcp, wanted);
    let found = found.or_else(|| installed::called(&shelf, wanted));
    Ok(found.and_then(|item| Some((item.clone(), item.server.clone()?))))
}

/// The servers that answer a search, with what each needs.
pub async fn services(host: &Shared, query: &str) -> Result<Vec<Value>, Failure> {
    const MOST: usize = 8;
    let shelf = shelf(host).await?;
    let words = query.to_lowercase();
    let words = words.split_whitespace().map(str::to_owned);
    let words = words.collect::<Vec<_>>();
    let items = shelf
        .catalog
        .items
        .iter()
        .filter(|own| own.kind == Kind::Mcp);
    let mut found = items
        .filter_map(|item| Some((matching(item, shelf.repository(item), &words)?, item)))
        .collect::<Vec<_>>();
    found
        .sort_by_key(|(score, item)| std::cmp::Reverse((*score, item.official, shelf.stars(item))));
    let found = found.into_iter().take(MOST).filter_map(|(_, item)| {
        let server = item.server.as_ref()?;
        let mut shown = json!({"item":item.id,"name":item.name,"about":item.about,"official":item.official,
            "needs":server.needs.iter().map(|own| json!({"name":own.name,"about":own.about,"secret":own.secret})).collect::<Vec<_>>()});
        match &server.url {
            Some(url) => shown["address"] = json!(url),
            None => shown["command"] = json!(server.command),
        }
        Some(shown)
    });
    Ok(found.collect())
}

#[derive(Deserialize)]
pub struct Place {
    #[serde(rename = "location[directory]")]
    directory: Option<PathBuf>,
}

/// The first page: what suits the project, what rises, and the best of each kind.
pub async fn home(State(host): State<Shared>, Query(place): Query<Place>) -> Reply {
    const EACH: usize = 9;
    let host = host.at(place.directory.as_deref()).await?;
    let shelf = shelf(&host).await?;
    let state = installed::State::read(&host).await?;
    let directory = host.feed.directory.clone();
    let own = !host.project.starts_with("scratch-") && host.project != "global";
    let topics = tokio::task::spawn_blocking(move || match own {
        true => suggest::topics(&directory),
        false => Vec::new(),
    });
    let topics = topics.await.map_err(|_| unavailable())?;
    let show = |item: &Item| shelf.describe(item, &state);
    let picks = suggest::picks(&shelf, &topics, &state);
    let picks = picks.into_iter().map(|(item, topic)| {
        let mut shown = show(item);
        shown["topic"] = json!(topic);
        shown
    });
    let best = |kind: Kind| {
        let items = shelf.catalog.items.iter().enumerate();
        let items = items.filter(|(place, item)| {
            item.kind == kind && shelf.leads(*place) && shelf.ranked(*place)
        });
        let mut items = items.map(|(_, item)| item).collect::<Vec<_>>();
        items.sort_by_key(|item| std::cmp::Reverse((shelf.stars(item), item.installs)));
        items
    };
    let mut rising = best(Kind::Skill);
    // Installs alone can be pushed up: the first page only shows what people follow.
    rising.retain(|item| growth(item) > 0.0 && shelf.stars(item) >= FOLLOWED);
    rising.sort_by(|a, b| growth(b).total_cmp(&growth(a)));
    let rising = rising.into_iter().take(EACH).map(|item| {
        let mut shown = show(item);
        shown["growth"] = json!((growth(item) * 100.0).round());
        shown
    });
    let servers = suggest::SERVICES
        .iter()
        .filter_map(|name| shelf.find(Kind::Mcp, name));
    let folders = suggest::folders(&shelf);
    let (theme, featured) = suggest::featured(&shelf, shelf.catalog.made);
    let count = |kind| {
        shelf
            .catalog
            .items
            .iter()
            .filter(move |own| own.kind == kind)
    };
    Ok(Json(json!({
        "made":shelf.catalog.made,
        "total":{"skill":count(Kind::Skill).count(),"mcp":count(Kind::Mcp).count(),"plugin":count(Kind::Plugin).count()},
        "topics":topics,
        "picks":picks.collect::<Vec<_>>(),
        "rising":rising.collect::<Vec<_>>(),
        "skills":best(Kind::Skill).into_iter().take(EACH).map(show).collect::<Vec<_>>(),
        "servers":servers.map(show).collect::<Vec<_>>(),
        "folders":folders,
        "featured":{"theme":theme,"items":featured.into_iter().map(show).collect::<Vec<_>>()},
    })))
}

#[derive(Deserialize)]
pub struct One {
    #[serde(rename = "location[directory]")]
    directory: Option<PathBuf>,
    kind: Kind,
    id: String,
}

/// All there is to know before it is added, with the very text the model would read.
pub async fn item(State(host): State<Shared>, Query(one): Query<One>) -> Reply {
    let host = host.at(one.directory.as_deref()).await?;
    let state = installed::State::read(&host).await?;
    let mut shelf = shelf(&host).await?;
    let mut item = shelf.find(one.kind, &one.id).ok_or_else(missing)?.clone();
    let (mut text, mut content) = (None, Vec::new());
    if one.kind == Kind::Skill {
        let (fresh, found, folder) = folder(&host, one.kind, &one.id).await?;
        let repository = fresh.repository(&found).ok_or_else(missing)?;
        let path = join(&folder, MANIFEST);
        let read = file(&host.library, repository, &path, TEXT).await?;
        text = Some(String::from_utf8_lossy(&read).into_owned());
        content = folder.files;
        (shelf, item) = (fresh, found);
    }
    let mut plugin = Value::Null;
    if one.kind == Kind::Plugin {
        let (fresh, found, folder) = folder(&host, one.kind, &one.id).await?;
        let repository = fresh.repository(&found).ok_or_else(missing)?;
        let read = async |name: &str| {
            if !folder.files.iter().any(|(path, _)| path == name) {
                return Ok(None);
            }
            let path = join(&folder, name);
            let own = file(&host.library, repository, &path, TEXT).await;
            own.map(Some)
        };
        let (about, own) = (read(plugins::ABOUT).await?, read(plugins::SERVERS).await?);
        let servers = plugins::servers(about.as_deref(), own.as_deref());
        let paths = folder.files.iter().map(|(path, _)| &**path);
        plugin = json!({"parts":plugins::parts(paths),"needs":plugins::needs(&servers),"servers":servers});
        content = folder.files;
        (shelf, item) = (fresh, found);
    }
    let siblings = shelf.catalog.items.iter().filter(|own| {
        own.kind == item.kind && own.repository == item.repository && own.id != item.id
    });
    let mut siblings = siblings.collect::<Vec<_>>();
    if item.repository.is_none() {
        siblings.clear();
    }
    siblings.sort_by_key(|own| std::cmp::Reverse(own.installs));
    let siblings = siblings.into_iter().take(6);
    let siblings = siblings.map(|own| shelf.describe(own, &state));
    let mut shown = shelf.describe(&item, &state);
    shown["text"] = json!(text);
    shown["files"] = json!(content);
    shown["siblings"] = json!(siblings.collect::<Vec<_>>());
    shown["server"] = json!(item.server);
    shown["plugin"] = plugin;
    Ok(Json(shown))
}

fn policy(kind: Kind) -> Action {
    match kind {
        Kind::Skill => Action::Skill,
        Kind::Mcp => Action::Mcp,
        Kind::Plugin => Action::Plugin,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_stay_in_their_folder() {
        assert!(safe("SKILL.md") && safe("a/b.py") && safe(".hidden"));
        for path in [
            "",
            "/a",
            "a//b",
            "../a",
            "a/../b",
            "a\\b",
            ".git/hooks",
            "c:a",
        ] {
            assert!(!safe(path), "{path}");
        }
    }

    #[test]
    fn a_search_needs_every_word_and_prefers_names() {
        let item = |name: &str, about: &str| Item {
            kind: Kind::Skill,
            id: format!("o/r/{name}"),
            name: name.into(),
            about: about.into(),
            category: Category::Design,
            repository: None,
            publisher: None,
            icon: None,
            official: false,
            installs: 0,
            weeks: vec![1_000, 1_000, 3_000],
            revision: String::new(),
            scripts: 0,
            server: None,
        };
        let words = ["rust".to_owned()];
        let score = |own: &Item| matching(own, None, &words);
        assert!(score(&item("Rust", "")) > score(&item("Trust Me", "")));
        assert!(score(&item("Trust Me", "")) > score(&item("Speed", "For Rust")));
        assert_eq!(matching(&item("Rust", ""), None, &["go".into()]), None);
        assert!((growth(&item("Rust", "")) - 2.0).abs() < 0.01);
    }
}
