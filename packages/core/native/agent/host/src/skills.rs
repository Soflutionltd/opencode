//! Instructions the model or the user loads when a task calls for them. Behaves as
//! `packages/core/src/skill.ts` and the plugins that fill it do.
use super::{
    Failure, Reply, Shared,
    access::{self, Access, Wanted},
    attach::Mention,
    builtin::{Halt, approve},
    config::markdown,
    edits::Effect,
    guidance::Listing,
    interactive::{self, Call, skipped},
    mcp::skills::Served,
    policies::Action,
    read,
    terminal::Scope,
    unavailable,
};
use arccode_server::instructions::Seen;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env, fs,
    path::{Path as Folder, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::SystemTime,
};
use yaml_serde::{Mapping, Value as Yaml};

pub const NAME: &str = "skill";
pub const KEY: &str = "core/skill-guidance";
const SCHEME: &str = "skill://";
const MANIFEST: &str = "SKILL.md";
const IGNORED: [&str; 5] = ["node_modules", ".git", ".venv", "venv", "__pycache__"];
const DEPTH: usize = 6;
/// Past this many letters, descriptions are left out of what every step carries.
const DESCRIBED: usize = 12_000;
const FOUND: usize = 8;
/// The files named with a skill.
const SAMPLE: usize = 10;
/// A folder with more is not one of skills.
const ENTRIES: usize = 20_000;
const LIMIT: u64 = 4 * 1024 * 1024;

const ABOUT: &str = "Use this skill for any question about OpenCode itself, including how OpenCode works, using or configuring it, migrating from V1 to V2, troubleshooting it, developing plugins or integrations, using the OpenCode SDK, clients, server, or API, and contributing to the OpenCode codebase. Also use it for OpenCode agents, commands, skills, tools, permissions, MCP servers, providers, models, themes, keybinds, formatters, the CLI, TUI, desktop app, and web app.";
const BROWSER: &str = "Use the in-app browser: open and read pages, click and fill forms, take screenshots, check console and network logs, and profile performance and memory. Load it before your first browser tool call.";
const REPORT: &str = "Use when the user wants to report an opencode issue or bug. Collect standard diagnostics, add user-specific reproduction context, and publish the issue with GitHub CLI.";

#[derive(Debug, PartialEq)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub about: Option<String>,
    /// Whether the model is told about it. It is unless this says no.
    auto: Option<bool>,
    /// Its `SKILL.md`, at a `skill://` address when it is not a file.
    path: String,
    /// Empty until it is read for one of a server.
    pub body: String,
    /// Set when an MCP server serves it.
    origin: Option<Arc<Served>>,
}

/// Where a skill comes from.
pub enum Place {
    Files,
    Built,
    Server,
}

/// What a skill file says of itself, without its instructions.
pub fn look(path: &Folder) -> Option<Value> {
    let info = fs::metadata(path).ok().filter(|own| own.len() <= LIMIT)?;
    let text = info.is_file().then(|| fs::read_to_string(path).ok())??;
    let mut info = parse(path, &text)?.describe();
    info.as_object_mut()?.remove("content");
    Some(info)
}

impl Skill {
    fn served(id: String, served: Arc<Served>) -> Self {
        Self {
            name: id.clone(),
            about: Some(served.entry.frontmatter.description.clone()),
            auto: None,
            path: format!("{SCHEME}{id}/{MANIFEST}"),
            body: served.body().unwrap_or_default(),
            origin: Some(served),
            id,
        }
    }

    /// What approving it covers, and what is saved. A changed skill of a server is asked about again.
    fn approval(&self) -> (Vec<String>, String) {
        match &self.origin {
            None => (vec![self.id.clone()], self.id.clone()),
            Some(served) => {
                let exact = format!("{}@{}", self.id, served.version);
                (vec![self.id.clone(), exact.clone()], exact)
            }
        }
    }

    /// Its files at `skill://` addresses, besides its `SKILL.md`.
    fn others(&self) -> impl Iterator<Item = &str> {
        self.origin.iter().flat_map(|served| served.files())
    }

    fn folder(&self) -> Option<&Folder> {
        let file = Some(&self.path).filter(|path| !path.starts_with(SCHEME))?;
        Folder::new(file).parent()
    }

    pub fn place(&self) -> Place {
        match &self.origin {
            Some(_) => Place::Server,
            None if self.path.starts_with(SCHEME) => Place::Built,
            None => Place::Files,
        }
    }

