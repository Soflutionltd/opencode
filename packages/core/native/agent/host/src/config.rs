//! The configuration files of the user, the project and the administrator, read when the service
//! starts. Behaves as `packages/core/src/config.ts` does for the parts this service uses.
use super::{
    access::{Control, expand},
    agents::Agents,
    commands::{Commands, Source as CommandSource},
    compaction,
    edits::Rule,
    library::plugins,
    mcp,
    policies::{Policies, Statement},
    skills::Skills,
    websearch::Choice,
};
use arccode_settings::store;
use document::{Document, Made};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    env, fs,
    num::NonZeroU32,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::SystemTime,
};

mod document;
mod instructions;
pub mod markdown;
mod scan;
pub mod shown;
pub use document::{Entry, Flags, Mode, Request, Selection};
pub use instructions::{Instructions, Source};
pub use scan::files;

const NAMES: [&str; 2] = ["opencode.json", "opencode.jsonc"];
const LIMIT: u64 = 4 * 1024 * 1024;
/// The administrator's folder.
const SYSTEM: &str = if cfg!(target_os = "macos") {
    "/Library/Application Support/opencode"
} else {
    "/etc/opencode"
};

/// Where to look, besides the project and the folders above it.
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    /// The user's folder, instead of `~/.config/opencode`.
    directory: Option<PathBuf>,
    /// One more file, over those of the user's folder.
    file: Option<PathBuf>,
    /// The administrator's folder, instead of the system's.
    system: Option<PathBuf>,
}

/// How one kind of file is made when a call does not say.
#[derive(Default)]
pub struct Making {
    pub off: bool,
    /// Its provider and name.
    pub model: Option<(String, String)>,
    /// In seconds, with that model only.
    pub duration: Option<u32>,
}

impl From<Option<Made>> for Making {
    fn from(given: Option<Made>) -> Self {
        match given {
            None => Self::default(),
            Some(Made::Offered(on)) => Self {
                off: !on,
                ..Self::default()
            },
            Some(Made::With { model, duration }) => Self {
                off: false,
                model: model.map(|own| (own.provider, own.model)),
                duration: duration.map(NonZeroU32::get),
            },
        }
    }
}

/// Where a provider answers, when the user says.
#[derive(Default, Clone)]
pub struct Address {
    pub base: Option<String>,
    pub key: Option<String>,
}

/// What one project works with.
#[derive(Default)]
pub struct Setup {
    pub policies: Policies,
    pub agents: Agents,
    pub instructions: Arc<Instructions>,
    pub skills: Skills,
    pub commands: Commands,
    /// The provider and the model of new conversations.
    pub model: Option<(String, String)>,
    pub compaction: compaction::Settings,
    /// Whether the files are kept as they are at each step.
    pub snapshots: bool,
    pub flags: Flags,
    /// How images and videos are made.
    pub images: Making,
    pub videos: Making,
    /// Whether work may start by itself, and the time zone of its times.
    pub automations: bool,
    /// Who searches the web, over what the user chose.
    pub search: Option<Choice>,
    pub timezone: Option<String>,
    /// Of new terminals.
    pub shell: Option<String>,
    pub addresses: BTreeMap<String, Address>,
    /// Providers and models of the user, each file over the ones before.
    pub providers: Vec<(String, super::own::Provider)>,
    /// As they were just before they were read.
    pub stamp: Stamp,
}

/// The files a folder was configured from, with their dates and sizes.
pub type Stamp = BTreeMap<PathBuf, (Option<SystemTime>, u64)>;

/// What the launch object says for one project. It comes after the files.
pub struct Given<'a> {
    pub launch: Option<&'a Launch>,
    pub control: Option<&'a Control>,
    pub policies: &'a [Statement],
    pub permissions: Vec<Rule>,
    pub mcp: mcp::Settings,
}

pub struct Loaded {
    pub setup: Setup,
    pub permissions: Vec<Rule>,
    pub mcp: mcp::Settings,
}

