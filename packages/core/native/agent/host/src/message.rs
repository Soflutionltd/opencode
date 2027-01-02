use crate::{
    Failure, Reply, Shared, failure, invalid, live, media,
    read::{cursor, decode, require_session},
    unavailable,
};
use arccode_server::messages::Message;
use arccode_server::{
    Store,
    messages::{Cursor, Direction, Order, Selection},
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
pub struct QueryPage {
    order: Option<Order>,
    limit: Option<u16>,
    cursor: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
}
#[derive(Deserialize)]
struct Anchor {
    id: String,
    order: Order,
    direction: Direction,
}

fn allowed(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "agent-switched" => &["agent", "previous"],
        "model-switched" => &["model", "previous"],
        "location-switched" => &["projectID", "subpath", "location", "previous"],
        "user" => &["text", "files", "agents", "skills"],
        "synthetic" | "system" => &["text", "description"],
        "skill" => &["skill", "name", "text"],
        "shell" => &["shellID", "command", "status", "exit", "output"],
        "assistant" => &[
            "agent",
            "model",
            "credentialID",
            "content",
            "snapshot",
            "finish",
            "rawFinish",
            "native",
            "cost",
            "tokens",
            "error",
            "retry",
        ],
        "compaction" => &[
            "status",
            "reason",
            "model",
            "credentialID",
            "native",
            "summary",
            "cost",
            "tokens",
            "error",
        ],
        "idle" => &["outcome", "error"],
        _ => return None,
    })
}

fn rename(item: &mut Value, old: &str, new: &str) {
    if let Some(fields) = item.as_object_mut()
        && let Some(value) = fields.remove(old)
    {
        fields.entry(new).or_insert(value);
    }
}

fn upgrade_compaction(item: &mut Value) -> Result<(), Failure> {
    let obj = item.as_object_mut().ok_or_else(unavailable)?;
    if let Some(Value::String(recent)) = obj.remove("recent")
        && !recent.is_empty()
    {
        obj.entry("metadata")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(unavailable)?
            .entry("recent")
            .or_insert(recent.into());
    }
    if let Some(Value::Object(mut context)) = obj.remove("providerContext") {
        let mut messages = context.remove("messages").ok_or_else(unavailable)?;
        if let Some(rows) = messages.as_array_mut() {
            for message in rows {
                if let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) {
                    for part in content {
                        if part["type"] == "media"
                            && part["media"].is_null()
                            && part["data"].is_string()
                        {
                            let fields = part.as_object_mut().ok_or_else(unavailable)?;
                            let bytes = fields.remove("data");
                            let mime = fields.remove("mediaType");
                            part["media"] =
                                json!({"source":{"type":"base64","data":bytes,"mediaType":mime}});
                        }
                    }
                }
            }
        }
        item["native"] = json!({"messages":messages});
    }
    Ok(())
}

/// Brings a message, its parts aside, to its present form. What no client knows is left out.
pub fn shape(kind: &str, item: &mut Value) -> Result<(), Failure> {
    let fields = allowed(kind).ok_or_else(unavailable)?;
    rename(item, "providerState", "native");
    if kind == "compaction" {
        upgrade_compaction(item)?;
    }
    item.as_object_mut()
        .ok_or_else(unavailable)?
        .retain(|key, _| {
            matches!(key.as_str(), "metadata" | "time") || fields.contains(&key.as_str())
        });
    if !item["time"]["created"].is_number() {
        return Err(unavailable());
    }
    // How the model is told of a command is not for clients.
    if kind == "shell"
        && let Some(own) = item.get_mut("metadata").and_then(Value::as_object_mut)
        && own.remove("imported").is_some()
        && own.is_empty()
    {
        item.as_object_mut()
            .ok_or_else(unavailable)?
            .remove("metadata");
    }
    Ok(())
}

