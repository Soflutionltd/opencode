//! The folders of one profile. They share a catalog and accounts, never a tool registry or terminals.
use super::{
    Failure, Host, Shared, Store,
    access::{Control, Settings},
    config, extensions, failure,
    files::{clean, repository},
    invalid, locked,
    policies::Statement,
    terminal, unavailable,
};
use arccode_server::places::{Found, Known};
use axum::{extract::State, http::StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::OnceCell,
    task::{JoinHandle, JoinSet},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub id: String,
    pub directory: PathBuf,
    #[serde(default)]
    pub extensions: Vec<PathBuf>,
    #[serde(default)]
    pub terminal: bool,
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub mcp: super::mcp::Settings,
    pub permissions: Option<serde_json::Value>,
}

pub struct Prepared {
    directory: PathBuf,
    terminal: bool,
    sources: Vec<extensions::Source>,
    tools: bool,
    mcp: super::mcp::Settings,
    access: Settings,
    setup: config::Setup,
}

/// What the profile says for all of its projects.
pub struct Common {
    pub launch: Option<config::Launch>,
    pub control: Option<Control>,
    pub policies: Vec<Statement>,
    pub inspect: bool,
}

impl Common {
    pub fn load(
        &self,
        directory: &Path,
        permissions: Option<serde_json::Value>,
        mcp: super::mcp::Settings,
    ) -> Result<config::Loaded, &'static str> {
        let permissions = permissions.map(|value| super::edits::rules(&value));
        let permissions = permissions.transpose().map_err(|_| "permissions")?;
        let given = config::Given {
            // A diagnostic reads nothing but the launch object.
            launch: self.launch.as_ref().filter(|_| !self.inspect),
            control: self.control.as_ref(),
            policies: &self.policies,
            permissions: permissions.unwrap_or_default(),
            mcp,
        };
        config::load(directory, given)
    }

    fn prepare(&self, project: Project) -> Result<Prepared, &'static str> {
        if !project.tools && !project.mcp.is_empty() {
            return Err("MCP servers require the built-in tools");
        }
        let loaded = self.load(&project.directory, project.permissions, project.mcp)?;
        let policies = loaded.setup.policies.clone();
        let sources = if self.inspect {
            vec![]
        } else {
            extensions::sources(&project.extensions, &policies)?
        };
        Ok(Prepared {
            directory: project.directory,
            terminal: project.terminal && !self.inspect,
            sources,
            tools: project.tools,
            access: Settings::new(loaded.permissions, self.control.clone(), policies)?,
            mcp: if self.inspect {
                Default::default()
            } else {
                loaded.mcp
            },
            setup: loaded.setup,
        })
    }
}

/// What a folder is opened with while the service runs.
pub struct Opener {
    pub common: Common,
    pub extensions: Vec<PathBuf>,
    pub terminal: bool,
    pub tools: bool,
    pub mcp: super::mcp::Settings,
    pub permissions: Option<serde_json::Value>,
    /// Where the service keeps its own files, and what commands print.
    pub data: PathBuf,
    /// Where those it makes for conversations go: worktrees, and folders without a project.
    pub folders: PathBuf,
    pub outputs: PathBuf,
}

/// The folders in use besides the first one, which holds them for all.
#[derive(Default)]
pub struct Places {
    known: Mutex<BTreeMap<PathBuf, Arc<OnceCell<Shared>>>>,
    /// Without it, the folders are those of the launch object.
    pub open: Option<Arc<Opener>>,
    inventories: Mutex<Vec<JoinHandle<()>>>,
    /// One reload at a time.
    renewing: tokio::sync::Mutex<()>,
    /// What stops behind folders that were closed or opened again.
    leaving: Mutex<JoinSet<()>>,
    /// Kept here because folders are put away while their files are still shown.
    pub watches: super::watches::Watches,
}

impl Places {
    pub fn new(open: Option<Arc<Opener>>) -> Self {
        Self {
            open,
            ..Self::default()
        }
    }
}

/// Where a folder is in its project.
pub struct Checkout {
    directory: PathBuf,
    canonical: PathBuf,
    path: String,
    /// When its project was last noted as in use.
    noted: Mutex<Option<Instant>>,
}

