//! What the model is told before and beside the conversation: how to work, the project's own
//! instruction files, the date and where it runs. Texts match the main server's.
use super::{
    Failure, Shared, attached, codemode,
    config::{Instructions, Source},
    hinted,
    mcp::guidance as mcp,
    skills, unavailable,
};
use arccode_server::instructions::{Guidance, Seen};
use arccode_tools::Root;
use regex::Regex;
use serde_json::{Value, json};
use similar::TextDiff;
use std::{
    collections::BTreeSet,
    env, fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::LazyLock,
};

macro_rules! text {
    ($path:literal) => {
        include_str!(concat!("../../texts/prompts/", $path))
    };
}

/// CLAUDE.md stands in for AGENTS.md in a folder that has none.
const NAMES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];
/// A file this large is not guidance. It is skipped instead of crowding out the conversation.
const MAX_BYTES: u64 = Instructions::LIMIT as u64;
pub const FILES: &str = "core/instructions";
const DATE: &str = "core/date";
const ENVIRONMENT: &str = "core/environment";
const AGENT: &str = "core/agent";
const TEMPORARY: &str = "core/temp-dir";

/// The main prompt for a model.
pub fn prompt(model: &str, tools: &[&str]) -> String {
    let id = model.to_lowercase();
    let mut prompt = fill(openai(&id).unwrap_or(text!("system.txt")), tools);
    let append =
        |prompt: &mut String, text: &str| *prompt = format!("{prompt}\n\n{}", fill(text, tools));
    if id.contains("claude") {
        append(&mut prompt, text!("anthropic.txt"));
    }
    if id.contains("trinity") {
        prompt = fill(text!("trinity.txt"), tools);
    }
    if id.contains("muse-ember") {
        let (head, rest) = prompt.split_once('\n').unwrap_or((&prompt, ""));
        let ember = fill(text!("meta-ember.txt"), tools);
        prompt = format!(
            "{head}\n\n{}\n\n{}",
            ember.trim_end(),
            rest.trim_start_matches('\n')
        );
    }
    if id.contains("muse") {
        append(&mut prompt, text!("meta.txt"));
    }
    if id.contains("kimi") {
        append(&mut prompt, text!("kimi.txt"));
    }
    prompt
}

fn openai(id: &str) -> Option<&'static str> {
    static ASTRA: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"gpt-(\d)(?:[.-]?(\d+))?-astra\b").ok());
    const LATEST: [&str; 6] = [
        "gpt-6.2",
        "gpt-6-2",
        "gpt-62",
        "gpt-latest",
        "gpt-sol-latest",
        "gpt-terra-latest",
    ];
    if id.contains("gpt-astra-latest") {
        return Some(text!("gpt-astra-6.3.txt"));
    }
    if LATEST.iter().any(|name| id.contains(name)) {
        return Some(text!("gpt-6.2.txt"));
    }
    if !id.contains("gpt") {
        return None;
    }
    if !id.contains("astra") {
        return Some(text!("gpt.txt"));
    }
    let version = ASTRA.as_ref().and_then(|pattern| {
        let found = pattern.captures(id)?;
        let minor = found
            .get(2)
            .map_or(Some(0), |minor| minor.as_str().parse().ok());
        Some((found[1].parse::<u64>().ok()?, minor.unwrap_or(u64::MAX)))
    });
    if version.is_some_and(|version| version >= (6, 3)) {
        return Some(text!("gpt-astra-6.3.txt"));
    }
    Some(text!("gpt-astra.txt"))
}

fn fill(prompt: &str, tools: &[&str]) -> String {
    let lines = [
        (
            "shell",
            "- Prefer dedicated tools over shell commands; fall back to the shell when a tool cannot do what you need.\n- Do not chain shell commands with separators like `echo \"====\";` or `printf '---'`; the output becomes noisy in a way that makes the user's side of the conversation worse.",
        ),
        (
            "write",
            "- Use the write tool to create files or completely replace their content. Prefer using the edit tool for targeted changes.",
        ),
        (
            "edit",
            "- Use the edit tool for targeted changes to existing text files. It replaces the exact text in `oldString` with `newString`, and the values must differ. By default, `oldString` must occur exactly once. If it occurs multiple times, include more surrounding context to make it unique or set `replaceAll` to true to replace every occurrence.",
        ),
    ];
    let lines = lines.iter().filter(|(name, _)| tools.contains(name));
    let lines = lines.map(|(_, line)| *line).collect::<Vec<_>>();
    prompt.replacen("${OPENCODE_TOOL_GUIDANCE}", &lines.join("\n"), 1)
}