fn absolute(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn directory(home: &Path) -> PathBuf {
    absolute("OPENCODE_CONFIG_DIR").unwrap_or_else(|| {
        let base = absolute("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        base.join("opencode")
    })
}

/// The project may come from anyone, but it is read as the main server reads it: its owner opened
/// it on purpose, and what it adds still asks.
pub fn load(project: &Path, given: Given) -> Result<Loaded, &'static str> {
    let home = env::home_dir().filter(|home| home.is_absolute());
    let own = given.launch.and_then(|launch| launch.directory.clone());
    let own = own.or_else(|| home.as_deref().map(directory));
    let folder = given.control.map(Control::folder);
    let stamp = given.launch.map(|launch| stamp(project, launch, folder));
    let files = match given.launch {
        Some(launch) => read(
            project,
            launch,
            own.as_deref(),
            home.as_deref(),
            given.control.is_some(),
        ),
        None => Files::default(),
    };

    // The closer to the project, the later, except that nothing undoes the administrator's choices.
    // For policies it is the reverse: the user's own win over those of a project.
    let mut policies = Vec::new();
    for document in files.common.iter().rev().chain(&files.managed) {
        policies.extend(document.policies.iter().cloned());
    }
    policies.extend(given.policies.iter().cloned());
    let documents = files.common.into_iter().chain(files.managed);
    let mut skills = files.skills;
    let mut plugins = files.plugins;

    let mut permissions = Vec::new();
    let mut settings = mcp::Settings::default();
    let mut compaction = compaction::Settings::default();
    let (mut entries, mut commands) = (Vec::new(), Vec::new());
    let (mut sources, mut depth, mut default, mut model) = (Vec::new(), None, None, None);
    let mut snapshots = true;
    let (mut automations, mut timezone) = (true, None);
    let (mut shell, mut search) = (None, None);
    let (mut images, mut videos) = (None, None);
    let (mut flags, mut every) = (Flags::default(), false);
    let mut addresses = BTreeMap::<String, Address>::new();
    let mut providers = Vec::new();
    for document in documents {
        providers.extend(document.providers);
        for (id, own) in document.addresses {
            let known = addresses.entry(id).or_default();
            known.base = own.base.or(known.base.take());
            known.key = own.key.or(known.key.take());
        }
        permissions.extend(document.permissions);
        settings = document.mcp.over(settings);
        compaction = document.compaction.over(compaction);
        entries.extend(document.agents);
        commands.extend(document.commands);
        for source in document.instructions {
            if !sources.contains(&source) {
                sources.push(source);
            }
        }
        for source in document.skills {
            if source.starts_with("https://") || source.starts_with("http://") {
                eprintln!("ArcCode configuration: skills at an address are not read yet: {source}");
                continue;
            }
            let rest = source.strip_prefix("~/").zip(home.as_deref());
            skills.push(match rest {
                Some((rest, home)) => home.join(rest),
                None => project.join(source),
            });
        }
        depth = document.depth.unwrap_or(depth);
        automations = document.automations.unwrap_or(automations);
        timezone = document.timezone.or(timezone);
        shell = document.shell.or(shell);
        search = document.search.or(search);
        images = document.images.or(images);
        videos = document.videos.or(videos);
        flags = document.flags.unwrap_or(flags);
        every = document.every_flag.unwrap_or(every);
        default = document.agent.or(default);
        model = document.model.or(model);
        snapshots = document.snapshots.unwrap_or(snapshots);
    }
    if every {
        flags.sidebar_multi_select.get_or_insert(true);
        flags.no_project.get_or_insert(true);
    }
    permissions.extend(given.permissions);
    let home = home.as_deref();
    for rule in &mut permissions {
        expand(rule, home);
    }
    for (_, entry) in &mut entries {
        for rule in entry.permissions.iter_mut().flatten() {
            expand(rule, home);
        }
    }
    let control = given.control.map(|control| {
        let folder = control.folder();
        [folder.to_owned(), store::folder(folder, project)]
    });
    let mut mcp = given.mcp.over(settings);
    if let Some(routes) = given.control.and_then(|profile| profile.direct.as_deref()) {
        mcp.route(project, routes)?;
    } else if let Some(control) = given.control {
        mcp.link(project, control.folder());
    }
    Ok(Loaded {
        setup: Setup {
            policies: Policies::new(policies)?,
            agents: Agents::new(entries, default, depth),
            instructions: Arc::new(Instructions::new(own, sources, control)),
            compaction,
            snapshots,
            flags,
            images: images.into(),
            videos: videos.into(),
            automations,
            search,
            timezone,
            shell,
            addresses,
            providers,
            skills: {
                plugins.extend(skills.into_iter().map(|folder| (None, folder)));
                Skills::new(plugins)
            },
            commands: Commands::new(commands),
            model: model.map(|own| (own.provider, own.model)),
            stamp: stamp.unwrap_or_default(),
        },
        permissions,
        mcp,
    })
}

/// Every file `read` looks at for the settings and the agents, as it is now. Instructions, skills and
/// commands are read when they are used.
pub fn stamp(project: &Path, launch: &Launch, control: Option<&Path>) -> Stamp {
    let home = env::home_dir().filter(|home| home.is_absolute());
    let own = launch.directory.clone();
    let own = own.or_else(|| home.as_deref().map(directory));
    let system = launch.system.as_deref().unwrap_or(Path::new(SYSTEM));
    let inner = project.ancestors().map(|folder| folder.join(".opencode"));
    let folders = inner.chain(own).chain([system.to_owned()]);
    let mut files = launch.file.iter().cloned().collect::<Vec<_>>();
    files.extend(control.map(|folder| folder.join(mcp::links::FILE)));
    for folder in folders {
        files.extend(NAMES.map(|name| folder.join(name)));
        files.extend(markdown::files(&folder).map(|(_, path, _)| path));
        files.extend(plugins::files(&folder));
    }
    let above = project.ancestors();
    files.extend(above.flat_map(|folder| NAMES.map(|name| folder.join(name))));
    let known = files.into_iter().filter_map(|path| {
        let info = fs::metadata(&path).ok().filter(fs::Metadata::is_file)?;
        Some((path, (info.modified().ok(), info.len())))
    });
    known.collect()
}

/// A file that changed since `before` and cannot be read, as one that is half written.
pub fn broken(before: &Stamp, now: &Stamp) -> Option<PathBuf> {
    let mut changed = now
        .iter()
        .filter(|(path, at)| before.get(*path) != Some(at));
    let found = changed.find(|(path, _)| {
        if path.ends_with(mcp::links::FILE) {
            return !mcp::links::readable(path);
        }
        let json = path.extension().is_none_or(|own| own != "md");
        json && Reader { home: None }.file(path).is_none()
    });
    found.map(|(path, _)| path.clone())
}

/// Both from the least to the most important.
#[derive(Default)]
struct Files {
    common: Vec<Document>,
    managed: Vec<Document>,
    /// Folders of skills, those of other agents first.
    skills: Vec<PathBuf>,
    /// Those of plugins, with the name of each.
    plugins: Vec<(Option<String>, PathBuf)>,
}

struct Reader<'a> {
    home: Option<&'a Path>,
}