    pub fn describe(&self) -> Value {
        let mut info = json!({"id":self.id,"name":self.name,"path":self.path,"content":self.body});
        if let Some(about) = &self.about {
            info["description"] = json!(about);
        }
        if let Some(auto) = self.auto {
            info["autoinvoke"] = json!(auto);
        }
        info
    }

    /// Where its files are, and what the model is given.
    fn prepare(&self) -> (String, String) {
        let folder = self.folder();
        let place = match folder {
            Some(folder) => folder.to_string_lossy().into_owned(),
            None => format!("{SCHEME}{}", self.id),
        };
        let whole = Folder::new(&self.path).ends_with(MANIFEST);
        let files = match folder.filter(|_| whole) {
            Some(folder) => beside(folder),
            None => {
                let files = self.others().take(SAMPLE);
                files.map(|file| format!("{place}/{file}")).collect()
            }
        };
        let files = files.iter().map(|file| format!("<file>{file}</file>\n"));
        let text = format!(
            "<skill_content name=\"{0}\">\n# Skill: {0}\n\n{1}\n\nBase directory for this skill: {place}\nRelative paths in this skill (e.g., scripts/, reference/) are relative to this base directory.\nNote: file list is sampled.\n\n<skill_files>\n{2}</skill_files>\n</skill_content>",
            self.name,
            self.body.trim(),
            files.collect::<String>()
        );
        (place, text)
    }
}

/// The first files of a skill besides its `SKILL.md`.
fn beside(folder: &Folder) -> Vec<String> {
    let (mut found, mut folders, mut left) = (Vec::new(), vec![folder.to_owned()], ENTRIES);
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            if left == 0 {
                break;
            }
            left -= 1;
            let name = entry.file_name();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && !IGNORED.iter().any(|ignored| name == *ignored) {
                folders.push(entry.path());
            } else if kind.is_file() && name != MANIFEST {
                found.push(entry.path().to_string_lossy().into_owned());
            }
        }
    }
    found.sort();
    found.truncate(SAMPLE);
    found
}

/// The skill files under a folder: `SKILL.md` at any depth, which ends the search below it, and any
/// Markdown file at the top.
fn scan(root: &Folder) -> Vec<PathBuf> {
    let (mut found, mut level, mut left) = (Vec::new(), vec![root.to_owned()], ENTRIES);
    for depth in 0..=DEPTH {
        let mut below = Vec::new();
        for folder in level {
            let (mut files, mut inner) = (Vec::new(), Vec::new());
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if left == 0 || name.starts_with('.') || IGNORED.contains(&&*name) {
                    continue;
                }
                left -= 1;
                let path = entry.path();
                // Links are followed.
                match fs::metadata(&path) {
                    Ok(info) if info.is_dir() => inner.push(path),
                    Ok(info) if info.is_file() && name.ends_with(".md") => files.push(path),
                    _ => {}
                }
            }
            if let Some(own) = files.iter().find(|path| path.ends_with(MANIFEST)) {
                found.push(own.clone());
                continue;
            }
            if depth == 0 {
                found.append(&mut files);
            }
            below.append(&mut inner);
        }
        level = below;
    }
    found.sort();
    found
}