/// How a list of named things is told, and what changed in it.
pub struct Listing {
    /// The field that names one.
    pub key: &'static str,
    pub whole: fn(&[&Value]) -> String,
    pub entries: fn(&[&Value]) -> String,
    pub gone: &'static str,
    pub replaced: &'static str,
    pub added: &'static str,
    pub changed: &'static str,
    pub removed: fn(&str) -> String,
}

impl Listing {
    pub fn render(&self, before: Option<&Value>, after: Option<&Value>) -> Option<String> {
        let Some(after) = after else {
            return Some(self.gone.into());
        };
        let after = after.as_array()?;
        let all = after.iter().collect::<Vec<_>>();
        let Some(before) = before else {
            return Some((self.whole)(&all));
        };
        let before = before.as_array()?;
        let same = |list: &[Value], item: &Value| {
            let other = list.iter().find(|other| other[self.key] == item[self.key]);
            other.map(|other| other == item)
        };
        let pick = |state| {
            all.iter()
                .copied()
                .filter(move |item| same(before, item) == state)
        };
        let mut parts = Vec::new();
        for (state, text) in [(None, self.added), (Some(false), self.changed)] {
            let items = pick(state).collect::<Vec<_>>();
            if !items.is_empty() {
                parts.push(format!("{text}\n{}", (self.entries)(&items)));
            }
        }
        let removed = before.iter().filter(|item| same(after, item).is_none());
        let removed = removed.filter_map(|item| item[self.key].as_str());
        let removed = removed.collect::<Vec<_>>().join(", ");
        if !removed.is_empty() {
            parts.push((self.removed)(&removed));
        }
        if parts.is_empty() {
            parts.push(format!("{}\n{}", self.replaced, (self.whole)(&all)));
        }
        Some(parts.join("\n"))
    }
}

enum Found {
    File(Value),
    Missing,
    Unreadable,
}

fn load(path: &Path) -> Found {
    let read = || {
        let file = fs::File::open(path)?;
        let mut bytes = Vec::new();
        if file.metadata()?.is_file() {
            file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
            return Ok(Some(bytes));
        }
        Ok::<_, std::io::Error>(None)
    };
    match read() {
        Ok(Some(bytes)) if bytes.len() as u64 <= MAX_BYTES => {
            let content = String::from_utf8_lossy(&bytes);
            let content = content.strip_prefix('\u{feff}').unwrap_or(&content);
            Found::File(json!({"path":path,"content":content}))
        }
        Ok(_) => Found::Missing,
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::PermissionDenied
            ) =>
        {
            Found::Missing
        }
        Err(_) => Found::Unreadable,
    }
}

fn first(paths: impl IntoIterator<Item = PathBuf>) -> Found {
    let mut found = paths.into_iter().map(|path| load(&path));
    found
        .find(|found| !matches!(found, Found::Missing))
        .unwrap_or(Found::Missing)
}

fn repository(directory: &Path) -> Option<&Path> {
    directory
        .ancestors()
        .find(|folder| folder.join(".git").exists())
}

/// The user's own file, the project's from its folder up to the home folder or repository, then
/// those of the configuration.
fn files(root: &Root, configured: &Instructions) -> Seen {
    let home = root.home.as_deref();
    let real = |path: PathBuf| path.canonicalize().unwrap_or(path);
    let mut found = Vec::new();
    if let (Some(home), Some(own)) = (home, &configured.directory) {
        found.push(first([
            real(own.join("AGENTS.md")),
            real(home.join(".claude/CLAUDE.md")),
        ]));
    }
    let start = root.directory.as_path();
    let stop = home
        .filter(|home| start.starts_with(home))
        .or_else(|| repository(start))
        .unwrap_or(start);
    for folder in start.ancestors() {
        found.push(first(NAMES.map(|name| folder.join(name))));
        if folder == stop {
            break;
        }
    }
    let top = repository(start).unwrap_or(start);
    for source in configured.locate(start, top, home) {
        match source {
            Source::Files(paths) => found.extend(paths.into_iter().map(|path| load(&real(path)))),
            Source::Text { address, content } => {
                found.push(Found::File(json!({"path":address,"content":content})));
            }
        }
    }
    let (mut paths, mut files) = (BTreeSet::new(), Vec::new());
    for item in found {
        match item {
            Found::Unreadable => return Seen::Unknown,
            Found::File(file) if paths.insert(file["path"].to_string()) => files.push(file),
            _ => {}
        }
    }
    if files.is_empty() {
        return Seen::Nothing;
    }
    Seen::Value(Value::Array(files))
}

