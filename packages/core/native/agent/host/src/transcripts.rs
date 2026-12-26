//! Saves a conversation as a file, and takes one back.
use super::{
    Failure, Reply, Shared, edits, failure, invalid, message,
    read::{require_session, session_info},
    unavailable,
};
use arccode_server::{
    conversation::Home,
    messages::{Order, Selection},
    transcripts::{Arrived, Import},
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use base64::{Engine, prelude::BASE64_STANDARD as STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};

/// A conversation with all its pictures.
pub const BODY: usize = 512 * 1024 * 1024;

#[derive(Deserialize)]
pub struct How {
    #[serde(default)]
    sanitize: bool,
}

/// Work under way is not part of what is saved.
fn settled(message: &Value) -> bool {
    match message["type"].as_str() {
        Some("assistant") => !message["time"]["completed"].is_null(),
        Some("shell" | "compaction") => message["status"] != "running",
        _ => true,
    }
}

pub async fn export(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Query(how): Query<How>,
) -> Reply {
    host.read(move |db| {
        require_session(db, &sid)?;
        let row = db.session(&sid).map_err(|_| unavailable())?;
        let info = session_info(row.ok_or_else(unavailable)?);
        let whole = Selection::Page {
            session: sid,
            cursor: None,
            order: Some(Order::Asc),
            limit: None,
            filter: None,
        };
        let rows = message::rows(db, whole)?.into_iter();
        let messages = rows.map(|row| message::render(db, row));
        let messages = messages.filter(|own| own.as_ref().map_or(true, settled));
        let mut data = json!({"info":info,"messages":messages.collect::<Result<Vec<_>, _>>()?});
        if how.sanitize {
            sanitize(&mut data);
        }
        Ok(Json(json!({"data":data})))
    })
    .await
}

#[derive(Deserialize)]
struct Location {
    directory: std::path::PathBuf,
}

#[derive(Deserialize)]
pub struct Transcript {
    info: Value,
    messages: Vec<Value>,
    location: Option<Location>,
}

fn wrong(about: &str) -> Failure {
    let text = format!("This is not a conversation that was exported: {about}");
    failure(StatusCode::BAD_REQUEST, "InvalidRequestError", &text)
}

/// Where a field is, and whether what is there fits.
type Field<'a> = (&'a str, fn(&Value) -> bool);

fn base64(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| STANDARD.decode(text).is_ok())
}

fn filled(value: &Value) -> bool {
    value.as_array().is_some_and(|items| !items.is_empty())
}

/// A file a tool returned. Its content is checked when it has it.
fn address(value: &Value) -> bool {
    let inline = |uri: &str| match uri.split_once(";base64,") {
        Some((head, data)) if head.starts_with("data:") => STANDARD.decode(data).is_ok(),
        _ => true,
    };
    value.as_str().is_some_and(inline)
}

/// The first of these fields that is not of its kind.
fn lacks<'a>(value: &Value, fields: &[Field<'a>]) -> Option<&'a str> {
    let mut fields = fields.iter();
    let own = fields.find(|(at, fits)| !value.pointer(at).is_some_and(fits));
    own.map(|(at, _)| *at)
}

