use crate::{Failure, Reply, Shared, failure, invalid, unavailable};
use arccode_server::{
    Store,
    catalog::{Anchor, Direction, Filter},
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

pub fn cursor<T: Serialize>(value: &T) -> Result<String, Failure> {
    Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(value).map_err(|_| unavailable())?))
}
pub fn decode<T: DeserializeOwned>(value: &str) -> Result<T, Failure> {
    if value.len() <= 16384
        && let Ok(raw) = URL_SAFE_NO_PAD.decode(value)
        && let Ok(decoded) = serde_json::from_slice(&raw)
    {
        return Ok(decoded);
    }
    Err(bad_cursor())
}
pub(super) fn bad_cursor() -> Failure {
    failure(
        StatusCode::BAD_REQUEST,
        "InvalidCursorError",
        "Invalid cursor",
    )
}

pub(super) fn compact(mut value: Value) -> Value {
    if let Some(fields) = value.as_object_mut() {
        fields.retain(|_, v| !v.is_null());
    }
    value
}
pub(super) fn project(row: Value) -> Value {
    let icon = compact(
        json!({"url":row["icon_url"],"override":row["icon_url_override"],"color":row["icon_color"]}),
    );
    compact(json!({
        "id":row["id"],"canonical":row["worktree"],"vcs":row["vcs"],"name":row["name"],
        "icon":(icon!=json!({})).then_some(icon),"commands":row["commands"],"sandboxes":row["sandboxes"],
        "time":compact(json!({"created":row["time_created"],"updated":row["time_updated"],"active":row["time_active"],"archived":row["time_archived"]}))
    }))
}
#[derive(Deserialize)]
pub struct Projects {
    archived: Option<bool>,
}
pub async fn projects(State(host): State<Shared>, Query(query): Query<Projects>) -> Reply {
    host.read(move |db| {
        let rows = db
            .projects(query.archived.unwrap_or(false))
            .map_err(|_| unavailable())?;
        Ok(Json(Value::Array(rows.into_iter().map(project).collect())))
    })
    .await
}

pub(super) fn session_info(mut row: Value) -> Value {
    let mut metadata = row["metadata"].take();
    if let Some(fields) = metadata.as_object_mut()
        && fields.remove("$opencode_experimental_cwd").is_some()
        && fields.is_empty()
    {
        metadata = Value::Null;
    }
    let mut revert = row["revert"].take();
    if let Some(fields) = revert.as_object_mut() {
        fields.remove("diff");
        if let Some(files) = fields.get_mut("files").and_then(Value::as_array_mut) {
            for file in files {
                if let Some(path) = file.as_object_mut().and_then(|item| item.remove("path"))
                    && file["file"].is_null()
                {
                    file["file"] = path;
                }
            }
        }
    }
    let model = &row["model"];
    compact(json!({
        "id":row["id"],"parentID":row["parent_id"],"projectID":row["project_id"],"agent":row["agent"],
        "fork":(!row["fork_session_id"].is_null() && !row["fork_boundary"].is_null()).then(||json!({"sessionID":row["fork_session_id"],"boundary":row["fork_boundary"]})),
        "model":model.is_object().then(||json!({"id":model["id"],"providerID":model["providerID"],"variant":model["variant"].as_str().unwrap_or("default")})),
        "title":row["title"],"subpath":row["path"].as_str().filter(|s|!s.is_empty()),"location":compact(json!({"directory":row["directory"],"workspaceID":row["workspace_id"]})),
        "metadata":metadata,"cost":row["cost"],"permissions":row["permission"],"outcome":row["idle_outcome"],"revert":revert,
        "tokens":{"input":row["tokens_input"],"output":row["tokens_output"],"reasoning":row["tokens_reasoning"],
            "cache":{"read":row["tokens_cache_read"],"write":row["tokens_cache_write"]}},
        "time":compact(json!({"created":row["time_created"],"updated":row["time_updated"],"busy":row["time_busy"],"idle":row["time_idle"],"viewed":row["time_viewed"],"archived":row["time_archived"]}))
    }))
}

pub(super) fn missing(id: &str) -> Failure {
    Failure(
        StatusCode::NOT_FOUND,
        json!({"_tag":"SessionNotFoundError","sessionID":id,"message":format!("Session not found: {id}")}),
    )
}

pub fn require_session(db: &Store, id: &str) -> Result<(), Failure> {
    if !id.starts_with("ses") {
        return Err(invalid());
    }
    if !db.session_exists(id).map_err(|_| unavailable())? {
        return Err(missing(id));
    }
    Ok(())
}

