//! Brings what was done in another checkout of a project to its main one, as changes to commit there.
use super::{Git, repository};
use crate::{
    Failure, Reply, Shared, failure, invalid,
    terminal::{Scope, reply},
    unavailable,
};
use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// What a checkout holds that the main one did not have when they parted.
struct Work {
    main: Git,
    /// The commit they share.
    base: String,
    /// Its files as they are now, as a tree of Git.
    tree: String,
    files: Vec<String>,
    patch: Vec<u8>,
}

async fn main_checkout(git: &Git) -> Option<Git> {
    let text = git.told(&["worktree", "list", "--porcelain"]).await?;
    let first = text.split("\n\n").next()?;
    if first.lines().any(|line| line == "bare") {
        return None;
    }
    let root = PathBuf::from(first.lines().next()?.strip_prefix("worktree ")?);
    let same = root.canonicalize().ok()? == git.root.canonicalize().ok()?;
    (!same).then(|| Git {
        directory: root.clone(),
        root,
        index: None,
    })
}

/// The files of a checkout as a tree, without touching what it has ready to commit.
async fn tree(git: &Git) -> Result<String, Failure> {
    let folder = tempfile::tempdir().map_err(|_| unavailable())?;
    let index = folder.path().join("index");
    let own = git.told(&["rev-parse", "--git-path", "index"]).await;
    let own = own.ok_or_else(unavailable)?;
    // The copy knows which files did not change, so that they are not all read.
    if std::fs::copy(git.root.join(own.trim()), &index).is_err() && index.exists() {
        return Err(unavailable());
    }
    let beside = Git {
        directory: git.root.clone(),
        root: git.root.clone(),
        index: Some(index),
    };
    if !beside.done(&["add", "--all"]).await {
        return Err(unavailable());
    }
    let tree = beside.told(&["write-tree"]).await;
    Ok(tree.ok_or_else(unavailable)?.trim().to_owned())
}

/// The change from a commit to a tree, whole and to the last byte.
async fn patch(git: &Git, base: &str, tree: &str) -> Result<Vec<u8>, Failure> {
    let folder = tempfile::tempdir().map_err(|_| unavailable())?;
    let file = folder.path().join("patch");
    let output = format!("--output={}", file.display());
    let form = [
        "diff",
        "--binary",
        "--full-index",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--no-color",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        &output,
        base,
        tree,
    ];
    if !git.done(&form).await {
        return Err(unavailable());
    }
    std::fs::read(&file).map_err(|_| unavailable())
}

async fn read(git: &Git) -> Result<Option<Work>, Failure> {
    let Some(main) = main_checkout(git).await else {
        return Ok(None);
    };
    let Some(head) = main.named_commit("HEAD").await else {
        return Ok(None);
    };
    let Some(base) = git.fork_point(&head).await else {
        return Ok(None);
    };
    let tree = tree(git).await?;
    let names = ["diff", "--name-only", "--no-renames", "-z", &base, &tree];
    let names = git.told(&names).await.unwrap_or_default();
    let names = names.split('\0').filter(|name| !name.is_empty());
    let files = names.map(str::to_owned).collect();
    let patch = patch(git, &base, &tree).await?;
    Ok(Some(Work {
        main,
        base,
        tree,
        files,
        patch,
    }))
}

/// Nothing is written when a part does not fit.
async fn apply(git: &Git, patch: &[u8], how: &[&str]) -> Result<bool, Failure> {
    let folder = tempfile::tempdir().map_err(|_| unavailable())?;
    let file = folder.path().join("change");
    std::fs::write(&file, patch).map_err(|_| unavailable())?;
    let name = file.to_string_lossy();
    let form = ["apply", "--whitespace=nowarn"];
    Ok(git.done(&[&form, how, &[&name]].concat()).await)
}

/// Nothing in the main checkout, where there is nothing to bring.
pub async fn state(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    let work = match repository(&host) {
        Some(git) => read(&git).await?,
        None => None,
    };
    let Some(work) = work.filter(|work| !work.files.is_empty()) else {
        return reply(&host, Value::Null);
    };
    let there = apply(&work.main, &work.patch, &["--check", "--reverse"]).await?;
    let fits = there || apply(&work.main, &work.patch, &["--check"]).await?;
    let state = match (there, fits) {
        (true, _) => "there",
        (_, true) => "ready",
        _ => "conflict",
    };
    reply(
        &host,
        json!({"directory":work.main.root,"files":work.files,"state":state}),
    )
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub enum Order {
    Bring,
    /// Takes back what `bring` answered with, while the files are as it left them.
    Return {
        base: String,
        tree: String,
    },
}

fn conflict(text: &str) -> Failure {
    failure(StatusCode::CONFLICT, "ConflictError", text)
}

fn named(object: &str) -> bool {
    matches!(object.len(), 40 | 64) && object.bytes().all(|own| own.is_ascii_hexdigit())
}

pub async fn act(
    State(host): State<Shared>,
    Query(scope): Query<Scope>,
    Json(order): Json<Order>,
) -> Reply {
    host.live()?;
    let host = scope.select(&host).await?;
    let git = repository(&host).ok_or_else(invalid)?;
    let told = match order {
        Order::Bring => {
            let work = read(&git).await?.ok_or_else(invalid)?;
            if work.files.is_empty() {
                return Err(conflict("There is nothing to bring to the project."));
            }
            if !apply(&work.main, &work.patch, &[]).await? {
                return Err(conflict(
                    "The project changed in the same places. Nothing was brought. Ask the conversation to bring the latest state of the project here first.",
                ));
            }
            written(&host, &work.main.root);
            json!({"base":work.base,"tree":work.tree,"files":work.files.len()})
        }
        Order::Return { base, tree } => {
            if !named(&base) || !named(&tree) {
                return Err(invalid());
            }
            let main = main_checkout(&git).await.ok_or_else(invalid)?;
            let patch = patch(&git, &base, &tree).await?;
            if !apply(&main, &patch, &["--reverse"]).await? {
                return Err(conflict(
                    "The project changed since. Nothing was taken back.",
                ));
            }
            written(&host, &main.root);
            Value::Null
        }
    };
    reply(&host, told)
}

/// Clients read the changes of both checkouts again.
fn written(host: &Shared, root: &Path) {
    let changed = json!({"file":root,"event":"change"});
    host.feed.send("filesystem.changed", &changed);
}
