//! More checkouts of a project, to work on several things at once. Behaves as
//! `packages/core/src/worktree.ts` with its Git strategy.
use super::{Failure, Reply, Shared, failure, files, invalid, unavailable, vcs::git};
use arccode_server::worktrees::{Known, Owner};
use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
};

const GIT: &str = "git";

pub fn unknown(project: &str) -> Failure {
    let text = format!("Project not found: {project}");
    let mut missing = failure(StatusCode::NOT_FOUND, "ProjectNotFoundError", &text);
    missing.1["projectID"] = json!(project);
    missing
}

fn refused(message: String) -> Failure {
    let body = json!({"_tag":"WorktreeError","name":"WorktreeError","data":{"message":message,"forceRequired":null}});
    Failure(StatusCode::BAD_REQUEST, body)
}

/// What Git refuses, and whether only force can help.
fn git_refused(message: String, force: bool) -> Failure {
    let mut refused = refused(message);
    refused.1["data"]["forceRequired"] = json!(force);
    refused
}

fn absent(directory: &Path) -> Failure {
    let shown = directory.display();
    refused(format!("Worktree directory unavailable: {shown}"))
}

/// What Git says, or why it refused.
async fn run(directory: &Path, arguments: &[&str]) -> Result<String, String> {
    let mut command = git::command(directory);
    let command = command.args(arguments);
    let command = command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let done = command.output().await.map_err(|error| error.to_string())?;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_owned();
    if done.status.success() {
        return Ok(text(&done.stdout));
    }
    let said = [text(&done.stderr), text(&done.stdout), "Git failed".into()];
    let mut said = said.into_iter().filter(|text| !text.is_empty());
    Err(said.next().unwrap_or_default())
}

fn real(directory: &Path) -> Option<PathBuf> {
    let real = directory.canonicalize().ok()?;
    real.is_dir().then_some(real)
}

/// The project, for a profile where folders can be opened.
pub async fn owner(host: &Shared, project: &str) -> Result<Owner, Failure> {
    if host.places.open.is_none() {
        return Err(invalid());
    }
    let key = project.to_owned();
    let found = host.read(move |db| db.project_owner(&key).map_err(|_| unavailable()));
    found.await?.ok_or_else(|| unknown(project))
}

async fn known(host: &Shared, project: &str) -> Result<Vec<Known>, Failure> {
    let key = project.to_owned();
    host.read(move |db| db.worktrees(&key).map_err(|_| unavailable()))
        .await
}

fn changed(host: &Shared, project: &str) {
    let body = json!({"projectID":project});
    host.feed.send("worktree.updated", &body);
}