pub async fn session(State(host): State<Shared>, Path(id): Path<String>) -> Reply {
    if !id.starts_with("ses") {
        return Err(invalid());
    }
    host.read(move |db| {
        let row = db
            .session(&id)
            .map_err(|_| unavailable())?
            .ok_or_else(|| missing(&id))?;
        Ok(Json(json!({"data":session_info(row)})))
    })
    .await
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Order {
    Asc,
    Desc,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Archived {
    True,
    False,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finished {
    before: i64,
}

/// The conversations that can be put away: a client leaves those it pinned or shows.
pub async fn finished(State(host): State<Shared>, Query(query): Query<Finished>) -> Reply {
    let found = host.read(move |db| db.finished(query.before).map_err(|_| unavailable()));
    Ok(Json(json!({"data":found.await?})))
}

// The protocol encodes archived and a root parent as strings even inside a cursor.
#[derive(Serialize, Deserialize)]
pub struct List {
    #[serde(skip_serializing)]
    cursor: Option<String>,
    #[serde(skip_serializing)]
    limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    order: Option<Order>,
    #[serde(skip_serializing_if = "Option::is_none")]
    search: Option<String>,
    #[serde(rename = "parentID", skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    archived: Option<Archived>,
    #[serde(skip_serializing_if = "Option::is_none")]
    directory: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subpath: Option<String>,
}

#[derive(Deserialize)]
struct Continuation {
    anchor: Anchor,
    #[serde(flatten)]
    list: List,
}

fn anchor(list: &List, row: &Value, direction: Direction) -> Result<String, Failure> {
    let mut payload = serde_json::to_value(list).map_err(|_| unavailable())?;
    payload["anchor"] = json!({"id":row["id"],"time":row["time_updated"],"direction":direction});
    cursor(&payload)
}

fn invalid_parent(list: &List) -> bool {
    list.parent
        .as_ref()
        .is_some_and(|p| p != "null" && !p.starts_with("ses"))
}

pub async fn sessions(State(host): State<Shared>, Query(query): Query<List>) -> Reply {
    let limit = query.limit.unwrap_or(50);
    if limit == 0 || invalid_parent(&query) {
        return Err(invalid());
    }
    let (list, start) = if let Some(token) = &query.cursor {
        let next = decode::<Continuation>(token)?;
        if !next.anchor.id.starts_with("ses") || invalid_parent(&next.list) {
            return Err(bad_cursor());
        }
        (next.list, Some(next.anchor))
    } else {
        (query, None)
    };
    if list.directory.is_some() && list.project.is_some()
        || list.subpath.is_some() && list.project.is_none()
        || list
            .directory
            .as_ref()
            .is_some_and(|s| !std::path::Path::new(s).is_absolute())
        || list.subpath.as_ref().is_some_and(|s| {
            std::path::Path::new(s).is_absolute() || s.split('/').any(|part| part == "..")
        })
        || list.search.as_ref().is_some_and(|s| s.len() > 4096)
    {
        return Err(invalid());
    }
    let filter = Filter {
        limit: Some(i64::from(limit)),
        anchor: start,
        ascending: matches!(list.order, Some(Order::Asc)),
        roots: list.parent.as_deref() == Some("null"),
        parent: list.parent.clone().filter(|s| s != "null"),
        archived: list.archived.map(|a| matches!(a, Archived::True)),
        project: list.project.clone(),
        directory: list.directory.clone(),
        subpath: list.subpath.clone(),
        search: list.search.clone(),
        ..Default::default()
    };
    host.read(move |db| {
        let rows = db.sessions(&filter).map_err(|_| unavailable())?;
        let mut page = json!({});
        if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
            page["previous"] = anchor(&list, first, Direction::Previous)?.into();
            page["next"] = anchor(&list, last, Direction::Next)?.into();
        }
        Ok(crate::page_response(
            rows.into_iter().map(session_info).collect(),
            page,
        ))
    })
    .await
}

#[derive(Deserialize)]
pub struct SyncRequest {
    spaces: Vec<arccode_server::SpaceQuery>,
}

#[derive(Serialize)]
pub struct SyncResponse {
    pages: Vec<arccode_server::SpacePage>,
}

pub async fn sync(
    State(host): State<Shared>,
    Json(request): Json<SyncRequest>,
) -> Result<Json<SyncResponse>, Failure> {
    if !(1..=100).contains(&request.spaces.len()) || request.spaces.iter().any(|q| !q.valid()) {
        return Err(invalid());
    }
    let mut seen = std::collections::HashSet::new();
    if request.spaces.iter().any(|q| !seen.insert(&q.space)) {
        return Err(Failure(
            StatusCode::BAD_REQUEST,
            json!({"_tag":"InvalidRequestError","message":"Each space may appear only once","field":"spaces"}),
        ));
    }
    let epoch = host.epoch.clone();
    host.read(move |db| {
        let pages = db
            .space_pages(request.spaces, &epoch)
            .map_err(|_| unavailable())?;
        Ok(Json(SyncResponse { pages }))
    })
    .await
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectPatch {
    canonical: Option<std::path::PathBuf>,
    name: Option<String>,
    icon: Option<std::collections::BTreeMap<String, String>>,
    commands: Option<std::collections::BTreeMap<String, String>>,
}
pub async fn update_project(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Json(patch): Json<ProjectPatch>,
) -> Reply {
    let host = host.by_id(&key)?;
    let open = host.checkout.is_some();
    if patch.canonical.as_ref().is_some_and(|path| {
        *path != host.feed.directory && !(open && path.is_absolute() && path.is_dir())
    }) || patch
        .name
        .as_ref()
        .is_some_and(|s| s.len() > 512 || s.chars().any(char::is_control))
        || patch.icon.iter().flatten().any(|(key, value)| {
            !matches!(key.as_str(), "url" | "override" | "color")
                || value.len() > 8192
                || value.chars().any(char::is_control)
        })
        || patch
            .commands
            .iter()
            .flatten()
            .any(|(key, value)| key != "start" || value.len() > 8192 || value.contains('\0'))
    {
        return Err(invalid());
    }
    let feed = host.feed.clone();
    host.persist(move |db| {
        let row = db
            .update_native_project(&key, &json!(patch))
            .map_err(|_| unavailable())?
            .ok_or_else(|| {
                failure(
                    StatusCode::NOT_FOUND,
                    "ProjectNotFoundError",
                    "Unknown project",
                )
            })?;
        let info = project(row);
        feed.send("project.updated", &info);
        Ok(Json(info))
    })
    .await
}
