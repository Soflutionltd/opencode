//! One trusted desktop profile shares a catalog, never a tool registry or terminal map.
use super::{
    Failure, Host, Shared, Store,
    access::{Control, Settings},
    config, extensions, failure, invalid,
    policies::Statement,
    terminal, unavailable,
};
use axum::http::StatusCode;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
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
pub struct Common<'a> {
    pub launch: Option<&'a config::Launch>,
    pub control: Option<&'a Control>,
    pub policies: &'a [Statement],
    pub inspect: bool,
}

impl Common<'_> {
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
            launch: self.launch.filter(|_| !self.inspect),
            control: self.control,
            policies: self.policies,
            permissions: permissions.unwrap_or_default(),
            mcp,
        };
        config::load(directory, given)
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
        if !project.tools && !project.mcp.is_empty() {
            return Err("MCP servers require the built-in tools");
        }
        let loaded = common.load(&project.directory, project.permissions, project.mcp)?;
        let policies = loaded.setup.policies.clone();
        let sources = if common.inspect {
            vec![]
        } else {
            extensions::sources(&project.extensions, &policies)?
        };
        group.insert(
            project.id,
            Prepared {
                directory: project.directory,
                terminal: project.terminal && !common.inspect,
                sources,
                tools: project.tools,
                access: Settings::new(loaded.permissions, common.control.cloned(), policies)?,
                mcp: if common.inspect {
                    Default::default()
                } else {
                    loaded.mcp
                },
                setup: loaded.setup,
            },
        );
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
    pub fn attach(&mut self, group: BTreeMap<String, Prepared>, data: &Path, outputs: &Path) {
        for (key, item) in group {
            let mut terminals = terminal::Terminals::default();
            terminals.enabled = item.terminal;
            let outputs = outputs.join(&key);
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
            let child = Self {
                project: key.clone(),
                projects: Default::default(),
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
                snapshots: super::snapshots::Snapshots::new(kept, data.to_owned(), &key),
                names: Default::default(),
                plugins: Default::default(),
                models: self.models.clone(),
                interactive: self.interactive.clone(),
                address: self.address.clone(),
                epoch: self.epoch.clone(),
                jobs: self.jobs.clone(),
            };
            self.projects.insert(key, Arc::new(child));
        }
    }
    pub fn at(self: &Arc<Self>, directory: Option<&Path>) -> Result<Shared, Failure> {
        let Some(directory) = directory else {
            return Ok(self.clone());
        };
        if self.feed.directory == directory {
            return Ok(self.clone());
        }
        self.projects
            .values()
            .find(|host| host.feed.directory == directory)
            .cloned()
            .ok_or_else(invalid)
    }
    pub fn by_id(self: &Arc<Self>, id: &str) -> Result<Shared, Failure> {
        if self.project == id {
            return Ok(self.clone());
        }
        self.projects.get(id).cloned().ok_or_else(|| {
            failure(
                StatusCode::NOT_FOUND,
                "ProjectNotFoundError",
                "Unknown project",
            )
        })
    }
    pub async fn owner(self: &Arc<Self>, sid: &str) -> Result<Shared, Failure> {
        if self.projects.is_empty() {
            return Ok(self.clone());
        }
        let sid = sid.to_owned();
        let key = self
            .read(move |db| {
                db.session_project(&sid)
                    .map_err(|_| unavailable())?
                    .ok_or_else(|| super::read::missing(&sid))
            })
            .await?;
        self.by_id(&key)
    }
}