async fn forget(host: &Shared, project: &str, directory: &Path) -> Result<(), Failure> {
    let (key, folder) = (project.to_owned(), directory.to_owned());
    let gone = host.persist(move |db| db.drop_worktree(&key, &folder).map_err(|_| unavailable()));
    if gone.await? {
        changed(host, project);
    }
    host.leave(directory);
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selected {
    #[serde(rename = "projectID")]
    project: String,
}

pub async fn list(State(host): State<Shared>, Query(wanted): Query<Selected>) -> Reply {
    owner(&host, &wanted.project).await?;
    let known = known(&host, &wanted.project).await?;
    let known = known.iter().map(Known::public);
    Ok(Json(known.collect()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    #[serde(rename = "projectID")]
    project: String,
    from: Option<PathBuf>,
    branch: Option<String>,
    directory: Option<PathBuf>,
    name: Option<String>,
}

impl Wanted {
    /// Of what is committed in the main checkout, with a name made up.
    pub fn of(project: String) -> Self {
        Self {
            project,
            from: None,
            branch: None,
            directory: None,
            name: None,
        }
    }
}

pub async fn create(State(host): State<Shared>, Json(wanted): Json<Wanted>) -> Reply {
    let project = wanted.project.clone();
    let row = owner(&host, &project).await?;
    let paths = [&wanted.from, &wanted.directory];
    let branch = wanted.branch.as_deref().map(str::trim);
    if paths.into_iter().flatten().any(|path| !path.is_absolute()) || branch == Some("") {
        return Err(invalid());
    }
    let branch = branch.unwrap_or("HEAD").to_owned();
    // A checkout half made because a client left would be in nobody's list.
    let work = async move {
        let source = wanted.from.unwrap_or_else(|| row.worktree.clone());
        let source = real(&source).ok_or_else(|| absent(&source))?;
        let known = known(&host, &project).await?;
        if !known.iter().any(|item| item.directory == source) {
            return Err(refused(format!(
                "Cannot create a worktree from {}: it is not a checkout of this project that supports worktrees, such as a git repository",
                source.display()
            )));
        }
        let folder = match wanted.directory {
            Some(folder) => folder,
            None => {
                let opener = host.places.open.as_ref().ok_or_else(invalid)?;
                let short = project.chars().take(6).collect::<String>();
                opener.folders.join("worktree").join(short)
            }
        };
        std::fs::create_dir_all(&folder).map_err(|error| refused(error.to_string()))?;
        let name = match wanted.name {
            Some(name) => name,
            None => slug()?,
        };
        let names = (1..=10).map(|number| match number {
            1 => name.clone(),
            number => format!("{name}-{number}"),
        });
        let mut free = names.map(|name| files::clean(&folder.join(name)));
        let directory = free.find(|path| !path.exists()).ok_or_else(|| {
            let last = folder.join(format!("{name}-10"));
            refused(format!(
                "Worktree destination already exists: {}",
                last.display()
            ))
        })?;
        let shown = directory.to_string_lossy();
        let asked = ["worktree", "add", "--detach", "--", &shown, &branch];
        run(&source, &asked)
            .await
            .map_err(|said| git_refused(said, false))?;
        let made = real(&directory).ok_or_else(|| absent(&directory))?;
        let (key, item) = (
            project.clone(),
            Known {
                directory: made.clone(),
                strategy: Some(GIT.into()),
            },
        );
        host.persist(move |db| db.add_worktree(&key, &item).map_err(|_| unavailable()))
            .await?;
        changed(&host, &project);
        if let Some(script) = &row.start {
            let mut command = git::tool("bash", &made);
            let command = command
                .args(["-lc", script])
                .env("OPENCODE_WORKTREE_BASE", &source)
                .env("OPENCODE_WORKTREE_PATH", &made)
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            let failed = match command.output().await {
                Ok(done) if done.status.success() => None,
                Ok(done) => {
                    let said = String::from_utf8_lossy(&done.stderr).trim().to_owned();
                    let code = done.status.code().unwrap_or(-1);
                    let code = format!("The project's setup script failed with exit code {code}");
                    Some(if said.is_empty() {
                        code
                    } else {
                        format!("{code}: {said}")
                    })
                }
                Err(error) => Some(error.to_string()),
            };
            if let Some(reason) = failed {
                let shown = made.to_string_lossy();
                let asked = ["worktree", "remove", "--force", &shown];
                let _ = run(&source, &asked).await;
                forget(&host, &project, &made).await?;
                return Err(refused(reason));
            }
        }
        Ok(Json(json!({"directory":made})))
    };
    tokio::spawn(work).await.map_err(|_| unavailable())?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Removed {
    #[serde(rename = "projectID")]
    project: String,
    directory: PathBuf,
    force: bool,
}

pub async fn remove(
    State(host): State<Shared>,
    Json(wanted): Json<Removed>,
) -> Result<StatusCode, Failure> {
    let row = owner(&host, &wanted.project).await?;
    let work = async move {
        let directory = real(&wanted.directory).ok_or_else(|| absent(&wanted.directory))?;
        let known = known(&host, &wanted.project).await?;
        let own = known.iter().find(|item| item.directory == directory);
        let shown = directory.display();
        // The main checkouts are the user's own.
        let strategy = own.and_then(|item| item.strategy.as_deref());
        let strategy =
            strategy.ok_or_else(|| refused(format!("Invalid worktree directory: {shown}")))?;
        if strategy != GIT {
            return Err(refused(format!(
                "Worktree strategy unavailable: {strategy}"
            )));
        }
        let asked = ["rev-parse", "--git-common-dir"];
        let common = match files::repository(&directory) {
            Some(_) if row.worktree.is_dir() => run(&directory, &asked).await.ok(),
            _ => None,
        };
        if let Some(common) = common {
            let path = directory.to_string_lossy();
            let mut asked = vec!["worktree", "remove"];
            asked.extend(wanted.force.then_some("--force"));
            asked.push(&path);
            run(&directory.join(common), &asked).await.map_err(|said| {
                let kept = ["contains modified or untracked files", "is dirty"];
                let force = kept.iter().any(|reason| said.contains(reason));
                git_refused(said, force)
            })?;
        } else if wanted.force {
            // Without its repository Git can neither check it nor remove it.
            let done = std::fs::remove_dir_all(&directory);
            done.map_err(|error| refused(error.to_string()))?;
        } else {
            return Err(git_refused(
                format!("Cannot check {shown} for changes because its repository is missing"),
                true,
            ));
        }
        forget(&host, &wanted.project, &directory).await?;
        Ok(StatusCode::NO_CONTENT)
    };
    tokio::spawn(work).await.map_err(|_| unavailable())?
}

/// Looks for checkouts made or removed by other means.
pub async fn refresh(
    State(host): State<Shared>,
    Json(wanted): Json<Selected>,
) -> Result<StatusCode, Failure> {
    let row = owner(&host, &wanted.project).await?;
    let known = known(&host, &wanted.project).await?;
    let (left, gone) = known
        .into_iter()
        .partition::<Vec<_>, _>(|item| item.directory.is_dir());
    let mut roots = vec![row.worktree];
    for item in left {
        if item.strategy.is_none() && !roots.contains(&item.directory) {
            roots.push(item.directory);
        }
    }
    let mut found = BTreeMap::new();
    for root in roots
        .iter()
        .filter(|root| files::repository(root).is_some())
    {
        let listed = match run(root, &["worktree", "list", "--porcelain"]).await {
            Ok(listed) => listed,
            Err(reason) => {
                eprintln!(
                    "ArcCode could not list the worktrees of {}: {reason}",
                    root.display()
                );
                continue;
            }
        };
        let lines = listed.lines();
        let folders = lines.filter_map(|line| line.strip_prefix("worktree "));
        for (at, folder) in folders.enumerate() {
            if let Some(directory) = real(&root.join(folder.trim())) {
                // The first one listed is the main one.
                let strategy = (at > 0).then(|| GIT.to_owned());
                found.entry(directory).or_insert(strategy);
            }
        }
    }
    let found = found.into_iter().map(|(directory, strategy)| Known {
        directory,
        strategy,
    });
    let (key, found) = (wanted.project.clone(), found.collect::<Vec<_>>());
    let gone = gone.into_iter().map(|item| item.directory);
    let gone = gone.collect::<Vec<_>>();
    let synced = host.persist(move |db| {
        db.sync_worktrees(&key, &found, &gone)
            .map_err(|_| unavailable())
    });
    if synced.await? {
        changed(&host, &wanted.project);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// A name for people, such as `quiet-river`.
fn slug() -> Result<String, Failure> {
    const FIRST: [&str; 29] = [
        "brave", "calm", "clever", "cosmic", "crisp", "curious", "eager", "gentle", "glowing",
        "happy", "hidden", "jolly", "kind", "lucky", "mighty", "misty", "neon", "nimble",
        "playful", "proud", "quick", "quiet", "shiny", "silent", "stellar", "sunny", "swift",
        "tidy", "witty",
    ];
    const SECOND: [&str; 31] = [
        "cabin", "cactus", "canyon", "circuit", "comet", "eagle", "engine", "falcon", "forest",
        "garden", "harbor", "island", "knight", "lagoon", "meadow", "moon", "mountain", "nebula",
        "orchid", "otter", "panda", "pixel", "planet", "river", "rocket", "sailor", "squid",
        "star", "tiger", "wizard", "wolf",
    ];
    let mut bytes = [0; 2];
    getrandom::fill(&mut bytes).map_err(|_| unavailable())?;
    let [first, second] = bytes.map(usize::from);
    let (first, second) = (FIRST[first % FIRST.len()], SECOND[second % SECOND.len()]);
    Ok(format!("{first}-{second}"))
}