impl Checkout {
    pub fn new(directory: &Path, found: &Found) -> Self {
        let real = directory.canonicalize();
        let real = real.unwrap_or_else(|_| directory.to_owned());
        let path = real.strip_prefix(&found.directory).unwrap_or(Path::new(""));
        Self {
            directory: found.directory.clone(),
            canonical: found.canonical.clone(),
            path: path.to_string_lossy().into_owned(),
            noted: Mutex::default(),
        }
    }
}

pub fn prepare(
    projects: Vec<Project>,
    main: &Path,
    storage: &Path,
    common: &Common,
) -> Result<BTreeMap<String, Prepared>, &'static str> {
    if projects.is_empty() {
        return Ok(BTreeMap::new());
    }
    let storage = storage.canonicalize().map_err(|_| "project storage")?;
    if projects.len() > 15 || main.starts_with(&storage) || storage.starts_with(main) {
        return Err("invalid project group");
    }
    let mut group = BTreeMap::<String, Prepared>::new();
    for project in projects {
        let path = &project.directory;
        if !project.id.starts_with("prj_")
            || !(5..=80).contains(&project.id.len())
            || !project
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || group.contains_key(&project.id)
            || !path.is_dir()
            || path.canonicalize().ok().as_ref() != Some(path)
            || [main, &storage]
                .into_iter()
                .chain(group.values().map(|item| item.directory.as_path()))
                .any(|other| path.starts_with(other) || other.starts_with(path))
        {
            return Err("invalid or overlapping project");
        }
        let id = project.id.clone();
        group.insert(id, common.prepare(project)?);
    }
    Ok(group)
}

pub fn open(
    group: &BTreeMap<String, Prepared>,
    db: &Path,
    storage: &Path,
    primary: &Path,
    bindings: &[(&str, Vec<u8>)],
) -> Result<Store, &'static str> {
    let roots = group
        .iter()
        .map(|(key, item)| (key.clone(), item.directory.clone()))
        .collect();
    Store::interactive_projects(db, storage, primary, &roots, bindings)
        .map_err(|_| "native project database or account binding")
}

impl Host {
    /// Another folder, with all that belongs to the service.
    fn child(
        &self,
        key: &str,
        checkout: Option<Checkout>,
        item: Prepared,
        (data, outputs): (&Path, &Path),
        before: Option<&Host>,
    ) -> Shared {
        let outputs = match before {
            Some(before) => before.shells.directory().to_owned(),
            None => outputs.join(key),
        };
        let tools = item
            .tools
            .then(|| super::builtin::root(&item.directory, data, outputs.clone()));
        let feed = self.feed.scoped(item.directory);
        let forms = self.forms.scoped(feed.clone());
        let home = tools.as_ref().map(|root| root.home.clone());
        let clients = before.and_then(|before| before.mcp.as_ref());
        let clients = clients.map_or_else(Default::default, |servers| servers.clients.clone());
        let mcp = home.map(|home| {
            super::mcp::Servers::new(
                item.mcp,
                &item.setup.policies,
                forms.clone(),
                feed.clone(),
                home,
                clients,
                item.access.control(),
            )
        });
        let kept = tools.is_some() && item.setup.snapshots;
        // What runs in a folder goes on when the folder is read again.
        let terminals = before.map(|before| before.terminals.clone());
        let terminals =
            terminals.unwrap_or_else(|| Arc::new(terminal::Terminals::new(item.terminal)));
        let shells = before.map(|before| before.shells.clone());
        let same = before.filter(|before| before.project == key);
        let snapshots = same.map(|before| before.snapshots.clone());
        let snapshots = snapshots.filter(|snapshots| snapshots.enabled() == kept);
        Arc::new(Self {
            project: key.to_owned(),
            places: Default::default(),
            checkout,
            auth: self.auth.clone(),
            phones: self.phones.clone(),
            statistics: self.statistics.clone(),
            limits: self.limits.clone(),
            accounts: self.accounts.clone(),
            feed,
            forms,
            mcp,
            terminals,
            persistent: None,
            sources: item.sources,
            tools,
            access: item.access,
            setup: item.setup,
            shells: shells.unwrap_or_else(|| Arc::new(super::shell::Shells::new(outputs))),
            snapshots: snapshots.unwrap_or_else(|| {
                let data = data.to_owned();
                Arc::new(super::snapshots::Snapshots::new(kept, data, key))
            }),
            timers: self.timers.clone(),
            works: self.works.clone(),
            searches: self.searches.clone(),
            library: self.library.clone(),
            browsers: self.browsers.clone(),
            names: before.map_or_else(Default::default, |before| before.names.clone()),
            plugins: Default::default(),
            surroundings: self.surroundings.clone(),
            models: self.models.clone(),
            interactive: self.interactive.clone(),
            reach: self.reach.clone(),
            epoch: self.epoch.clone(),
            jobs: self.jobs.clone(),
        })
    }

