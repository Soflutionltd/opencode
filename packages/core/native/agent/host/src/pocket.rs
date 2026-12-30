//! What the app on a phone does with a project, by its id: a phone names no folder of this computer.
use super::{
    Failure, Reply, Shared, failure, files, guidance, invalid, moves, read, service, skills,
    terminal, unavailable, vcs, worktrees,
};
use arccode_settings::store::{self, Choice};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Component, Path as Folder, PathBuf};

/// The most a phone is given of a file.
const MOST: u64 = 256 * 1024;

/// The main folder of a project.
async fn folder(host: &Shared, project: &str) -> Result<PathBuf, Failure> {
    Ok(worktrees::owner(host, project).await?.worktree)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    path: Option<String>,
}

fn absent(path: &str) -> Failure {
    let text = format!("Not found: {path}");
    failure(StatusCode::NOT_FOUND, "FileNotFoundError", &text)
}

/// What a folder of the project holds, or the text of a file. Nothing outside the project, even by a
/// link.
pub async fn files(
    State(host): State<Shared>,
    Path(project): Path<String>,
    Query(place): Query<Place>,
) -> Reply {
    let root = folder(&host, &project).await?;
    let path = place.path.unwrap_or_default();
    let plain = |own| matches!(own, Component::Normal(name) if name != ".git");
    if path.contains('\0') || !Folder::new(&path).components().all(plain) {
        return Err(absent(&path));
    }
    let shown = path.clone();
    let work = tokio::task::spawn_blocking(move || open(&root, &path));
    let found = work.await.map_err(|_| unavailable())?;
    let data = found.map_err(|_| absent(&shown))?;
    Ok(Json(json!({"data":data})))
}

fn open(root: &Folder, path: &str) -> std::io::Result<Value> {
    use std::io::Read;
    let root = root.canonicalize()?;
    let target = root.join(path).canonicalize()?;
    if !target.starts_with(&root) {
        return Err(std::io::ErrorKind::NotFound.into());
    }
    if target.is_dir() {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&target)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if (kind.is_dir() || kind.is_file()) && name != ".git" && name != ".DS_Store" {
                entries.push((kind.is_file(), name));
            }
        }
        entries.sort_by_cached_key(|(file, name)| (*file, files::order(name)));
        let entries = entries.into_iter();
        let entries = entries.map(|(file, name)| json!({"name":name,"folder":!file}));
        return Ok(json!({"entries":entries.collect::<Vec<_>>()}));
    }
    // A pipe would wait.
    if !target.is_file() {
        return Err(std::io::ErrorKind::NotFound.into());
    }
    let size = target.metadata()?.len();
    let mut bytes = Vec::new();
    std::fs::File::open(&target)?
        .take(MOST)
        .read_to_end(&mut bytes)?;
    // The end of a long file may fall within a letter.
    let cut = size > bytes.len() as u64;
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => Some(text),
        Err(error) if cut && error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()
        }
        Err(_) => None,
    };
    let text = text.filter(|text| !text.contains('\0'));
    Ok(json!({"text":text,"size":size,"cut":cut}))
}

/// The branch the project is on.
pub async fn branch(State(host): State<Shared>, Path(project): Path<String>) -> Reply {
    let root = folder(&host, &project).await?;
    let scope = Query(terminal::Scope::at(root));
    let found = vcs::info(State(host), scope).await?;
    let git = found["data"]["provider"] == "git";
    Ok(Json(
        json!({"data":{"git":git,"branch":found["data"]["branch"]["current"]}}),
    ))
}

/// A copy of the project to work apart, in the folder ArcCode keeps them in.
pub async fn copy(State(host): State<Shared>, Path(project): Path<String>) -> Reply {
    worktrees::create(State(host), Json(worktrees::Wanted::of(project))).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Home {
    #[serde(rename = "projectID")]
    project: String,
}

/// Puts a conversation in a project.
pub async fn rehome(
    State(host): State<Shared>,
    sid: Path<String>,
    Json(home): Json<Home>,
) -> Result<StatusCode, Failure> {
    let root = folder(&host, &home.project).await?;
    moves::ask(State(host), sid, Json(moves::Destination::of(&root))).await
}

/// Has a conversation ask before every action. A phone cannot make it ask less.
pub async fn guard(
    State(host): State<Shared>,
    Path(sid): Path<String>,
) -> Result<StatusCode, Failure> {
    let plain = |own: u8| own.is_ascii_alphanumeric() || matches!(own, b'_' | b'-');
    if !sid.starts_with("ses_") || !sid.bytes().all(plain) {
        return Err(invalid());
    }
    let owner = sid.clone();
    let known = host.read(move |db| db.session_home(&owner).map_err(|_| unavailable()));
    if known.await?.is_none() {
        return Err(read::missing(&sid));
    }
    let own = host.owner(&sid).await?;
    let control = own.access.control().ok_or_else(invalid)?.to_owned();
    let work = tokio::task::spawn_blocking(move || {
        let file = control.join("approvals").join(format!("{sid}.json"));
        let mut choice = store::choice(&control, &sid)?.unwrap_or_else(Choice::standard);
        choice.revision = Some(choice.revision.unwrap_or_default() + 1);
        choice.mode = "ask".into();
        let text = json!({"revision":choice.revision,"mode":choice.mode,"rules":choice.rules});
        service::replace(&file, &text.to_string())
    });
    let done = work.await.map_err(|_| unavailable())?;
    done.map_err(|_| unavailable())?;
    Ok(StatusCode::NO_CONTENT)
}

/// What the settings of the app show of this computer. They only change here.
pub async fn setup(State(host): State<Shared>) -> Reply {
    let host = host.at(None).await?;
    let skills = skills::all(&host).await?;
    let skills = skills
        .iter()
        .map(|own| json!({"name":own.name,"about":own.about}));
    let servers = host.mcp.as_ref().map(|own| own.shown());
    let servers = servers.unwrap_or_default().into_iter().map(|own| {
        // Why one failed can name files and addresses.
        json!({"name":own["name"],"title":own["title"],"status":own["status"]["status"]})
    });
    let root = host.tools.clone();
    let setup = host.clone();
    let rules = tokio::task::spawn_blocking(move || {
        root.map(|root| guidance::rules(&root, &setup.setup.instructions))
    });
    let rules = rules.await.map_err(|_| unavailable())?.unwrap_or_default();
    let home = std::env::home_dir().unwrap_or_default();
    let rules = rules.into_iter().map(|own| {
        let path = Folder::new(own["path"].as_str().unwrap_or_default());
        let short = path
            .strip_prefix(&home)
            .map(|rest| format!("~/{}", rest.display()));
        let name = short.unwrap_or_else(|_| path.display().to_string());
        json!({"name":name,"text":own["content"]})
    });
    Ok(Json(json!({"data":{"access":Choice::standard().mode,
        "rules":rules.collect::<Vec<_>>(),"servers":servers.collect::<Vec<_>>(),
        "skills":skills.collect::<Vec<_>>()}})))
}
