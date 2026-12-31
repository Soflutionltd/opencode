//! A conversation that arrives as a file, from here or from the main server.
use super::{
    Store, attached,
    conversation::{Home, Recorded, event, now},
    import::settle,
};
use rusqlite::{Result, params};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// A message as clients see it. Its ID and type are not in the data.
pub struct Arrived {
    pub id: String,
    pub kind: String,
    pub data: Value,
}

pub enum Import {
    Made {
        row: Value,
        recorded: Recorded,
        body: Value,
    },
    /// The conversation is already here.
    Known,
    /// Some of its messages are already here, or are there twice.
    Shared,
}

/// Files that carry their content. Others only name what was stored elsewhere.
fn carried(file: &Value) -> bool {
    file["data"].as_str().is_some_and(|data| !data.is_empty())
        || file["uri"].as_str().is_some_and(|uri| {
            uri.starts_with("data:")
                && uri
                    .split_once(";base64,")
                    .is_some_and(|(_, data)| !data.is_empty())
        })
}

/// The files of a message, without those that would show what another conversation stored.
fn files<'a>(kind: &str, data: &'a mut Value) -> Vec<&'a mut Value> {
    let parts = match kind {
        "user" => data.get_mut("files").and_then(Value::as_array_mut),
        "assistant" => {
            let parts = data.get_mut("content").and_then(Value::as_array_mut);
            let returned = parts.into_iter().flatten().filter_map(|part| {
                let content = part.pointer_mut("/state/content")?;
                content.as_array_mut()
            });
            let files = returned.flatten().filter(|item| item["type"] == "file");
            return files.filter_map(own).collect();
        }
        _ => None,
    };
    parts.into_iter().flatten().filter_map(own).collect()
}

fn own(file: &mut Value) -> Option<&mut Value> {
    if carried(file) {
        return Some(file);
    }
    if file["uri"]
        .as_str()
        .is_some_and(|uri| uri.starts_with("media:"))
    {
        let text = format!("{} is no longer stored", attached::named(file));
        *file = json!({"type":"text","text":text});
    }
    None
}

impl Store {
    /// Records a conversation with its messages, in this order. `attributes` are those of a new one.
    /// Nothing of it starts.
    pub fn import_native(
        &mut self,
        home: &Home,
        info: &Value,
        attributes: &Value,
        mut messages: Vec<Arrived>,
    ) -> Result<Import> {
        let sid = info["id"].as_str().ok_or(rusqlite::Error::InvalidQuery)?;
        if self.session_exists(sid)? {
            return Ok(Import::Known);
        }
        let names = messages.iter().map(|own| own.id.as_str());
        if names.collect::<BTreeSet<_>>().len() != messages.len() {
            return Ok(Import::Shared);
        }
        for own in &messages {
            if self.taken(&own.id)? {
                return Ok(Import::Shared);
            }
        }
        let mut kept = Vec::with_capacity(messages.len());
        for own in &mut messages {
            let files = files(&own.kind, &mut own.data);
            kept.push(attached::keep(self.1.as_deref(), files.into_iter())?);
            settle(&own.kind, &mut own.data, Vec::new());
        }
        let directory = home.directory.to_str();
        let directory = directory.ok_or(rusqlite::Error::InvalidQuery)?;
        let tx = self.0.transaction()?;
        let at = if attributes["metadata"]["arcImport"].is_string() {
            info["time"]["idle"].as_i64().unwrap_or_else(now)
        } else {
            now()
        };
        let mut body = attributes.clone();
        body["projectID"] = json!(home.project);
        body["location"] = json!({"directory":directory});
        body["subpath"] = json!(home.path);
        for name in ["title", "model", "agent", "parentID"] {
            body[name] = info[name].clone();
        }
        if let Some(fields) = body.as_object_mut() {
            fields.retain(|_, value| !value.is_null());
        }
        let recorded = event(&tx, sid, "session.created", at, &body)?;
        let text = |value: &Value| (!value.is_null()).then(|| value.to_string());
        let (time, tokens) = (&info["time"], &info["tokens"]);
        let count = |value: &Value| value.as_i64().unwrap_or_default();
        let idle = time["idle"].as_i64();
        // Neither can be after the work ended.
        let until = |value: &Value| Some(value.as_i64()?.min(idle?));
        tx.execute(
            "INSERT INTO session_v2(id,project_id,slug,directory,path,title,model,agent,version,time_created,time_updated,parent_id,metadata,permission,fork_session_id,fork_boundary,cost,tokens_input,tokens_output,tokens_reasoning,tokens_cache_read,tokens_cache_write,time_busy,time_idle,time_viewed,idle_outcome,time_archived)
             VALUES(?1,?2,?1,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26)",
            params![
                sid,
                home.project,
                directory,
                home.path,
                info["title"].as_str(),
                text(&info["model"]),
                info["agent"].as_str(),
                env!("CARGO_PKG_VERSION"),
                time["created"].as_i64(),
                at,
                info["parentID"].as_str(),
                text(&attributes["metadata"]),
                text(&attributes["permissions"]),
                info["fork"]["sessionID"].as_str(),
                text(&info["fork"]["boundary"]),
                info["cost"].as_f64().unwrap_or_default(),
                count(&tokens["input"]),
                count(&tokens["output"]),
                count(&tokens["reasoning"]),
                count(&tokens["cache"]["read"]),
                count(&tokens["cache"]["write"]),
                until(&time["busy"]),
                idle,
                until(&time["viewed"]),
                idle.and(info["outcome"].as_str()),
                time["archived"].as_i64(),
            ],
        )?;
        if let Some(provider) = info["model"]["providerID"].as_str()
            && matches!(provider.split('.').next(), Some("codex" | "claude"))
        {
            // What accounts said in private does not travel, so any may go on with it.
            tx.execute("INSERT INTO native_session_identity(session_id,provider,signature) VALUES(?,?,zeroblob(0))",params![sid,provider])?;
        }
        let mut seq = recorded.seq;
        for (own, kept) in messages.iter().zip(&kept) {
            seq += 1;
            let created = own.data["time"]["created"].as_i64();
            tx.prepare_cached("INSERT INTO session_message(id,session_id,type,seq,time_created,time_updated,data) VALUES(?,?,?,?,?,?,?)")?
                .execute(params![own.id, sid, own.kind, seq, created, at, own.data.to_string()])?;
            attached::link(&tx, sid, &own.id, seq, kept)?;
        }
        tx.execute(
            "UPDATE event_sequence SET seq=? WHERE aggregate_id=?",
            params![seq, sid],
        )?;
        tx.commit()?;
        let row = self
            .session(sid)?
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        body["sessionID"] = json!(sid);
        body["slug"] = json!(sid);
        body["version"] = json!(env!("CARGO_PKG_VERSION"));
        Ok(Import::Made {
            row,
            recorded,
            body,
        })
    }
}