/// What a message must have for the app to show it and models to be told of it.
fn check(kind: &str, own: &Value) -> Option<String> {
    const OPTIONAL: [Field; 6] = [
        ("metadata", Value::is_object),
        ("files", Value::is_array),
        ("agents", Value::is_array),
        ("skills", Value::is_array),
        ("native", Value::is_object),
        ("description", Value::is_string),
    ];
    let odd = OPTIONAL
        .iter()
        .find(|(name, fits)| own.get(name).is_some_and(|own| !fits(own)));
    if let Some((name, _)) = odd {
        return Some(format!("/{name}"));
    }
    let fields: &[Field] = match kind {
        "agent-switched" => &[("/agent", Value::is_string)],
        "model-switched" => &[
            ("/model/id", Value::is_string),
            ("/model/providerID", Value::is_string),
        ],
        "location-switched" => &[("/location/directory", Value::is_string)],
        "user" | "synthetic" | "system" => &[("/text", Value::is_string)],
        "skill" => &[
            ("/skill", Value::is_string),
            ("/name", Value::is_string),
            ("/text", Value::is_string),
        ],
        "shell" => &[
            ("/shellID", Value::is_string),
            ("/command", Value::is_string),
            ("/status", Value::is_string),
        ],
        "assistant" => &[
            ("/agent", Value::is_string),
            ("/model/id", Value::is_string),
            ("/model/providerID", Value::is_string),
            ("/content", Value::is_array),
        ],
        "compaction" if own["status"] == "completed" => &[
            ("/reason", Value::is_string),
            ("/summary", Value::is_string),
        ],
        "compaction" => &[
            ("/reason", Value::is_string),
            ("/error/message", Value::is_string),
        ],
        _ => &[("/outcome", Value::is_string)],
    };
    if let Some(at) = lacks(own, fields) {
        return Some(at.into());
    }
    let list = |name: &str| own[name].as_array().into_iter().flatten().enumerate();
    for (index, file) in list("files") {
        let fields: [Field; 3] = [
            ("/data", base64),
            ("/mime", Value::is_string),
            ("/source/type", Value::is_string),
        ];
        if let Some(at) = lacks(file, &fields) {
            return Some(format!("/files/{index}{at}"));
        }
    }
    for name in ["agents", "skills"] {
        for (index, named) in list(name) {
            if let Some(at) = lacks(named, &[("/name", Value::is_string)]) {
                return Some(format!("/{name}/{index}{at}"));
            }
        }
    }
    for (index, part) in list("content").filter(|_| kind == "assistant") {
        let fields: &[Field] = match part["type"].as_str() {
            Some("text" | "reasoning") => &[("/text", Value::is_string)],
            Some("tool") => match part["state"]["status"].as_str() {
                Some("completed") => &[
                    ("/id", Value::is_string),
                    ("/name", Value::is_string),
                    ("/time/created", Value::is_number),
                    ("/state/input", Value::is_object),
                    ("/state/content", filled),
                ],
                Some("error") => &[
                    ("/id", Value::is_string),
                    ("/name", Value::is_string),
                    ("/time/created", Value::is_number),
                    ("/state/input", Value::is_object),
                    ("/state/error/message", Value::is_string),
                ],
                Some("streaming" | "running") => &[
                    ("/id", Value::is_string),
                    ("/name", Value::is_string),
                    ("/time/created", Value::is_number),
                ],
                _ => return Some(format!("/content/{index}/state/status")),
            },
            _ => return Some(format!("/content/{index}/type")),
        };
        if let Some(at) = lacks(part, fields) {
            return Some(format!("/content/{index}{at}"));
        }
        let returned = part["state"]["content"].as_array().into_iter().flatten();
        for item in returned {
            let fields: &[Field] = match item["type"].as_str() {
                Some("text") => &[("/text", Value::is_string)],
                _ => &[("/uri", address), ("/mime", Value::is_string)],
            };
            if let Some(at) = lacks(item, fields) {
                return Some(format!("/content/{index}/state/content{at}"));
            }
        }
    }
    None
}

fn arrive(index: usize, mut own: Value) -> Result<Arrived, Failure> {
    let at = |place: &str| wrong(&format!("/messages/{index}{place}"));
    let text = |own: &Value, name: &str| own[name].as_str().map(String::from);
    let id = text(&own, "id").filter(|id| id.starts_with("msg_"));
    let id = id.ok_or_else(|| at("/id"))?;
    let kind = text(&own, "type").ok_or_else(|| at("/type"))?;
    message::shape(&kind, &mut own).map_err(|_| at(""))?;
    let parts = own.get_mut("content").and_then(Value::as_array_mut);
    for part in parts.into_iter().flatten() {
        message::shape_part(part).map_err(|_| at("/content"))?;
    }
    if let Some(place) = check(&kind, &own) {
        return Err(at(&place));
    }
    Ok(Arrived {
        id,
        kind,
        data: own,
    })
}

pub async fn import(State(host): State<Shared>, Json(input): Json<Transcript>) -> Reply {
    host.live()?;
    let folder = input.location.as_ref();
    let host = host.at(folder.map(|own| own.directory.as_path())).await?;
    let mut info = input.info;
    let sid = info["id"].as_str().filter(|id| id.starts_with("ses"));
    let sid = sid.ok_or_else(|| wrong("/info/id"))?.to_owned();
    if !info["time"]["created"].is_number() {
        return Err(wrong("/info/time/created"));
    }
    let model = &info["model"];
    if !model.is_null() && !(model["id"].is_string() && model["providerID"].is_string()) {
        return Err(wrong("/info/model"));
    }
    let mut take = |name: &str| info.get_mut(name).map(Value::take);
    let attributes = edits::attributes(take("metadata"), take("permissions"))?;
    let messages = input.messages.into_iter().enumerate();
    let messages = messages.filter(|(_, own)| settled(own));
    let messages = messages.map(|(index, own)| arrive(index, own));
    let messages = messages.collect::<Result<Vec<_>, _>>()?;
    let feed = host.feed.clone();
    let (project, path) = (host.project.clone(), host.path());
    host.active().await;
    host.persist(move |db| {
        if let Some(parent) = info["parentID"].as_str() {
            require_session(db, parent)?;
        }
        let home = Home {
            project: &project,
            directory: &feed.directory,
            path: path.as_deref(),
        };
        let conflict = |text: String| {
            let mut error = failure(StatusCode::CONFLICT, "ConflictError", &text);
            error.1["resource"] = json!(sid);
            Err(error)
        };
        let made = db.import_native(&home, &info, &attributes, messages);
        match made.map_err(|_| unavailable())? {
            Import::Made {
                row,
                recorded,
                body,
            } => {
                feed.committed(&sid, recorded, body);
                Ok(Json(json!({"data":session_info(row)})))
            }
            Import::Known => conflict(format!("Session already exists: {sid}")),
            Import::Shared => conflict(format!("Session messages already exist: {sid}")),
        }
    })
    .await
}