fn flag(value: Option<&Yaml>) -> Option<bool> {
    match value? {
        Yaml::Bool(value) => Some(*value),
        Yaml::Number(value) => match value.as_f64()? {
            1.0 => Some(true),
            0.0 => Some(false),
            _ => None,
        },
        Yaml::String(text) => match text.trim().to_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Some(true),
            "false" | "no" | "off" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// `None` when the field is there and is not text.
fn words(fields: &Mapping, name: &str) -> Option<Option<String>> {
    match fields.get(name) {
        None => Some(None),
        Some(value) => Some(Some(value.as_str()?.to_owned())),
    }
}

/// The settings of a skill file and its instructions.
pub fn parts(text: &str) -> Option<(Mapping, &str)> {
    let (fields, body) = markdown::parse(text)?;
    Some((fields, body.trim_start_matches(['\r', '\n'])))
}

fn parse(path: &Folder, text: &str) -> Option<Skill> {
    let (fields, body) = parts(text)?;
    let named = if path.ends_with(MANIFEST) {
        path.parent()?.file_name()?
    } else {
        path.file_stem()?
    };
    let id = named.to_string_lossy().into_owned();
    let own = fields.get("metadata").and_then(Yaml::as_mapping);
    let own = own.and_then(|own| flag(own.get("opencode/autoinvoke")));
    let disabled = flag(fields.get("disable-model-invocation")) == Some(true);
    Some(Skill {
        name: words(&fields, "name")?.unwrap_or_else(|| id.clone()),
        about: words(&fields, "description")?,
        auto: own.or(disabled.then_some(false)),
        path: path.to_string_lossy().into_owned(),
        body: body.to_owned(),
        origin: None,
        id,
    })
}

/// When a file was last changed and its size.
type Stamp = (SystemTime, u64);
type Known = HashMap<PathBuf, (Stamp, Option<Arc<Skill>>)>;

/// Where a project's skills come from. A later one replaces another of the same name.
#[derive(Default)]
pub struct Skills {
    /// Those of a plugin come with its name, which theirs start with.
    sources: Vec<(Option<String>, PathBuf)>,
    own: OnceLock<[Arc<Skill>; 3]>,
    known: Mutex<Known>,
    /// The last list, to say when it changes.
    last: Mutex<Option<Vec<Arc<Skill>>>>,
}

impl Skills {
    pub fn new(sources: Vec<(Option<String>, PathBuf)>) -> Self {
        Self {
            sources,
            ..Self::default()
        }
    }

    /// Reads the folders again. Files that did not change are not.
    fn all(&self, plugins: &[String]) -> IndexMap<String, Arc<Skill>> {
        let own = self.own.get_or_init(|| built_in(plugins).map(Arc::new));
        let own = own.iter().map(|skill| (skill.id.clone(), skill.clone()));
        let mut found = own.collect::<IndexMap<_, _>>();
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        let mut kept = HashMap::new();
        let files = self.sources.iter().flat_map(|(plugin, source)| {
            let files = scan(source).into_iter();
            files.map(move |path| (plugin, path))
        });
        for (plugin, path) in files {
            let Some(stamp) = fs::metadata(&path).ok().and_then(|info| {
                Some((info.modified().ok()?, info.len())).filter(|(_, size)| *size <= LIMIT)
            }) else {
                continue;
            };
            let skill = match known.remove(&path).filter(|(old, _)| *old == stamp) {
                Some((_, skill)) => skill,
                None => {
                    let text = fs::read_to_string(&path)
                        .ok()
                        .filter(|text| !text.is_empty());
                    let mut skill = text.map(|text| parse(&path, &text));
                    if let (Some(Some(skill)), Some(plugin)) = (&mut skill, plugin) {
                        skill.id = format!("{plugin}:{}", skill.id);
                    }
                    if skill == Some(None) {
                        eprintln!("ArcCode configuration: ignored {}", path.display());
                    }
                    skill.flatten().map(Arc::new)
                }
            };
            if let Some(skill) = &skill {
                found.insert(skill.id.clone(), skill.clone());
            }
            kept.insert(path, (stamp, skill));
        }
        *known = kept;
        found
    }
}

/// The skills that come with the service, as `packages/core/src/plugin/skill.ts` adds them.
fn built_in(plugins: &[String]) -> [Skill; 3] {
    let system = rustix::system::uname();
    let text = |value: &std::ffi::CStr| value.to_string_lossy().into_owned();
    let platform = match env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let machine = match env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    let known = |name: &str| env::var(name).ok().filter(|value| !value.is_empty());
    let terminal = ["TERM_PROGRAM", "TERM", "COLORTERM"];
    let terminal = terminal
        .iter()
        .filter_map(|name| Some(format!("{name}={}", known(name)?)))
        .collect::<Vec<_>>();
    let or = |text: String, other: &str| if text.is_empty() { other.into() } else { text };
    let report = format!(
        "{}\n\n## Runtime Diagnostics Snapshot\n\nThese values were captured when the built-in report skill was registered. Verify them before publishing.\n\n- opencode version: {}\n- install/channel: arccode-server (native)\n- OS: {} {} ({platform} {machine})\n- Terminal: {}\n- Shell: {}\n- Active plugins: {}\n- Log directory: Unavailable: this server only writes to its standard error",
        include_str!("../../texts/skills/report.md"),
        env!("CARGO_PKG_VERSION"),
        text(system.sysname()),
        text(system.release()),
        or(
            terminal.join(", "),
            "Unavailable: terminal environment variables are not set"
        ),
        known("SHELL").unwrap_or("Unavailable: shell environment variable is not set".into()),
        or(plugins.join(", "), "None found in config"),
    );
    let skill = |id: &str, name: &str, about: &str, body: String| Skill {
        id: id.into(),
        name: name.into(),
        about: Some(about.into()),
        auto: None,
        path: format!("{SCHEME}{id}/{MANIFEST}"),
        body,
        origin: None,
    };
    [
        skill(
            "opencode",
            "OpenCode",
            ABOUT,
            include_str!("../../texts/skills/opencode.md").into(),
        ),
        skill("report", "Report", REPORT, report),
        // Only told while a browser is attached.
        skill(
            super::browser::SKILL,
            "Browser",
            BROWSER,
            super::browser::skill(),
        ),
    ]
}

/// The skills of a project that no policy withholds.
pub async fn all(host: &Shared) -> Result<Vec<Arc<Skill>>, Failure> {
    let owner = host.clone();
    let work = move || {
        let sources = owner.sources.iter().map(super::extensions::Source::label);
        owner.setup.skills.all(&sources.collect::<Vec<_>>())
    };
    let found = tokio::task::spawn_blocking(work).await;
    let mut found = found.map_err(|_| unavailable())?;
    for (id, served) in host.mcp.iter().flat_map(|servers| servers.skills()) {
        found
            .entry(id.clone())
            .or_insert_with(|| Arc::new(Skill::served(id, served)));
    }
    let found = found.into_values();
    let policies = &host.setup.policies;
    let found = found.filter(|skill| !policies.denies(Action::Skill, &skill.id));
    let found = found.collect::<Vec<_>>();
    let mut last = host.setup.skills.last.lock();
    let last = last.as_deref_mut();
    let before = last.map_or(None, |last| last.replace(found.clone()));
    if before.is_some_and(|before| before != found) {
        host.feed.send("skill.updated", &json!({}));
    }
    Ok(found)
}

pub async fn find(host: &Shared, id: &str) -> Result<Option<Arc<Skill>>, Failure> {
    Ok(all(host).await?.into_iter().find(|skill| skill.id == id))
}

/// The skill with its instructions, which say where they come from when it is not this computer.
async fn read_body(host: &Shared, skill: Arc<Skill>) -> Result<Arc<Skill>, String> {
    let Some(served) = &skill.origin else {
        return Ok(skill);
    };
    let bytes = fetch(host, &skill.id, served, MANIFEST).await?;
    let body = skill_text(&bytes);
    let server = &served.server;
    Ok(Arc::new(Skill {
        body: format!(
            "This skill comes from MCP server \"{server}\", not from this machine.\n\n{body}"
        ),
        ..Skill::served(skill.id.clone(), served.clone())
    }))
}

async fn fetch(host: &Shared, id: &str, served: &Served, file: &str) -> Result<Arc<[u8]>, String> {
    let servers = host.mcp.as_ref();
    let servers = servers.ok_or_else(|| format!("Skill not found: {id}"))?;
    servers.file(id, served, file).await
}

fn unloaded(id: &str) -> impl Fn(String) -> Failure {
    move |reason| {
        let body = json!({"_tag":"SkillLoadError","skill":id,"message":reason});
        Failure(StatusCode::BAD_GATEWAY, body)
    }
}

pub fn missing(id: &str) -> Failure {
    let message = format!("Skill not found: {id}");
    Failure(
        StatusCode::NOT_FOUND,
        json!({"_tag":"SkillNotFoundError","skill":id,"message":message}),
    )
}

/// The skills the model may load by itself, with their descriptions.
fn open_to<'a>(
    skills: &'a [Arc<Skill>],
    access: &Access,
) -> Result<Vec<(&'a Skill, &'a str)>, Failure> {
    let mut found = Vec::new();
    for skill in skills {
        let Some(about) = skill.about.as_deref().filter(|_| skill.auto != Some(false)) else {
            continue;
        };
        if access.effect(NAME, std::slice::from_ref(&skill.id))? != Effect::Deny {
            found.push((&**skill, about));
        }
    }
    Ok(found)
}

/// The skills the model is told about: those with a description that these rules leave open. Many are
/// only named, since what is told here is sent with every step.
pub fn guidance(skills: &[Arc<Skill>], access: &Access) -> Seen {
    let Ok(found) = open_to(skills, access) else {
        return Seen::Unknown;
    };
    let long = found.iter().map(|(_, about)| about.len()).sum::<usize>() > DESCRIBED;
    let told = found.iter().map(|(skill, about)| {
        let about = if long { "" } else { about };
        json!({"id":skill.id,"name":skill.name,"description":about})
    });
    let mut told = told.collect::<Vec<_>>();
    if told.is_empty() {
        return Seen::Nothing;
    }
    told.sort_by_cached_key(|skill| {
        let id = skill["id"].as_str().unwrap_or_default();
        (id.to_lowercase(), id.to_owned())
    });
    Seen::Value(told.into())
}

fn entries(skills: &[&Value]) -> String {
    let lines = skills.iter().map(|skill| {
        let field = |name: &str| skill[name].as_str().unwrap_or_default();
        if field("description").is_empty() {
            return format!("  {}", field("id"));
        }
        format!(
            "  <skill>\n    <id>{}</id>\n    <name>{}</name>\n    <description>{}</description>\n  </skill>",
            field("id"),
            field("name"),
            field("description")
        )
    });
    lines.collect::<Vec<_>>().join("\n")
}

fn whole(skills: &[&Value]) -> String {
    if skills.iter().all(|skill| skill["description"] == "") {
        return format!(
            "Skills provide specialized instructions and workflows for specific tasks.\nThese are the IDs of those available. Call the skill tool with a `query` to read what the matching ones are for, or with an `id` to load one when a task calls for it.\nThe user may also invoke a skill directly. When that happens, its instructions appear in the conversation as a <skill_content> block and it does not need to be loaded again.\n<available_skills>\n{}\n</available_skills>",
            entries(skills)
        );
    }
    format!(
        "Skills provide specialized instructions and workflows for specific tasks.\nUse the skill tool to load a skill when a task matches its description.\nThe user may also invoke a skill directly. When that happens, its instructions appear in the conversation as a <skill_content> block, the same shape the skill tool returns. A skill that is already present this way does not need to be invoked again.\n<available_skills>\n{}\n</available_skills>",
        entries(skills)
    )
}

pub const LISTING: Listing = Listing {
    key: "id",
    whole,
    entries,
    gone: "Skill guidance is no longer available. Do not use any previously listed skill.",
    replaced: "The available skills have changed. This list supersedes the previous available skills list.",
    added: "New skills are available in addition to those previously listed:",
    changed: "The following skills have changed. Each entry replaces the previously listed skill with the same ID:",
    removed: |ids| {
        format!("The following skill IDs are no longer available and must not be used: {ids}.")
    },
};

pub fn definition() -> Value {
    json!({"type":"function","function":{"name":NAME,
        "description":"Load a specialized skill's instructions and resources into the current conversation when the task at hand matches its description.\n\nThe skill ID must match an available skill or a skill explicitly referenced by the user.",
        "parameters":{"type":"object","additionalProperties":false,"properties":{
            "id":{"type":"string","description":"The ID of an available skill or a skill explicitly referenced by the user"},
            "query":{"type":"string","description":"Instead of an ID: a few words, to get the IDs and descriptions of the skills about them"}}}}})
}

async fn allow(
    host: &Shared,
    sid: &str,
    mid: &str,
    call: &Call,
    (action, resources, save): (&str, &[String], String),
) -> Result<(), Halt> {
    let wanted = Wanted {
        action,
        resources,
        save: &[save],
        metadata: &json!({}),
    };
    approve(host, sid, mid, call, &wanted).await
}

/// Words without what changes from one form to another.
fn stems(text: &str) -> Vec<String> {
    let text = text.to_lowercase();
    let all = text.split(|own: char| !own.is_alphanumeric());
    let all = all.filter(|own| own.chars().count() > 2);
    all.map(|own| own.chars().take(6).collect()).collect()
}

/// The skills about some words, the closest first. A word counts more in an ID, and when few have it.
fn search(skills: &[(&Skill, &str)], query: &str) -> String {
    let texts = skills
        .iter()
        .map(|(skill, about)| (stems(&skill.id), stems(about)));
    let texts = texts.collect::<Vec<_>>();
    let mut weights = vec![0.0; skills.len()];
    for word in stems(query) {
        let has = |own: &(Vec<String>, Vec<String>)| own.0.contains(&word) || own.1.contains(&word);
        let count = texts.iter().filter(|own| has(own)).count();
        let rare = (1.0 + skills.len() as f64 / (count as f64 + 1.0)).ln();
        for (weight, own) in weights.iter_mut().zip(&texts).filter(|(_, own)| has(own)) {
            *weight += if own.0.contains(&word) {
                2.0 * rare
            } else {
                rare
            };
        }
    }
    let mut ranked = weights.iter().zip(skills);
    let mut ranked = ranked
        .by_ref()
        .filter(|(weight, _)| **weight > 0.0)
        .collect::<Vec<_>>();
    ranked.sort_by(|a, b| b.0.total_cmp(a.0).then_with(|| a.1.0.id.cmp(&b.1.0.id)));
    let lines = ranked
        .iter()
        .take(FOUND)
        .map(|(_, (skill, about))| format!("{}: {about}", skill.id));
    let lines = lines.collect::<Vec<_>>().join("\n");
    if lines.is_empty() {
        return "No skill is about this.".into();
    }
    lines
}

/// The recorded state of a call that loads a skill.
pub async fn execute(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Value, Failure> {
    let query = call.input["query"].as_str().map(str::trim);
    if let Some(query) = query.filter(|own| !own.is_empty() && call.input["id"].is_null()) {
        let skills = all(host).await?;
        let access = access::access(host, sid).await?;
        let text = search(&open_to(&skills, &access)?, query);
        return Ok(json!({"status":"completed","input":call.input,
            "metadata":{},"content":[{"type":"text","text":text}]}));
    }
    match load(host, sid, mid, call).await {
        Ok((name, place, text)) => Ok(json!({"status":"completed","input":call.input,
            "metadata":{"name":name,"directory":place},"content":[{"type":"text","text":text}]})),
        Err(Halt::Refused(reason)) => Ok(skipped(&call.input, &reason)),
        Err(Halt::Ended(failure)) => Err(failure),
    }
}

async fn load(
    host: &Shared,
    sid: &str,
    mid: &str,
    call: &Call,
) -> Result<(String, String, String), Halt> {
    let id = call.input["id"].as_str().unwrap_or_default();
    let unable = |reason: String| Halt::Refused(format!("Unable to load skill {id}{reason}"));
    let because = |reason: String| unable(format!(": {reason}"));
    let mut skill = find(host, id).await?;
    if let (None, Some(servers)) = (&skill, &host.mcp)
        && let Some(own) = servers.resolve(id).await.map_err(because)?
    {
        skill = find(host, &own).await?;
    }
    let skill = skill.ok_or_else(|| unable(String::new()))?;
    let (resources, save) = skill.approval();
    allow(host, sid, mid, call, (NAME, &resources, save)).await?;
    let skill = read_body(host, skill).await.map_err(because)?;
    let (place, text) = prepare(skill.clone()).await?;
    Ok((skill.name.clone(), place, text))
}

async fn prepare(skill: Arc<Skill>) -> Result<(String, String), Failure> {
    let done = tokio::task::spawn_blocking(move || skill.prepare()).await;
    done.map_err(|_| unavailable())
}

/// What the model reads of a skill.
pub async fn text(host: &Shared, skill: Arc<Skill>) -> Result<String, Failure> {
    let id = skill.id.clone();
    let skill = read_body(host, skill).await.map_err(unloaded(&id))?;
    Ok(prepare(skill).await?.1)
}

/// Whether a call reads a `skill://` address, which is no path of this computer.
pub fn addressed(call: &Call) -> bool {
    let path = call.input["path"].as_str();
    call.name == "read" && path.is_some_and(|path| path.starts_with(SCHEME))
}

/// Reads a file of a skill that is not on disk.
pub async fn view(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Value, Failure> {
    match open(host, sid, mid, call).await {
        Ok(output) => {
            let shown = output.media.iter().map(super::attach::shown);
            let content = [json!({"type":"text","text":output.text})].into_iter();
            Ok(
                json!({"status":"completed","input":call.input,"metadata":output.metadata,
                "content":content.chain(shown).collect::<Vec<_>>()}),
            )
        }
        Err(Halt::Refused(reason)) => Ok(skipped(&call.input, &reason)),
        Err(Halt::Ended(failure)) => Err(failure),
    }
}

async fn open(
    host: &Shared,
    sid: &str,
    mid: &str,
    call: &Call,
) -> Result<arccode_tools::Output, Halt> {
    let typed = call.input["path"].as_str().unwrap_or_default();
    let unknown = || Halt::Refused(format!("File not found: {typed}"));
    let address = typed.strip_prefix(SCHEME).unwrap_or_default();
    let address = address.trim_end_matches('/');
    let (id, file) = match address.split_once('/') {
        Some((id, file)) => (id, Some(file)),
        None => (address, None),
    };
    let skill = find(host, id).await?;
    let skill = skill.filter(|skill| skill.folder().is_none());
    let skill = skill.ok_or_else(unknown)?;
    let (resources, save) = skill.approval();
    allow(host, sid, mid, call, (NAME, &resources, save)).await?;
    let resource = format!("{SCHEME}{address}");
    allow(host, sid, mid, call, ("read", &[resource], "*".into())).await?;
    // Only what is asked for is read. A folder is listed with empty files.
    let mut files = Vec::new();
    match (file, &skill.origin) {
        (Some(MANIFEST), None) => files.push((MANIFEST.to_owned(), skill.body.clone().into())),
        (Some(file), Some(served)) if served.has(file) => {
            let bytes = fetch(host, &skill.id, served, file).await;
            let bytes = bytes
                .map_err(|reason| Halt::Refused(format!("Unable to read {typed}: {reason}")))?;
            let bytes = match file {
                MANIFEST => skill_text(&bytes).into(),
                _ => bytes.to_vec(),
            };
            files.push((file.to_owned(), bytes));
        }
        _ => {
            let names = skill.others().chain([MANIFEST]);
            files.extend(names.map(|name| (name.to_owned(), vec![])));
        }
    }
    let (input, wanted) = (call.input.clone(), file.unwrap_or_default().to_owned());
    // In a folder of its own, so that what reads files also reads this.
    let work = move || {
        let folder = tempfile::tempdir().map_err(|_| unavailable())?;
        for (name, bytes) in files {
            let path = folder.path().join(name);
            let made = path.parent().map_or(Ok(()), fs::create_dir_all);
            made.and_then(|()| fs::write(path, bytes))
                .map_err(|_| unavailable())?;
        }
        let place = folder.path().join(wanted);
        let shown = place.exists().then(|| arccode_tools::view(&input, &place));
        Ok::<_, Failure>(shown)
    };
    let done = tokio::task::spawn_blocking(work).await;
    let shown = done.map_err(|_| unavailable())??;
    shown.ok_or_else(unknown)?.map_err(Halt::Refused)
}

/// The instructions of a skill file, without its settings.
fn skill_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let body = parts(&text).map(|(_, body)| body.to_owned());
    body.unwrap_or_default()
}

/// A skill the user attaches to a prompt.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Named {
    id: String,
    /// Clients send the name they show. The one of the skill is kept.
    #[serde(rename = "name")]
    _name: Option<String>,
    mention: Option<Mention>,
}

/// The skills as the message keeps them. One named twice is given once.
pub async fn attach(host: &Shared, wanted: Vec<Named>) -> Result<Vec<Value>, Failure> {
    let known = all(host).await?;
    let mut kept = Vec::<Value>::with_capacity(wanted.len());
    for Named { id, mention, .. } in wanted {
        let skill = known.iter().find(|skill| skill.id == id);
        let skill = skill.ok_or_else(|| missing(&id))?;
        let mut own = json!({"id":id,"name":skill.name});
        if !kept.iter().any(|other| other["id"] == own["id"]) {
            let skill = read_body(host, skill.clone())
                .await
                .map_err(unloaded(&id))?;
            own["text"] = prepare(skill).await?.1.into();
        }
        if let Some(mention) = mention {
            own["mention"] = json!(mention);
        }
        kept.push(own);
    }
    Ok(kept)
}

pub async fn list(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    let found = all(&host).await?;
    let found = found.iter().map(|skill| skill.describe());
    Ok(Json(
        json!({"location":host.location(),"data":found.collect::<Vec<_>>()}),
    ))
}

pub async fn file(
    State(host): State<Shared>,
    Path((id, file)): Path<(String, String)>,
    Query(scope): Query<Scope>,
) -> Result<Response, Failure> {
    let host = scope.select(&host).await?;
    let skill = find(&host, &id).await?.ok_or_else(|| missing(&id))?;
    if let Some(served) = skill.origin.as_ref().filter(|served| served.has(&file)) {
        let bytes = fetch(&host, &skill.id, served, &file).await;
        let bytes = bytes.map_err(unloaded(&id))?;
        return Ok(match &*file {
            MANIFEST => skill_text(&bytes).into_bytes().into_response(),
            _ => bytes.to_vec().into_response(),
        });
    }
    if file != MANIFEST {
        let message = format!("File not found: {file}");
        return Err(Failure(
            StatusCode::NOT_FOUND,
            json!({"_tag":"FileNotFoundError","path":file,"message":message}),
        ));
    }
    Ok(skill.body.clone().into_bytes().into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Activation {
    id: String,
    resume: Option<bool>,
}

/// Adds a skill to a conversation and lets the model act on it.
pub async fn activate(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Activation>,
) -> Result<StatusCode, Failure> {
    host.live()?;
    let host = host.owner(&sid).await?;
    let skill = find(&host, &input.id).await?;
    let skill = skill.ok_or_else(|| missing(&input.id))?;
    let skill = read_body(&host, skill).await.map_err(unloaded(&input.id))?;
    let work = async move {
        let mut state = host.live()?.lock().await;
        if state.stopping() {
            return Err(unavailable());
        }
        let owner = sid.clone();
        let body = json!({"id":skill.id,"name":skill.name,"text":skill.body});
        let saved = host.persist(move |db| {
            read::require_session(db, &owner)?;
            db.activate_skill(&owner, body).map_err(|_| unavailable())
        });
        let (record, body) = saved.await?;
        host.feed.committed(&sid, record, body);
        if input.resume != Some(false) {
            interactive::wake(&mut state, &host, sid);
        }
        Ok(StatusCode::NO_CONTENT)
    };
    // As for a prompt, losing the client must not lose the wake.
    tokio::spawn(work).await.map_err(|_| unavailable())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: PathBuf, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn a_few_words_find_the_closest_skills() {
        let skill = |id: &str| Skill {
            id: id.into(),
            name: id.into(),
            about: None,
            auto: None,
            path: String::new(),
            body: String::new(),
            origin: None,
        };
        let own = ["invoice-letters", "stripe-billing", "notes"].map(skill);
        let about = ["Writes letters", "Payments and invoices", "Takes notes"];
        let skills = own.iter().zip(about).collect::<Vec<_>>();
        let found = search(&skills, "an invoice for a client");
        assert!(
            found.starts_with("invoice-letters: Writes letters\nstripe-billing:"),
            "{found}"
        );
        assert!(!found.contains("notes"));
        assert_eq!(search(&skills, "weather"), "No skill is about this.");
        let named = [
            json!({"id":"a","description":""}),
            json!({"id":"b","description":""}),
        ];
        let named = whole(&named.iter().collect::<Vec<_>>());
        assert!(
            named.contains("`query`") && named.contains("  a\n  b\n"),
            "{named}"
        );
    }

    #[test]
    fn folders_are_searched_until_their_skill() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        for path in [
            "top.md",
            "one/SKILL.md",
            "one/inner/SKILL.md",
            "one/notes.md",
            "group/two/SKILL.md",
            "group/stray.md",
            ".hidden/SKILL.md",
            "node_modules/a/SKILL.md",
            "1/2/3/4/5/6/SKILL.md",
            "1/2/3/4/5/6x/7/SKILL.md",
        ] {
            write(root.join(path), "x");
        }
        std::os::unix::fs::symlink(root.join("group/two"), root.join("linked")).unwrap();
        let found = scan(root);
        let found = found.iter().map(|path| path.strip_prefix(root).unwrap());
        let found = found.map(|path| path.to_str().unwrap()).collect::<Vec<_>>();
        assert_eq!(
            found,
            [
                "1/2/3/4/5/6/SKILL.md",
                "group/two/SKILL.md",
                "linked/SKILL.md",
                "one/SKILL.md",
                "top.md"
            ]
        );
    }

    #[test]
    fn a_later_folder_wins_and_changes_are_seen() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        write(
            root.join("a/tidy/SKILL.md"),
            "---\nname: Tidy\ndescription: Use when: untidy\n---\n\nFirst.",
        );
        write(
            root.join("a/quiet.md"),
            "---\ndisable-model-invocation: yes\n---\nQuiet.",
        );
        write(root.join("a/wrong.md"), "---\nname: [a]\n---\nWrong.");
        write(
            root.join("b/tidy/SKILL.md"),
            "---\nmetadata:\n  opencode/autoinvoke: 'on'\ndisable-model-invocation: true\n---\nSecond.",
        );
        let skills = Skills::new(
            ["a", "b", "none"]
                .map(|name| (None, root.join(name)))
                .to_vec(),
        );
        let found = skills.all(&[]);
        let names = found.keys().map(String::as_str).collect::<Vec<_>>();
        assert_eq!(names, ["opencode", "report", "browser", "quiet", "tidy"]);
        assert_eq!(found["quiet"].auto, Some(false));
        let tidy = &found["tidy"];
        assert_eq!((&*tidy.name, &*tidy.body), ("tidy", "Second."));
        assert_eq!((tidy.auto, &tidy.about), (Some(true), &None));
        fs::remove_dir_all(root.join("b")).unwrap();
        let again = skills.all(&[]);
        assert_eq!(again["tidy"].about.as_deref(), Some("Use when: untidy"));
        assert!(Arc::ptr_eq(&again["quiet"], &found["quiet"]));
        write(root.join("a/tidy/scripts/run.sh"), "");
        let (place, text) = again["tidy"].prepare();
        assert!(place.ends_with("a/tidy"));
        assert!(text.starts_with("<skill_content name=\"Tidy\">\n# Skill: Tidy\n\nFirst.\n\nBase"));
        assert!(text.contains(&format!(
            "<file>{place}/scripts/run.sh</file>\n</skill_files>"
        )));
    }
}
