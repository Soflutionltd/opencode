//! The state of a project's Git repository, for clients. Behaves as
//! `packages/core/src/vcs.ts` and its Git provider.
pub mod blocks;
pub mod bring;
pub mod git;
pub mod patch;
pub mod pull;

use super::{
    Failure, Reply, Shared, failure, files,
    terminal::{Scope, reply},
};
use axum::{
    extract::{Query, State},
    http::StatusCode,
};
use git::{Counts, Git, Item, Span, Status};
use patch::Patch;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroUsize,
    path::PathBuf,
    process::Stdio,
    time::{Duration, Instant},
};

/// The whole file. Git doubles it, so that it must stay well below 2^30.
const WHOLE: u32 = 1_000_000;
/// What a file, and all of them together, may take.
const MOST: usize = 10_000_000;
/// Entries a listing of a new folder shows, and names given to Git at once.
const FOLDER: usize = 500;
/// Entries looked at, and the time spent, before such a listing says there are more.
const SCAN: usize = 5000;
const SCAN_TIME: Duration = Duration::from_secs(1);

fn repository(host: &Shared) -> Option<Git> {
    let directory = &host.feed.directory;
    Some(Git {
        root: files::repository(directory)?.to_owned(),
        directory: directory.clone(),
        index: None,
    })
}

fn refused(message: String) -> Failure {
    Failure(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({"_tag":"ServiceUnavailableError","service":"vcs","message":message}),
    )
}

