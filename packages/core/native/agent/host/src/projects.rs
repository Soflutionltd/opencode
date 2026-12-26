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
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::OnceCell, task::JoinHandle};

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
    pub outputs: PathBuf,
}

/// The folders in use besides the first one, which holds them for all.
#[derive(Default)]
pub struct Places {
    known: Mutex<BTreeMap<PathBuf, Arc<OnceCell<Shared>>>>,
    /// Without it, the folders are those of the launch object.
    pub open: Option<Arc<Opener>>,
    inventories: Mutex<Vec<JoinHandle<()>>>,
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
        data: &Path,
        outputs: &Path,
    ) -> Shared {
        let mut terminals = terminal::Terminals::default();
        terminals.enabled = item.terminal;
        let outputs = outputs.join(key);
        let tools = item
            .tools
            .then(|| super::builtin::root(&item.directory, data, outputs.clone()));
        let feed = self.feed.scoped(item.directory);
        let forms = self.forms.scoped(feed.clone());
        let home = tools.as_ref().map(|root| root.home.clone());
        let mcp = home.map(|home| {
            super::mcp::Servers::new(
                item.mcp,
                &item.setup.policies,
                forms.clone(),
                feed.clone(),
                home,
            )
        });
        let kept = tools.is_some() && item.setup.snapshots;
        Arc::new(Self {
            project: key.to_owned(),
            places: Default::default(),
            checkout,
            auth: self.auth.clone(),
            accounts: self.accounts.clone(),
            feed,
            forms,
            mcp,
            terminals,
            sources: item.sources,
            tools,
            access: item.access,
            setup: item.setup,
            shells: super::shell::Shells::new(outputs),
            snapshots: super::snapshots::Snapshots::new(kept, data.to_owned(), key),
            names: Default::default(),
            plugins: Default::default(),
            models: self.models.clone(),
            interactive: self.interactive.clone(),
            address: self.address.clone(),
            epoch: self.epoch.clone(),
            jobs: self.jobs.clone(),
        })
    }

    pub fn attach(&mut self, group: BTreeMap<String, Prepared>, data: &Path, outputs: &Path) {
        for (key, item) in group {
            let directory = item.directory.clone();
            let child = self.child(&key, None, item, data, outputs);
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
        let Some(directory) = directory.filter(|wanted| *wanted != self.feed.directory) else {
            return Some(self.clone());
        };
        locked(&self.places.known).get(&directory)?.get().cloned()
    }

    pub async fn at(self: &Arc<Self>, directory: Option<&Path>) -> Result<Shared, Failure> {
        if let Some(host) = self.opened(directory) {
            return Ok(host);
        }
        let directory = directory.map(clean).unwrap_or_default();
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
            .get_or_try_init(|| self.open(opener, directory))
            .await?;
        Ok(host.clone())
    }

    async fn open(
        self: &Arc<Self>,
        opener: Arc<Opener>,
        directory: PathBuf,
    ) -> Result<Shared, Failure> {
        if *self.feed.stop.borrow() {
            return Err(unavailable());
        }
        let found = super::identity::find(&directory, &opener.data).await;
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
        let child = self.child(&key, Some(checkout), item, &opener.data, &opener.outputs);
        child.announce(known);
        child.active().await;
        child.begin(self);
        Ok(child)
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
