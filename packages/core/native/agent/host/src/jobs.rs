//! What runs in the background for a conversation: its commands, and the conversations it started.
//! They leave the list when they end, as their result is then a message.
use super::{Failure, Reply, Shared, failure, read, unavailable};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Shell,
    Subagent,
    Image,
    Video,
    Codemode,
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Status {
    Running,
    Completed,
    Error,
    Cancelled,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filter {
    #[serde(rename = "sessionID")]
    session: Option<String>,
    kind: Option<Kind>,
    status: Option<Status>,
    #[serde(default)]
    descendants: bool,
}

/// Tells clients that a job began or ended.
pub fn tell(host: &Shared, mut job: Value, status: &str) {
    job["status"] = json!(status);
    if status != "running" {
        job["time"]["completed"] = json!(super::shell::now());
    }
    host.feed
        .send("experimental.job.updated", &json!({"info":job}));
}

/// The work of a conversation another one started.
pub async fn of(host: &Shared, sid: &str) -> Result<Option<Value>, Failure> {
    let sid = sid.to_owned();
    host.persist(move |db| db.job(&sid).map_err(|_| unavailable()))
        .await
}

pub async fn list(State(host): State<Shared>, Query(filter): Query<Filter>) -> Reply {
    let working = host.live()?.lock().await.working();
    let (session, below) = (filter.session.clone(), filter.descendants);
    let (family, subagents) = host
        .read(move |db| {
            let family = match &session {
                None => None,
                Some(sid) => {
                    read::require_session(db, sid)?;
                    let family = db.family(sid).map_err(|_| unavailable())?;
                    let reach = if below { family.len() } else { 1 };
                    let family = family.into_iter().take(reach).map(|kin| kin.id);
                    Some(family.collect::<Vec<_>>())
                }
            };
            let jobs = working.iter().map(|sid| db.job(sid));
            let jobs = jobs.collect::<Result<Vec<_>, _>>();
            Ok((family, jobs.map_err(|_| unavailable())?))
        })
        .await?;
    let mut hosts = host.others();
    hosts.push(host.clone());
    let commands = hosts.iter().flat_map(|host| host.shells.jobs());
    let mut jobs = commands
        .chain(subagents.into_iter().flatten())
        .chain(host.works.jobs())
        .filter(|job| {
            let owner = job["sessionID"].as_str();
            family
                .as_ref()
                .is_none_or(|family| family.iter().any(|sid| Some(sid.as_str()) == owner))
        })
        .filter(|job| {
            let kind = match filter.kind {
                None => return true,
                Some(Kind::Shell) => "shell",
                Some(Kind::Subagent) => "subagent",
                Some(Kind::Image) => "image",
                Some(Kind::Video) => "video",
                Some(Kind::Codemode) => return false,
            };
            job["kind"] == kind
        })
        .collect::<Vec<_>>();
    if filter
        .status
        .is_some_and(|status| status != Status::Running)
    {
        jobs.clear();
    }
    jobs.sort_by_key(|job| job["time"]["started"].as_i64());
    Ok(Json(json!({"data":jobs})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct How {
    /// The caller says so itself.
    #[serde(default)]
    quiet: bool,
}

/// Stops a job. Nothing happens to one that ended.
pub async fn cancel(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Query(how): Query<How>,
) -> Result<StatusCode, Failure> {
    let live = host.live()?;
    let mut hosts = host.others();
    hosts.push(host.clone());
    let stopped = hosts.iter().any(|host| host.shells.cancel(&key, how.quiet));
    let stopped = stopped || host.works.cancel(&key, how.quiet);
    if !stopped && of(&host, &key).await?.is_some() {
        live.lock().await.cut(&key, how.quiet);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// What clients may adapt to. Those this service cannot do are off.
pub async fn flags(
    State(host): State<Shared>,
    Query(scope): Query<super::terminal::Scope>,
) -> Reply {
    let host = scope.select(&host).await?;
    let flags = &host.setup.flags;
    Ok(Json(
        json!({"location":{"directory":host.feed.directory},"data":{
        "full_codemode":false,
        "mcp_apps":false,
        "sidebar_multi_select":flags.sidebar_multi_select.unwrap_or(false),
        "no_project":flags.no_project.unwrap_or(true)}}),
    ))
}

/// The plan and budgets of an OpenCode Console account, which this service does not connect.
pub async fn limits(
    State(host): State<Shared>,
    Query(scope): Query<super::terminal::Scope>,
) -> Reply {
    let host = scope.select(&host).await?;
    Ok(Json(
        json!({"location":{"directory":host.feed.directory},"data":null}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    #[serde(rename = "location[directory]")]
    directory: Option<std::path::PathBuf>,
    /// The chat is not kept.
    #[serde(default)]
    passing: bool,
    #[serde(default)]
    code: bool,
}

/// A folder of its own for a conversation without a project.
pub async fn scratch(
    State(host): State<Shared>,
    Query(asked): Query<Place>,
    phone: Option<axum::Extension<super::phones::Device>>,
) -> Reply {
    let place = host.at(asked.directory.as_deref()).await?;
    let opener = host.places.open.as_ref();
    let opener = opener.filter(|_| place.setup.flags.no_project != Some(false));
    let opener = opener.ok_or_else(|| {
        failure(
            StatusCode::FORBIDDEN,
            "ForbiddenError",
            "No project is disabled",
        )
    })?;
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| unavailable())?;
    // A random UUID, which is how its project is recognized.
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let text = format!("{:032x}", u128::from_be_bytes(bytes));
    let parts = [
        &text[..8],
        &text[8..12],
        &text[12..16],
        &text[16..20],
        &text[20..],
    ];
    let group = if asked.passing {
        super::passing::FOLDER
    } else if asked.code {
        "scratch-code"
    } else {
        "scratch"
    };
    let directory = opener.folders.join(group).join(parts.join("-"));
    let mut builder = std::fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    let made = builder.recursive(true).create(&directory);
    made.map_err(|error| {
        let text = error.to_string();
        let mut failed = failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "ServiceUnavailableError",
            &text,
        );
        failed.1["service"] = json!("location");
        failed
    })?;
    if asked.passing
        && let Some(axum::Extension(device)) = phone
    {
        super::locked(&host.phones.temporary).insert(directory.clone(), device.0);
    }
    Ok(Json(json!({"directory":directory})))
}

/// The shells of this computer.
pub async fn shells() -> Json<Value> {
    let listed = std::fs::read_to_string("/etc/shells").unwrap_or_default();
    let mut known = Vec::new();
    let lines = listed.lines();
    let mut lines = lines
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .collect::<Vec<_>>();
    if listed.is_empty() {
        lines = vec!["/bin/bash", "/bin/zsh", "/bin/sh"];
    }
    let places = std::env::var_os("PATH").unwrap_or_default();
    for path in lines {
        let file = std::path::Path::new(path);
        let same = |shell: &Value| shell["path"] == path;
        if !file.is_absolute() || !file.is_file() || known.iter().any(same) {
            continue;
        }
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let name = name.to_lowercase();
        let found = std::env::split_paths(&places).any(|folder| folder.join(&name).is_file());
        known.push(json!({"path":path,"name":if found {&name} else {path},
            "acceptable":!matches!(name.as_str(), "fish" | "nu")}));
    }
    Json(known.into())
}