/// The instruction files that hold in a folder, each with its `path` and `content`.
pub fn rules(root: &Root, configured: &Instructions) -> Vec<Value> {
    match files(root, configured) {
        Seen::Value(Value::Array(files)) => files,
        _ => vec![],
    }
}

fn observe(root: &Root, configured: &Instructions) -> Guidance {
    let repository = repository(&root.directory);
    let platform = match env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let environment = format!(
        "<env>\n  Working directory: {}\n  Workspace root folder: {}\n  Is directory a git repo: {}\n  Platform: {platform}\n</env>",
        root.directory.display(),
        repository.unwrap_or(&root.directory).display(),
        if repository.is_some() { "yes" } else { "no" },
    );
    let temporary = root.temporary.as_ref();
    Guidance {
        // From the most to the least shared between sessions, for the provider's cache.
        sources: vec![
            (FILES.into(), files(root, configured)),
            (
                DATE.into(),
                Seen::Value(json!(
                    chrono::Local::now().format("%a %b %d %Y").to_string()
                )),
            ),
            (ENVIRONMENT.into(), Seen::Value(json!(environment))),
            (
                TEMPORARY.into(),
                temporary.map_or(Seen::Nothing, |path| Seen::Value(json!(path))),
            ),
        ],
        render,
    }
}

fn show<'a>(files: impl IntoIterator<Item = &'a Value>) -> String {
    let field = |file: &'a Value, name: &str| file[name].as_str().unwrap_or_default();
    let files = files.into_iter().map(|file| {
        format!(
            "Instructions from: {}\n{}",
            field(file, "path"),
            field(file, "content")
        )
    });
    files.collect::<Vec<_>>().join("\n\n")
}

/// Where a source goes among those told before the conversation.
pub fn place(key: &str) -> usize {
    const ORDER: [&str; 8] = [
        codemode::catalog::KEY,
        mcp::KEY,
        skills::KEY,
        FILES,
        DATE,
        ENVIRONMENT,
        TEMPORARY,
        hinted::KEY,
    ];
    let known = ORDER.iter().position(|own| *own == key);
    known.unwrap_or(ORDER.len() + usize::from(key == AGENT))
}

pub fn render(key: &str, before: Option<&Value>, after: Option<&Value>) -> Option<String> {
    if key == codemode::catalog::KEY {
        return codemode::catalog::render(before, after);
    }
    if key == mcp::KEY {
        return mcp::LISTING.render(before, after);
    }
    if key == skills::KEY {
        return skills::LISTING.render(before, after);
    }
    if key == attached::SKILLS {
        return attached::PINNED.render(before, after);
    }
    if let Some(name) = key.strip_prefix(attached::ENTRIES) {
        return Some(attached::render(name, before.is_some(), after));
    }
    if key == AGENT {
        let text = |value: &Value, name: &str| value[name].as_str().map(str::to_owned);
        return match (before, after) {
            (None, after) => text(after?, "active"),
            (Some(before), None) => text(before, "inactive"),
            (Some(before), Some(after)) if before["id"] != after["id"] => {
                let texts = [text(before, "inactive")?, text(after, "active")?];
                Some(texts.join("\n\n"))
            }
            (Some(before), Some(after)) if before["active"] == after["active"] => None,
            (Some(_), Some(after)) => text(after, "changed"),
        };
    }
    let changed = before.is_some();
    let Some(after) = after else {
        let gone = "Previously loaded instructions no longer apply.";
        return (key == FILES).then(|| gone.into());
    };
    if key == FILES {
        let after = after.as_array()?;
        return match before {
            None => Some(show(after)),
            Some(before) => update(before.as_array()?, after),
        };
    }
    let text = after.as_str()?;
    Some(match (key, changed) {
        (DATE, false) => format!("Today's date: {text}"),
        (DATE, true) => format!("Today's date is now: {text}"),
        (ENVIRONMENT, false) => format!(
            "Here is some useful information about the environment you are running in:\n{text}"
        ),
        (ENVIRONMENT, true) => format!("The environment you are running in is now:\n{text}"),
        (hinted::KEY, _) => text.to_owned(),
        (TEMPORARY, _) => format!(
            "Prefer {text} over generic system temporary directories such as /tmp; it is pre-created and approved for external access."
        ),
        _ => return None,
    })
}