/// Brings a part of a reply to its present form.
pub fn shape_part(part: &mut Value) -> Result<(), Failure> {
    match part["type"].as_str() {
        Some("text" | "reasoning") => rename(part, "state", "native"),
        Some("tool") => {
            rename(part, "providerState", "native");
            if let Some(Value::Object(values)) = part
                .as_object_mut()
                .and_then(|fields| fields.remove("providerResultState"))
            {
                if !part["native"].is_object() {
                    part["native"] = json!({});
                }
                part["native"]
                    .as_object_mut()
                    .ok_or_else(unavailable)?
                    .extend(values);
            }
        }
        _ => (),
    }
    Ok(())
}

pub fn render(db: &Store, row: Message) -> Result<Value, Failure> {
    let mut item: Value = serde_json::from_str(row.data.get()).map_err(|_| unavailable())?;
    let kind = row.r#type.as_str();
    shape(kind, &mut item)?;
    item["id"] = row.id.into();
    item["type"] = kind.into();
    // One that waited its turn joined the conversation after the reply before it, and clients order
    // messages by this time.
    if matches!(kind, "user" | "synthetic")
        && item["time"]["created"].as_i64() < Some(row.time_created)
    {
        item["time"]["created"] = row.time_created.into();
    }
    match kind {
        "location-switched" => {
            for pointer in ["/location", "/previous/location"] {
                if let Some(location) = item.pointer_mut(pointer).and_then(Value::as_object_mut) {
                    location.retain(|name, _| name == "directory");
                }
            }
        }
        "user" => restore_files(db, &mut item)?,
        "assistant" => {
            let stored = row.stored_parts.ok_or_else(unavailable)?;
            let content = item
                .get_mut("content")
                .and_then(Value::as_array_mut)
                .ok_or_else(unavailable)?;
            if !stored.is_empty() {
                let mut parts = Vec::with_capacity(stored.len() + content.len());
                for part in stored {
                    parts.push(serde_json::from_str(part.get()).map_err(|_| unavailable())?);
                }
                parts.append(content);
                *content = parts;
            }
            for part in content {
                shape_part(part)?;
                if part["type"] == "tool"
                    && matches!(
                        part["state"]["status"].as_str(),
                        Some("completed" | "error")
                    )
                    && let Some(items) = part
                        .pointer_mut("/state/content")
                        .and_then(Value::as_array_mut)
                {
                    for file in items.iter_mut().filter(|file| file["type"] == "file") {
                        media::restore(db, file, true)?;
                    }
                }
            }
        }
        _ => (),
    }
    Ok(item)
}

pub fn rows(db: &mut Store, selection: Selection) -> Result<Vec<Message>, Failure> {
    db.message_rows(selection).map_err(|_| unavailable())
}

pub async fn one(State(host): State<Shared>, Path((session, id)): Path<(String, String)>) -> Reply {
    if !id.starts_with("msg_") {
        return Err(invalid());
    }
    let live = live::message(&host.feed, &session).filter(|own| own["id"] == id.as_str());
    host.read(move |db| {
        require_session(db,&session)?;
        let row=rows(db,Selection::One{id:id.clone()})?.pop().filter(|row|row.session_id==session);
        if let (None,Some(live))=(&row,live) {return Ok(Json(json!({"data":live})));}
        let row=row.ok_or_else(||Failure(StatusCode::NOT_FOUND,json!({"_tag":"MessageNotFoundError","sessionID":session,"messageID":id,"message":format!("Message not found: {id}")})))?;
        Ok(Json(json!({"data":render(db,row)?})))
    }).await
}