pub async fn info(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    let Some(git) = repository(&host) else {
        return reply(&host, json!({"branch":{}}));
    };
    let (current, main) = tokio::join!(git.branch(), git.main_branch());
    let mut branch = json!({});
    if let Some(name) = current {
        branch["current"] = name.into();
    }
    if let Some(main) = main {
        branch["default"] = main.name.into();
    }
    reply(&host, json!({"provider":"git","branch":branch}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Branches {
    #[serde(rename = "location[directory]")]
    directory: Option<PathBuf>,
    #[serde(default)]
    search: String,
    limit: Option<NonZeroUsize>,
}

pub async fn branches(State(host): State<Shared>, Query(query): Query<Branches>) -> Reply {
    let host = host.at(query.directory.as_deref()).await?;
    let limit = query.limit.map_or(50, |limit| limit.get().min(100));
    let found = match repository(&host) {
        Some(git) => git.branches(&query.search, limit).await,
        None => vec![],
    };
    reply(&host, json!(found))
}

/// What the current branch was made from, as far as Git remembers.
async fn review_base(git: &Git) -> Result<Value, &'static str> {
    const CHOOSE: &str = "Choose a review base";
    if !git.has_commits().await {
        return Ok(Value::Null);
    }
    let current = git.branch().await.ok_or(CHOOSE)?;
    if let Some((commit, from)) = git.origin(&current).await
        && let Some(base) = git.named(&from).await
        && base.name != current
        && git.contains("HEAD", &commit).await
        && git.contains(&base.full, &commit).await
    {
        return Ok(json!({"name":base.name,"ref":base.full,"source":"reflog"}));
    }
    let main = git.main_branch().await;
    let main = main.filter(|main| main.name == current).ok_or(CHOOSE)?;
    let base = git.named(&main.full).await;
    let base = base.ok_or("The default review base is unavailable")?;
    Ok(json!({"name":main.name,"ref":base.full,"source":"default"}))
}

pub async fn base(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    let found = match repository(&host) {
        Some(git) => review_base(&git).await,
        None => Ok(Value::Null),
    };
    reply(&host, found.map_err(|reason| refused(reason.into()))?)
}

pub async fn status(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    let Some(git) = repository(&host) else {
        return reply(&host, json!([]));
    };
    let head = Span {
        from: "HEAD",
        to: None,
    };
    let known = async {
        if git.has_commits().await {
            return git.counts(head).await;
        }
        BTreeMap::new()
    };
    let (mut items, known) = tokio::join!(git.status(true, None), known);
    items.sort_by_cached_key(|item| files::order(&item.file));
    let new = items
        .iter()
        .filter(|item| item.status == Status::Added && !known.contains_key(&item.file));
    let new = new.map(|item| item.file.as_str()).collect::<Vec<_>>();
    let batch = batch(&git, &new, None).await;
    let mut rows = Vec::new();
    for item in &items {
        let (added, deleted) = count(&git, item, true, &known, &batch).await;
        rows.push(json!({"file":item.file,"additions":added,"deletions":deleted,"status":item.status.name()}));
    }
    reply(&host, Value::Array(rows))
}

async fn count(
    git: &Git,
    item: &Item,
    on_disk: bool,
    known: &BTreeMap<String, Counts>,
    batch: &Batch,
) -> Counts {
    if let Some(counts) = known.get(&item.file) {
        return *counts;
    }
    if !on_disk || item.status != Status::Added {
        return (0, 0);
    }
    if let Some(counts) = batch.counts.get(&item.file) {
        return *counts;
    }
    git.count_new(&item.file).await.unwrap_or_default()
}

#[derive(Default)]
struct Batch {
    counts: BTreeMap<String, Counts>,
    patches: BTreeMap<String, String>,
}

/// Counts and shows new files with three commands in all instead of two for each. They are noted in
/// an index of their own, whose difference with the disk shows them in full. A file whose patch
/// would not be the same is left out, and is then shown by itself.
async fn batch(git: &Git, files: &[&str], lines: Option<u32>) -> Batch {
    let eligible = files.iter().copied().filter(|file| {
        // A link or another repository differs, and a huge file would leave no room.
        !file.ends_with('/')
            && std::fs::symlink_metadata(git.root.join(file))
                .is_ok_and(|info| info.is_file() && info.len() <= MOST as u64 / 2)
    });
    let eligible = eligible.collect::<BTreeSet<_>>();
    if eligible.len() < 2 {
        return Batch::default();
    }
    let Ok(folder) = tempfile::tempdir() else {
        return Batch::default();
    };
    let names = folder.path().join("names");
    let list = eligible.iter().flat_map(|file| [*file, "\0"]);
    if std::fs::write(&names, list.collect::<String>()).is_err() {
        return Batch::default();
    }
    let own = Git {
        directory: git.directory.clone(),
        root: git.root.clone(),
        index: Some(folder.path().join("index")),
    };
    own.note(&names).await;
    let patches = async {
        match lines {
            Some(lines) => own.noted_patches(lines, MOST as u64).await,
            None => Patch {
                text: String::new(),
                truncated: false,
            },
        }
    };
    let (mut counts, patches) = tokio::join!(own.noted(), patches);
    counts.retain(|file, _| eligible.contains(file.as_str()));
    let headers = eligible.iter().map(|file| {
        let header = format!("diff --git a/{file} b/{file}");
        (header, *file)
    });
    let headers = headers.collect::<BTreeMap<_, _>>();
    let patches = patch::split(&patches).into_iter().filter_map(|chunk| {
        let file = headers.get(chunk.lines().next()?)?;
        Some(((*file).to_owned(), chunk.to_owned()))
    });
    Batch {
        counts,
        patches: patches.collect(),
    }
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Working,
    Branch,
    Committed,
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Untracked {
    Files,
    Folders,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Compare {
    #[serde(rename = "location[directory]")]
    directory: Option<PathBuf>,
    mode: Mode,
    base: Option<String>,
    context: Option<u32>,
    untracked: Option<Untracked>,
}

pub async fn diff(State(host): State<Shared>, Query(query): Query<Compare>) -> Reply {
    let host = host.at(query.directory.as_deref()).await?;
    let Some(git) = repository(&host) else {
        return reply(&host, json!([]));
    };
    let lines = query.context.unwrap_or(WHOLE).min(WHOLE);
    let folders = query.untracked == Some(Untracked::Folders);
    if !git.has_commits().await {
        let rows = match query.mode {
            Mode::Committed => vec![],
            _ => compare(&git, None, folders, lines).await?,
        };
        return reply(&host, Value::Array(rows));
    }
    let from = match query.mode {
        Mode::Working => "HEAD".to_owned(),
        _ => {
            let base = match query.base {
                Some(base) => Some(base),
                None => git.main_branch().await.map(|main| main.full),
            };
            let base = base.ok_or_else(|| refused("No review base available".into()))?;
            let point = git.fork_point(&base).await;
            point.ok_or_else(|| refused(format!("No merge base available for {base}")))?
        }
    };
    let span = Span {
        from: &from,
        to: (query.mode == Mode::Committed).then_some("HEAD"),
    };
    let mark = query.mode == Mode::Working;
    let (rows, mut kept) = tokio::join!(compare(&git, Some(span), folders, lines), async {
        match mark {
            true => blocks::kept(&git).await,
            false => BTreeMap::new(),
        }
    });
    let mut rows = rows?;
    for row in &mut rows {
        if let Some(own) = row["file"].as_str().and_then(|file| kept.remove(file)) {
            row["kept"] = json!(own);
        }
    }
    reply(&host, Value::Array(rows))
}

/// What is not committed, and the folder to mark when its listing stopped early.
async fn pending(git: &Git, folders: bool) -> (Vec<Item>, Option<String>) {
    if !folders {
        return (git.status(true, None).await, None);
    }
    let list = git.status(false, None).await;
    let prefix = files::relative(&git.root, &git.directory);
    let prefix = format!("{}/", prefix.to_string_lossy());
    let inside = |item: &Item| {
        item.untracked && item.file.ends_with('/') && prefix.starts_with(item.file.as_str())
    };
    // Within a new folder Git only names that folder: ask about what it holds.
    if prefix == "/" || !list.iter().any(inside) {
        return (list, None);
    }
    let names = std::fs::read_dir(&git.directory).into_iter().flatten();
    let names = names.filter_map(|entry| entry.ok()?.file_name().into_string().ok());
    let mut names = names.collect::<Vec<_>>();
    names.sort_unstable();
    let started = Instant::now();
    let (mut found, mut seen) = (Vec::new(), 0);
    while seen < names.len().min(SCAN) && found.len() < FOLDER && started.elapsed() < SCAN_TIME {
        let some = &names[seen..names.len().min(seen + FOLDER)];
        seen += some.len();
        found.extend(git.status(false, Some(some)).await);
    }
    let more = found.len() > FOLDER || seen < names.len();
    found.truncate(FOLDER);
    (found, more.then_some(prefix))
}

/// The changes since a commit, or all files when there is none yet.
async fn compare(
    git: &Git,
    span: Option<Span<'_>>,
    folders: bool,
    lines: u32,
) -> Result<Vec<Value>, Failure> {
    let on_disk = span.is_none_or(|span| span.to.is_none());
    let pending = async {
        if on_disk {
            return pending(git, folders).await;
        }
        (vec![], None)
    };
    let (mut items, known, more, whole) = if let Some(span) = span {
        let most = MOST as u64;
        let (changed, known, (pending, more), whole) = tokio::join!(
            git.changed(span),
            git.counts(span),
            pending,
            git.patches(span, lines, most)
        );
        let mut items = changed.ok_or_else(|| refused("Unable to list Git changes".into()))?;
        let listed = items.iter().map(|item| item.file.clone());
        let listed = listed.collect::<BTreeSet<_>>();
        let new = pending.into_iter().filter(|item| item.untracked);
        items.extend(new.filter(|item| !listed.contains(&item.file)));
        (items, known, more, whole)
    } else {
        let (items, more) = pending.await;
        let nothing = Patch {
            text: String::new(),
            truncated: false,
        };
        (items, BTreeMap::new(), more, nothing)
    };
    items.sort_by_cached_key(|item| files::order(&item.file));
    let mut patches = patch::by_file(&whole);
    let new = |item: &Item| item.untracked || span.is_none();
    let apart = items.iter().filter(|item| {
        let unknown = item.status == Status::Added && !known.contains_key(&item.file);
        new(item) || (on_disk && unknown)
    });
    let apart = apart.map(|item| item.file.as_str()).collect::<Vec<_>>();
    let mut batch = batch(git, &apart, Some(lines)).await;
    let (mut rows, mut total, mut full) = (Vec::new(), 0, false);
    for item in &items {
        let (added, deleted) = count(git, item, on_disk, &known, &batch).await;
        let mut text = None;
        if !full {
            text = patches.remove(&item.file);
            if text.is_none() && new(item) {
                text = batch.patches.remove(&item.file);
            }
            if text.is_none() && (item.untracked || !whole.truncated) {
                text = alone(git, span.filter(|_| !item.untracked), item, lines).await;
            }
        }
        let shown = text.unwrap_or_else(|| patch::empty(&item.file));
        let fits = !full && total + shown.len() <= MOST;
        let shown = if fits {
            total += shown.len();
            shown
        } else {
            full = true;
            patch::empty(&item.file)
        };
        rows.push(json!({"file":item.file,"patch":shown,"additions":added,"deletions":deleted,"status":item.status.name()}));
    }
    if let Some(folder) = more {
        rows.push(json!({"file":folder,"patch":"","additions":0,"deletions":0,"status":"added","more":true}));
    }
    Ok(rows)
}

/// What is not committed, file by file.
pub async fn working(host: &Shared, lines: u32) -> Result<Vec<Value>, Failure> {
    let Some(git) = repository(host) else {
        return Ok(vec![]);
    };
    let head = Span {
        from: "HEAD",
        to: None,
    };
    let span = git.has_commits().await.then_some(head);
    compare(&git, span, false, lines).await
}

/// The patch of one file, unless it is too large or says nothing.
async fn alone(git: &Git, span: Option<Span<'_>>, item: &Item, lines: u32) -> Option<String> {
    if item.file.ends_with('/') {
        return None;
    }
    let most = MOST as u64;
    let patch = match span {
        Some(span) => git.patch(span, &item.file, lines, most).await,
        None => git.patch_new(&item.file, lines, most).await,
    };
    (!patch.truncated && !patch.text.is_empty()).then_some(patch.text)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Creation {
    #[serde(rename = "location[directory]")]
    directory: Option<PathBuf>,
    provider: Option<String>,
}

pub async fn init(
    State(host): State<Shared>,
    Query(query): Query<Creation>,
) -> Result<StatusCode, Failure> {
    let main = host;
    let host = main.at(query.directory.as_deref()).await?;
    let directory = &host.feed.directory;
    let bad = |message, field: &str| {
        let mut bad = failure(StatusCode::BAD_REQUEST, "InvalidRequestError", message);
        bad.1["field"] = field.into();
        bad
    };
    if !directory.is_dir() {
        return Err(bad("Project directory does not exist", "location"));
    }
    let marked = |name| {
        directory
            .ancestors()
            .any(|folder| folder.join(name).exists())
    };
    if [".git", ".hg"].into_iter().any(marked) {
        let message = "Project already has version control";
        let mut conflict = failure(StatusCode::CONFLICT, "ConflictError", message);
        conflict.1["resource"] = json!(directory);
        return Err(conflict);
    }
    if query.provider.is_some_and(|provider| provider != "git") {
        return Err(bad("Unknown VCS provider", "provider"));
    }
    let mut command = git::command(directory);
    let done = command.arg("init").stdout(Stdio::null()).status().await;
    if !done.is_ok_and(|status| status.success()) || files::repository(directory).is_none() {
        let mut failed = refused("VCS initialization failed".into());
        failed.1["service"] = "git".into();
        return Err(failed);
    }
    let changed = json!({"projectID":host.project});
    host.feed.send("worktree.updated", &changed);
    // It is a project of its own from now on, with the folders within it.
    main.renew_all(Some(directory)).await?;
    Ok(StatusCode::NO_CONTENT)
}