fn update(before: &[Value], after: &[Value]) -> Option<String> {
    let old = |file: &Value| before.iter().find(|other| other["path"] == file["path"]);
    let path = |file: &Value| file["path"].as_str().unwrap_or_default().to_owned();
    let mut parts = Vec::new();
    for file in before {
        if !after.iter().any(|other| other["path"] == file["path"]) {
            parts.push(format!(
                "The instructions from {} no longer apply.",
                path(file)
            ));
        }
    }
    for file in after.iter().filter(|file| old(file).is_none()) {
        parts.push(format!("New instructions apply from:\n{}", show([file])));
    }
    for file in after {
        let Some(old) = old(file).filter(|old| old["content"] != file["content"]) else {
            continue;
        };
        let (from, to) = (old["content"].as_str()?, file["content"].as_str()?);
        let patch = TextDiff::from_lines(from, to)
            .unified_diff()
            .context_radius(3)
            .to_string();
        let diff = format!(
            "The instructions from {} changed. Here's the diff:\n```diff\n{}\n```",
            path(file),
            patch.trim_end()
        );
        let whole = format!("The instructions changed:\n{}", show([file]));
        parts.push(if diff.len() < whole.len() {
            diff
        } else {
            whole
        });
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

/// The files between what was read and the project's folder, unless the session has them already.
fn beside(root: &Root, reads: &[PathBuf], added: &[String]) -> Option<Value> {
    let base = root.directory.canonicalize().ok()?;
    let (mut seen, mut files) = (BTreeSet::new(), Vec::new());
    for read in reads {
        let Ok(read) = read.canonicalize() else {
            continue;
        };
        let start = if read.is_dir() {
            Some(read.as_path())
        } else {
            read.parent()
        };
        for folder in start.into_iter().flat_map(Path::ancestors) {
            // The project's own folder and those above are part of the baseline.
            if folder == base || !folder.starts_with(&base) {
                break;
            }
            // Reading the file itself already told the model what it says.
            if folder.join(NAMES[0]) == read || !seen.insert(folder.to_owned()) {
                continue;
            }
            let names = NAMES.map(|name| folder.join(name));
            let known = |path: &PathBuf| added.iter().any(|added| path == Path::new(added));
            let fresh = names.into_iter().take_while(|path| !known(path));
            if let Found::File(file) = first(fresh.filter(|path| *path != read)) {
                files.push(file);
            }
        }
    }
    if files.is_empty() {
        return None;
    }
    let paths = files
        .iter()
        .map(|file| file["path"].clone())
        .collect::<Vec<_>>();
    let names = paths
        .iter()
        .filter_map(|path| Path::new(path.as_str()?).strip_prefix(&base).ok());
    let names = names
        .map(|name| name.display().to_string())
        .collect::<Vec<_>>();
    Some(
        json!({"text":show(&files),"description":format!("Loaded {}", names.join(", ")),
        "metadata":{"instruction":{"paths":paths}}}),
    )
}

async fn blocking<T: Send + 'static>(
    host: &Shared,
    work: impl FnOnce(&Root) -> T + Send + 'static,
) -> Result<Option<T>, Failure> {
    let Some(root) = host.tools.clone() else {
        return Ok(None);
    };
    let done = tokio::task::spawn_blocking(move || work(&root)).await;
    done.map(Some).map_err(|_| unavailable())
}

/// What applies now to a session that has the built-in tools.
pub async fn current(host: &Shared, sid: &str) -> Result<Option<Guidance>, Failure> {
    let configured = host.setup.instructions.clone();
    if host.tools.is_some() {
        configured.fetch().await;
    }
    let observed = blocking(host, move |root| observe(root, &configured));
    let Some(mut guidance) = observed.await? else {
        return Ok(None);
    };
    if let Some(servers) = &host.mcp {
        servers.settle().await;
    }
    let known = skills::all(host).await?;
    let access = super::access::access(host, sid).await;
    let access = access.as_ref().ok();
    let known = access.map(|access| skills::guidance(&known, access));
    // Those shared between projects come first.
    let known = (skills::KEY.into(), known.unwrap_or(Seen::Unknown));
    guidance.sources.insert(0, known);
    let inventory = match access {
        Some(access) if !access.closed(codemode::NAME)? => {
            let offer = host
                .mcp
                .as_ref()
                .map(|servers| servers.offer(&codemode::taken()));
            let offer = offer.unwrap_or_default();
            let kinds = super::studio::offered(host).await?;
            Some(codemode::Inventory::gather(host, access, &offer, &kinds)?)
        }
        _ => None,
    };
    if let Some(servers) = &host.mcp {
        let told = servers.guidance(inventory.as_ref());
        guidance.sources.insert(0, (mcp::KEY.into(), told));
    }
    let catalog = match (&inventory, access) {
        (Some(all), _) => Seen::Value(codemode::catalog::build(all)),
        (None, Some(_)) => Seen::Nothing,
        (None, None) => Seen::Unknown,
    };
    let catalog = (codemode::catalog::KEY.into(), catalog);
    guidance.sources.insert(0, catalog);
    // Last: it changes with the agent, and providers keep what comes before.
    let agent = match access {
        Some(access) => {
            let agent = host.setup.agents.find(&access.agent);
            let told = agent.and_then(|agent| agent.guidance());
            told.map_or(Seen::Nothing, Seen::Value)
        }
        None => Seen::Unknown,
    };
    let owner = sid.to_owned();
    let works = host.read(move |db| db.works_for_another(&owner).map_err(|_| unavailable()));
    // Another agent reads those replies, not the user.
    if host.tools.is_some() && !works.await? {
        let ask = Seen::Value(json!(hinted::ASK));
        guidance.sources.push((hinted::KEY.into(), ask));
    }
    guidance.sources.extend(attached::told(host, sid).await?);
    guidance.sources.push((AGENT.into(), agent));
    Ok(Some(guidance))
}

/// A message with the instruction files that apply to what was just read.
pub async fn after(
    host: &Shared,
    sid: &str,
    reads: Vec<PathBuf>,
) -> Result<Option<Value>, Failure> {
    if reads.is_empty() {
        return Ok(None);
    }
    let owner = sid.to_owned();
    let added = host
        .read(move |db| db.added_instructions(&owner).map_err(|_| unavailable()))
        .await?;
    let found = blocking(host, move |root| beside(root, &reads, &added)).await?;
    Ok(found.flatten())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_model_family_gets_its_prompt() {
        let starts = |model: &str, text: &str| {
            let prompt = prompt(model, &[]);
            let line = text.lines().rfind(|line| !line.is_empty()).unwrap();
            assert!(prompt.contains(line), "{model}");
            assert!(!prompt.contains("OPENCODE_TOOL_GUIDANCE"), "{model}");
        };
        starts("qwen3-coder", text!("system.txt"));
        starts("claude-opus-5-6", text!("anthropic.txt"));
        starts("claude-opus-5-6", text!("system.txt"));
        starts("gpt-5.4", text!("gpt.txt"));
        starts("gpt-6.2-codex", text!("gpt-6.2.txt"));
        starts("gpt-6-astra", text!("gpt-astra.txt"));
        starts("gpt-6.3-astra", text!("gpt-astra-6.3.txt"));
        starts("gpt-7-astra", text!("gpt-astra-6.3.txt"));
        starts("kimi-k3", text!("kimi.txt"));
        starts("muse-ember-1", text!("meta-ember.txt"));
        starts("muse-ember-1", text!("meta.txt"));
        assert!(prompt("claude", &["shell"]).contains("Prefer dedicated tools"));
        assert!(!prompt("claude", &["read"]).contains("Prefer dedicated tools"));
    }
}