/// Media, videos and documents by themselves are not listed. The app shows those of the messages.
pub async fn assets(State(host): State<Shared>, Path(sid): Path<String>) -> Reply {
    if !sid.starts_with("ses") {
        return Err(invalid());
    }
    host.live()?;
    let text = "Session assets are off. Turn on the session_asset flag.";
    let mut error = failure(
        StatusCode::SERVICE_UNAVAILABLE,
        "ServiceUnavailableError",
        text,
    );
    error.1["service"] = json!("session_asset");
    Err(error)
}

fn hide(value: &mut Value, name: &str, kind: &str, id: &str) {
    if let Some(own) = value.get_mut(name)
        && own.as_str().is_some_and(|text| !text.trim().is_empty())
    {
        *own = format!("[redacted:{kind}:{id}]").into();
    }
}

fn replace(value: &mut Value, name: &str, kind: &str, id: &str) {
    if let Some(own) = value.get_mut(name) {
        *own = json!({"redacted":format!("{kind}:{id}")});
    }
}

/// Fields there are, if there are any in it.
fn blank(value: &mut Value, name: &str, kind: &str, id: &str) {
    if value[name].as_object().is_some_and(|own| !own.is_empty()) {
        replace(value, name, kind, id);
    }
}

fn each<'a>(value: &'a mut Value, name: &str) -> impl Iterator<Item = (String, &'a mut Value)> {
    let own = value.get_mut(name).and_then(Value::as_array_mut);
    let own = own.into_iter().flatten().enumerate();
    own.map(|(index, own)| (index.to_string(), own))
}

/// Leaves only the form of the conversation, to show how something went wrong.
fn sanitize(data: &mut Value) {
    let info = &mut data["info"];
    let id = info["id"].as_str().unwrap_or_default().to_owned();
    hide(info, "title", "session-title", &id);
    blank(info, "metadata", "session-metadata", &id);
    info["location"]["directory"] = format!("/[redacted:session-directory:{id}]").into();
    if let Some(revert) = info.get_mut("revert") {
        for (index, file) in each(revert, "files") {
            hide(file, "file", "revert-file", &index);
            hide(file, "patch", "revert-patch", &index);
        }
    }
    for (_, own) in each(data, "messages") {
        let id = own["id"].as_str().unwrap_or_default().to_owned();
        let kind = own["type"].as_str().unwrap_or_default().to_owned();
        blank(own, "metadata", "message-metadata", &id);
        match &*kind {
            "user" => {
                hide(own, "text", "text", &id);
                for (index, file) in each(own, "files") {
                    file["data"] = json!("");
                    file["source"] = json!({"type":"inline"});
                    hide(file, "name", "file-name", &index);
                    hide(file, "description", "file-description", &index);
                    if let Some(mention) = file.get_mut("mention") {
                        hide(mention, "text", "file-mention", &index);
                    }
                }
                for (name, kind) in [("agents", "agent"), ("skills", "skill")] {
                    for (index, named) in each(own, name) {
                        hide(named, "name", &format!("{kind}-name"), &index);
                        hide(named, "text", kind, &index);
                        if let Some(mention) = named.get_mut("mention") {
                            hide(mention, "text", &format!("{kind}-mention"), &index);
                        }
                    }
                }
            }
            "synthetic" => {
                hide(own, "text", "synthetic", &id);
                hide(own, "description", "synthetic-description", &id);
            }
            "system" | "skill" => hide(own, "text", &kind, &id),
            "shell" => {
                hide(own, "command", "shell-command", &id);
                if let Some(output) = own.get_mut("output") {
                    hide(output, "output", "shell-output", &id);
                }
            }
            "compaction" => {
                hide(own, "summary", "compaction-summary", &id);
                blank(own, "native", "compaction-native", &id);
            }
            "assistant" => {
                for (_, part) in each(own, "content") {
                    let kind = part["type"].as_str().unwrap_or_default().to_owned();
                    replace(part, "native", &format!("{kind}-native"), &id);
                    if kind != "tool" {
                        hide(part, "text", &kind, &id);
                        continue;
                    }
                    let state = &mut part["state"];
                    replace(state, "input", "tool-input", &id);
                    replace(state, "metadata", "tool-metadata", &id);
                    for (_, item) in each(state, "content") {
                        hide(item, "text", "tool-output", &id);
                        hide(item, "uri", "tool-file-uri", &id);
                        hide(item, "name", "tool-file-name", &id);
                    }
                }
            }
            _ => {}
        }
    }
}