impl Reader<'_> {
    fn file(&self, path: &Path) -> Option<Document> {
        let info = fs::metadata(path).ok()?;
        if !info.is_file() || info.len() > LIMIT {
            return None;
        }
        self.text(path, &fs::read_to_string(path).ok()?)
    }

    fn text(&self, path: &Path, text: &str) -> Option<Document> {
        let folder = path.parent()?;
        let mut skipped = Vec::new();
        let document = Document::read(text, folder, self.home, &mut skipped);
        for name in skipped {
            eprintln!(
                "ArcCode configuration: ignored {name} in {}",
                path.display()
            );
        }
        document
    }

    /// The files of a configuration folder, then the agents and commands it describes.
    fn folder(&self, folder: &Path) -> Vec<Document> {
        let files = NAMES
            .iter()
            .filter_map(|name| self.file(&folder.join(name)));
        let commands = Document {
            commands: vec![CommandSource::Folder(folder.to_owned())],
            ..Document::default()
        };
        let agents = markdown::agents(folder);
        // What a plugin brings gives way to what the folder says.
        let plugins = plugins::installed(folder).into_iter();
        let plugins = plugins.map(|(name, path)| {
            let written = self.file(&path.join(plugins::RECORD));
            Document {
                mcp: written.map(|own| own.mcp).unwrap_or_default(),
                agents: plugins::agents(&name, &path),
                commands: vec![plugins::commands(&name, &path)],
                ..Document::default()
            }
        });
        plugins
            .chain(files)
            .chain(agents)
            .chain([commands])
            .collect()
    }
}