pub async fn list(
    State(host): State<Shared>,
    Path(session): Path<String>,
    Query(query): Query<QueryPage>,
) -> Reply {
    let limit = query.limit.unwrap_or(50);
    if !(1..=200).contains(&limit)
        || query
            .kind
            .as_deref()
            .is_some_and(|kind| allowed(kind).is_none())
    {
        return Err(invalid());
    }
    let (order, anchor) = if let Some(token) = query.cursor {
        if query.order.is_some() {
            return Err(failure(
                StatusCode::BAD_REQUEST,
                "InvalidCursorError",
                "Cursor cannot be combined with order",
            ));
        }
        let anchor: Anchor = decode(&token)?;
        if !anchor.id.starts_with("msg_") {
            return Err(failure(
                StatusCode::BAD_REQUEST,
                "InvalidCursorError",
                "Invalid cursor",
            ));
        }
        (
            anchor.order,
            Some(Cursor {
                id: anchor.id,
                direction: anchor.direction,
            }),
        )
    } else {
        (query.order.unwrap_or(Order::Desc), None)
    };
    // The reply under way is the newest message. It is looked at first, as it can be recorded meanwhile.
    let wanted = anchor.is_none() && query.kind.as_deref().is_none_or(|kind| kind == "assistant");
    let live = wanted.then(|| live::message(&host.feed, &session));
    let live = live.flatten();
    host.read(move |db| {
        require_session(db, &session)?;
        let records = rows(
            db,
            Selection::Page {
                session,
                cursor: anchor,
                order: Some(order),
                limit: Some(limit.into()),
                filter: query.kind,
            },
        )?;
        let mut page = json!({});
        if let (Some(first), Some(last)) = (records.first(), records.last()) {
            page["previous"] =
                cursor(&json!({"id":first.id,"order":order,"direction":"previous"}))?.into();
            page["next"] = cursor(&json!({"id":last.id,"order":order,"direction":"next"}))?.into();
        }
        let live = live.filter(|own| records.iter().all(|row| own["id"] != row.id.as_str()));
        let whole = records.len() < usize::from(limit);
        let mut messages = records
            .into_iter()
            .map(|row| render(db, row))
            .collect::<Result<Vec<_>, _>>()?;
        match (live, order) {
            (Some(live), Order::Desc) => messages.insert(0, live),
            (Some(live), Order::Asc) if whole => messages.push(live),
            _ => {}
        }
        Ok(crate::page_response(messages, page))
    })
    .await
}

/// Puts the content of attached files back in place of its hash.
pub fn restore_files(db: &Store, item: &mut Value) -> Result<(), Failure> {
    if let Some(files) = item.get_mut("files") {
        for file in files.as_array_mut().ok_or_else(unavailable)? {
            media::restore(db, file, false)?;
        }
    }
    Ok(())
}

pub async fn inbox(State(host): State<Shared>, Path(session): Path<String>) -> Reply {
    host.read(move |db| {
        require_session(db, &session)?;
        let mut pending = db.inbox(&session).map_err(|_| unavailable())?;
        for entry in &mut pending {
            let item = entry.as_object_mut().ok_or_else(unavailable)?;
            let created = item.remove("time_created").ok_or_else(unavailable)?;
            item.insert("time".into(), json!({"created":created}));
            if !matches!(entry["delivery"].as_str(), Some("steer" | "queue")) {
                return Err(unavailable());
            }
            let kind = entry["type"].as_str().ok_or_else(unavailable)?;
            let fields: &[&str] = match kind {
                "user" => &["text", "agents", "skills", "files", "metadata"],
                "synthetic" => &["text", "description", "metadata"],
                "move" => &["location", "projectID", "subpath"],
                "compaction" => &[],
                _ => return Err(unavailable()),
            };
            let user = kind == "user";
            let prompt = user || kind == "synthetic";
            let moving = kind == "move";
            let payload = &mut entry["payload"];
            payload
                .as_object_mut()
                .ok_or_else(unavailable)?
                .retain(|key, _| fields.contains(&key.as_str()));
            if prompt && !payload["text"].is_string() {
                return Err(unavailable());
            }
            if user {
                restore_files(db, payload)?;
            }
            if moving {
                if !payload["location"]["directory"].is_string()
                    || !payload["projectID"].is_string()
                {
                    return Err(unavailable());
                }
                payload["location"]
                    .as_object_mut()
                    .ok_or_else(unavailable)?
                    .retain(|key, _| key == "directory");
            }
        }
        Ok(Json(Value::Object(serde_json::Map::from_iter([(
            "data".into(),
            Value::Array(pending),
        )]))))
    })
    .await
}