    pub fn attach(&mut self, group: BTreeMap<String, Prepared>, data: &Path, outputs: &Path) {
        for (key, item) in group {
            let directory = item.directory.clone();
            let child = self.child(&key, None, item, (data, outputs), None);
            let cell = Arc::new(OnceCell::new_with(Some(child)));
            locked(&self.places.known).insert(directory, cell);
        }
    }

    /// Starts what works in the background for a folder.
    pub fn begin(self: &Arc<Self>, main: &Shared) {
        if let Some(servers) = &self.mcp {
            // Accounts are kept by the main one, which knows every folder.
            servers.start(main);
        }
        if !self.sources.is_empty() {
            let work = tokio::spawn(extensions::inventory(self.clone()));
            locked(&main.places.inventories).push(work);
        }
    }

    /// The other folders in use.
    pub fn others(&self) -> Vec<Shared> {
        let known = locked(&self.places.known);
        known
            .values()
            .filter_map(|cell| cell.get())
            .cloned()
            .collect()
    }

    /// Lets go of the other folders. They and this one hold each other.
    pub async fn dismiss(&self) -> Result<(), &'static str> {
        let inventories = std::mem::take(&mut *locked(&self.places.inventories));
        for work in inventories {
            work.await.map_err(|_| "plugin inventory")?;
        }
        locked(&self.places.known).clear();
        Ok(())
    }

    /// A folder already in use.
    pub fn opened(self: &Arc<Self>, directory: Option<&Path>) -> Option<Shared> {
        let directory = directory.map(clean);
        let first = &self.feed.directory;
        let directory = directory.as_ref().unwrap_or(first);
        let known = locked(&self.places.known);
        if let Some(cell) = known.get(directory) {
            return cell.get().cloned();
        }
        // With folders opened on demand this one only answers for the service.
        (directory == first && self.places.open.is_none()).then(|| self.clone())
    }

    pub async fn at(self: &Arc<Self>, directory: Option<&Path>) -> Result<Shared, Failure> {
        if let Some(host) = self.opened(directory) {
            return Ok(host);
        }
        let directory = directory.map_or_else(|| self.feed.directory.clone(), clean);
        let opener = self.places.open.clone();
        let opener = opener.filter(|_| directory.is_absolute());
        let opener = opener.ok_or_else(invalid)?;
        if !directory.is_dir() {
            let text = format!("Location not found: {}", directory.display());
            let mut missing = failure(StatusCode::NOT_FOUND, "LocationNotFoundError", &text);
            missing.1["location"] = json!({"directory":directory});
            return Err(missing);
        }
        let cell = locked(&self.places.known)
            .entry(directory.clone())
            .or_default()
            .clone();
        let host = cell
            .get_or_try_init(|| self.open(opener, directory, None))
            .await?;
        Ok(host.clone())
    }

    async fn open(
        self: &Arc<Self>,
        opener: Arc<Opener>,
        directory: PathBuf,
        before: Option<&Host>,
    ) -> Result<Shared, Failure> {
        if *self.feed.stop.borrow() {
            return Err(unavailable());
        }
        let found = super::identity::find(&directory, &opener.folders).await;
        let (key, checkout) = (found.id.clone(), Checkout::new(&directory, &found));
        let known = self.persist(move |db| db.resolve_project(&found).map_err(|_| unavailable()));
        let known = known.await?;
        let shared = opener.clone();
        let project = Project {
            id: key.clone(),
            directory,
            extensions: opener.extensions.clone(),
            terminal: opener.terminal,
            tools: opener.tools,
            mcp: opener.mcp.clone(),
            permissions: opener.permissions.clone(),
        };
        let item = tokio::task::spawn_blocking(move || shared.common.prepare(project)).await;
        let item = item.map_err(|_| unavailable())?.map_err(|stage| {
            let text = format!("This folder cannot be opened: {stage}");
            failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "ServiceUnavailableError",
                &text,
            )
        })?;
        let files = (opener.data.as_path(), opener.outputs.as_path());
        let child = self.child(&key, Some(checkout), item, files, before);
        child.announce(known);
        child.active().await;
        child.begin(self);
        Ok(child)
    }

    /// Reads a folder again. Conversations at work go on with it from their next step.
    async fn renew(self: &Arc<Self>, opener: Arc<Opener>, old: &Shared) -> Result<(), Failure> {
        let directory = old.feed.directory.clone();
        if !directory.is_dir() {
            self.leave(&directory);
            return Ok(());
        }
        let new = self.open(opener, directory.clone(), Some(old)).await?;
        {
            let mut known = locked(&self.places.known);
            let cell = known.get_mut(&directory);
            let cell = cell.filter(|cell| cell.get().is_some_and(|now| Arc::ptr_eq(now, old)));
            let Some(cell) = cell else {
                // It was closed meanwhile.
                drop(known);
                self.retire(&new);
                return Ok(());
            };
            *cell = Arc::new(OnceCell::new_with(Some(new.clone())));
        }
        self.retire(old);
        new.feed.send("config.updated", &json!({}));
        Ok(())
    }

    /// Reads every open folder again, or those within `top`.
    pub async fn renew_all(self: &Arc<Self>, top: Option<&Path>) -> Result<(), Failure> {
        let Some(opener) = self.places.open.clone() else {
            return Ok(());
        };
        let _turn = self.places.renewing.lock().await;
        let mut others = self.others();
        others.retain(|old| top.is_none_or(|top| old.feed.directory.starts_with(top)));
        let renewed = others.iter().map(|old| self.renew(opener.clone(), old));
        // One that fails must not keep the others from being read.
        let renewed = futures_util::future::join_all(renewed).await;
        renewed.into_iter().collect()
    }

    /// Stops what a folder had for itself.
    fn retire(&self, old: &Host) {
        old.feed.send("location.shutdown", &json!({}));
        if let Some(servers) = old.mcp.clone() {
            let mut leaving = locked(&self.places.leaving);
            while leaving.try_join_next().is_some() {}
            leaving.spawn(servers.retire());
        }
    }

    /// Closes a folder that is gone, and those within it.
    pub fn leave(&self, directory: &Path) {
        let gone = {
            let mut known = locked(&self.places.known);
            let within = known.extract_if(.., |folder, _| folder.starts_with(directory));
            within.collect::<Vec<_>>()
        };
        for old in gone.iter().filter_map(|(_, cell)| cell.get()) {
            self.retire(old);
            old.terminals.stop();
            if let Some(servers) = &old.mcp {
                servers.clients.close();
            }
            let shells = old.shells.clone();
            locked(&self.places.leaving).spawn(async move { shells.stop().await });
        }
    }

    /// Waits for what stops, a few seconds at most.
    pub async fn left(&self) {
        let leaving = std::mem::take(&mut *locked(&self.places.leaving));
        let _ = tokio::time::timeout(Duration::from_secs(5), leaving.join_all()).await;
    }

    /// What new conversations and accounts follow when no folder is named.
    pub fn first(self: &Arc<Self>) -> Shared {
        self.opened(None).unwrap_or_else(|| self.clone())
    }

    fn announce(&self, known: Known) {
        if let Some(row) = known.updated {
            let info = super::read::project(row);
            self.feed.send("project.updated", &info);
        }
        for (recorded, body) in known.resolved {
            self.feed.committed(&self.project, recorded, body);
        }
    }

    /// Notes that the project is in use, at most once a minute. Only the order of a list depends on it.
    pub async fn active(&self) {
        let Some(checkout) = &self.checkout else {
            return;
        };
        if self.project.starts_with("scratch-") {
            return;
        }
        {
            let mut noted = locked(&checkout.noted);
            if noted.is_some_and(|last| last.elapsed() < Duration::from_secs(60)) {
                return;
            }
            *noted = Some(Instant::now());
        }
        let key = self.project.clone();
        let row = self.persist(move |db| db.activate_project(&key).map_err(|_| unavailable()));
        if let Ok(Some(row)) = row.await {
            let info = super::read::project(row);
            self.feed.send("project.updated", &info);
        }
    }

    /// The folder and its project, as clients know them.
    pub fn location(&self) -> Value {
        let directory = &self.feed.directory;
        let (top, canonical) = match &self.checkout {
            Some(checkout) => (checkout.directory.as_path(), &checkout.canonical),
            // Known by its folder, which `/api/project` lists too.
            None => (repository(directory).unwrap_or(directory), directory),
        };
        json!({"directory":directory,
            "project":{"id":self.project,"directory":top,"canonical":canonical}})
    }

    /// The folder from the top of its checkout.
    pub fn path(&self) -> Option<String> {
        self.checkout.as_ref().map(|checkout| checkout.path.clone())
    }

    pub fn by_id(self: &Arc<Self>, id: &str) -> Result<Shared, Failure> {
        if self.project == id || self.places.open.is_some() {
            return Ok(self.clone());
        }
        let known = self.others().into_iter().find(|host| host.project == id);
        known.ok_or_else(|| {
            failure(
                StatusCode::NOT_FOUND,
                "ProjectNotFoundError",
                "Unknown project",
            )
        })
    }

    /// The folder a conversation works in.
    pub async fn owner(self: &Arc<Self>, sid: &str) -> Result<Shared, Failure> {
        if self.places.open.is_none() && locked(&self.places.known).is_empty() {
            return Ok(self.clone());
        }
        let sid = sid.to_owned();
        let (_, directory) = self
            .read(move |db| {
                db.session_home(&sid)
                    .map_err(|_| unavailable())?
                    .ok_or_else(|| super::read::missing(&sid))
            })
            .await?;
        self.at(Some(&directory)).await
    }
}