fn read(
    project: &Path,
    launch: &Launch,
    own: Option<&Path>,
    home: Option<&Path>,
    controlled: bool,
) -> Files {
    let reader = Reader { home };
    let system = launch.system.as_deref().unwrap_or(Path::new(SYSTEM));
    let mut managed = reader.folder(system);
    if launch.system.is_none() {
        managed.extend(preferences(&reader));
    }

    // The folders above must not be read twice when they are also configuration folders.
    let real = |path: &Path| path.canonicalize().ok();
    let mut known = [Some(system), own]
        .into_iter()
        .flatten()
        .filter_map(real)
        .collect::<Vec<_>>();
    let above = if real(project).is_some_and(|project| known.contains(&project)) {
        1
    } else {
        usize::MAX
    };
    let files = known
        .iter()
        .flat_map(|folder| NAMES.map(|name| folder.join(name)))
        .filter_map(|path| real(&path))
        .collect::<Vec<_>>();
    known.extend(files);
    let mut folders = project.ancestors().take(above).collect::<Vec<_>>();
    folders.reverse();
    let fresh = |path: &PathBuf| real(path).is_some_and(|path| !known.contains(&path));

    let mut common = own.map_or(vec![], |own| reader.folder(own));
    common.extend(launch.file.as_deref().and_then(|file| reader.file(file)));
    let project_start = common.len();
    let direct = folders
        .iter()
        .flat_map(|folder| NAMES.map(|name| folder.join(name)));
    common.extend(direct.filter(fresh).filter_map(|path| reader.file(&path)));
    let inner = folders.iter().map(|folder| folder.join(".opencode"));
    common.extend(inner.filter(fresh).flat_map(|path| reader.folder(&path)));
    // Connecting can start a process before the first tool approval. A checkout must
    // not install a server or redirect a managed sign-in, even in full access mode.
    if controlled {
        for document in &mut common[project_start..] {
            if !document.mcp.is_empty() {
                eprintln!(
                    "ArcCode: project MCP definitions require a trusted profile configuration"
                );
            }
            document.mcp.servers.clear();
        }
    }

    let others = [".claude", ".agents"].into_iter().flat_map(|name| {
        let above = folders.iter().map(move |folder| folder.join(name));
        let own = home.map(|home| home.join(name));
        own.into_iter().chain(above.filter(fresh))
    });
    let mut skills = Vec::new();
    for folder in others.filter_map(|folder| real(&folder.join("skills"))) {
        if !skills.contains(&folder) {
            skills.push(folder);
        }
    }
    let inner = folders.iter().map(|folder| folder.join(".opencode"));
    let own = own
        .map(Path::to_owned)
        .into_iter()
        .chain(inner.filter(fresh));
    let mut plugins = Vec::new();
    for folder in own.chain([system.to_owned()]) {
        let known = plugins::installed(&folder).into_iter();
        plugins.extend(known.map(|(name, path)| (Some(name), path.join("skills"))));
        skills.extend(["skill", "skills"].map(|name| folder.join(name)));
    }
    Files {
        common,
        managed,
        skills,
        plugins,
    }
}

#[test]
fn managed_mcp_configuration_excludes_checkout_servers() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    let inner = project.join(".opencode");
    fs::create_dir_all(&inner).unwrap();
    let profile = root.path().join("profile.json");
    let text = r#"{"mcp":{"demo":{"type":"local","command":["example"]}}}"#;
    for path in [
        &profile,
        &project.join("opencode.json"),
        &inner.join("opencode.json"),
    ] {
        fs::write(path, text).unwrap();
    }
    let launch = Launch {
        directory: None,
        file: Some(profile),
        system: Some(root.path().join("system")),
    };
    let count = |controlled| {
        read(&project, &launch, None, None, controlled)
            .common
            .into_iter()
            .filter(|document| document.mcp.servers.contains_key("demo"))
            .count()
    };
    assert_eq!(count(true), 1);
    assert_eq!(count(false), 3);
}

/// What a company sets on its Macs.
fn preferences(reader: &Reader) -> Option<Document> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let root = Path::new("/Library/Managed Preferences");
    let user = env::var("USER").ok();
    let user =
        user.filter(|name| !name.is_empty() && !name.contains('/') && name != "." && name != "..");
    let own = user.map(|user| root.join(user));
    let path = own
        .into_iter()
        .chain([root.to_owned()])
        .map(|folder| folder.join("ai.opencode.managed.plist"))
        .find(|path| path.is_file())?;
    let converted = Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-"])
        .arg(&path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|done| done.status.success());
    let Some(converted) = converted else {
        eprintln!("ArcCode configuration: cannot read {}", path.display());
        return None;
    };
    reader.text(&path, &String::from_utf8(converted.stdout).ok()?)
}