/// Reads every open folder again, with its configuration.
pub async fn reload(State(host): State<Shared>) -> Result<StatusCode, Failure> {
    if host.places.open.is_none() {
        return Err(invalid());
    }
    // Folders must not be left half read because a client left.
    let work = async move { host.renew_all(None).await };
    tokio::spawn(work).await.map_err(|_| unavailable())??;
    Ok(StatusCode::NO_CONTENT)
}

/// Opens a folder again when a file it is configured from changes, whoever changed it.
pub async fn follow(host: Shared) {
    const EVERY: Duration = Duration::from_secs(2);
    let Some(opener) = host.places.open.clone() else {
        return;
    };
    let Some(launch) = opener.common.launch.clone() else {
        return;
    };
    // What was seen the time before: a file still being written is left until it stays the same.
    let mut seen = BTreeMap::<PathBuf, config::Stamp>::new();
    loop {
        tokio::time::sleep(EVERY).await;
        let folders = host.others();
        let launch = launch.clone();
        let control = opener.common.control.as_ref();
        let control = control.map(|control| control.folder().to_owned());
        let work = move || {
            let look = |own: Shared| {
                let now = config::stamp(&own.feed.directory, &launch, control.as_deref());
                (now != own.setup.stamp).then_some((own, now))
            };
            folders.into_iter().filter_map(look).collect::<Vec<_>>()
        };
        let Ok(changed) = tokio::task::spawn_blocking(work).await else {
            continue;
        };
        let before = std::mem::take(&mut seen);
        for (own, now) in changed {
            let directory = own.feed.directory.clone();
            let still = before.get(&directory) == Some(&now);
            // One that cannot be read keeps the folder as it is until it changes again.
            if still && config::broken(&own.setup.stamp, &now).is_none() {
                let _turn = host.places.renewing.lock().await;
                if host.renew(opener.clone(), &own).await.is_err() {
                    eprintln!("ArcCode could not read a changed configuration");
                }
            }
            seen.insert(directory, now);
        }
    }
}

/// Puts away projects whose folders are gone, now and every hour.
pub async fn sweep(host: Shared) {
    const EVERY: Duration = Duration::from_secs(60 * 60);
    loop {
        let changed = host.persist(|db| {
            let now = SystemTime::now().duration_since(UNIX_EPOCH);
            let cutoff = now.unwrap_or_default().saturating_sub(EVERY);
            db.sweep_projects(cutoff.as_millis() as i64)
                .map_err(|_| unavailable())
        });
        match changed.await {
            Ok(rows) => {
                for row in rows {
                    let info = super::read::project(row);
                    host.feed.send("project.updated", &info);
                }
            }
            Err(_) => eprintln!("ArcCode could not look for projects that are gone"),
        }
        tokio::time::sleep(EVERY).await;
    }
}
