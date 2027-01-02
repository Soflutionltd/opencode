//! What a session's model is told besides the conversation. The first values are the baseline at the
//! start of every request, which keeps provider caches warm; later changes are messages in the history.
//! Uses the main server's tables and hashes (`packages/core/src/session/instruction-state.ts`).
use super::{
    Store,
    compaction::start,
    conversation::{Recorded, event, message, now},
};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::borrow::Cow;

pub enum Seen {
    Value(Value),
    /// The source exists, but has nothing to say.
    Nothing,
    /// Could not be read. What the model was told stands.
    Unknown,
}

pub struct Guidance {
    /// In the order they are shown.
    pub sources: Vec<(Cow<'static, str>, Seen)>,
    /// The text for a source that appears, changes or disappears.
    pub render: fn(&str, Option<&Value>, Option<&Value>) -> Option<String>,
}

/// Sorted keys, so equal values have equal hashes.
fn canonical(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let items = items.iter().map(canonical).collect::<Vec<_>>();
            format!("[{}]", items.join(","))
        }
        Value::Object(fields) => {
            let mut fields = fields.iter().collect::<Vec<_>>();
            fields.sort_by_key(|(key, _)| *key);
            let fields = fields
                .iter()
                .map(|(key, value)| format!("{}:{}", json!(key), canonical(value)))
                .collect::<Vec<_>>();
            format!("{{{}}}", fields.join(","))
        }
        value => value.to_string(),
    }
}

fn hash(value: &Value) -> String {
    let digest = Sha256::digest(canonical(value));
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn stored(db: &Connection, sid: &str, column: &str) -> Result<Option<Map<String, Value>>> {
    let query = format!("SELECT {column} FROM instruction_state WHERE session_id=?");
    let values = db
        .prepare_cached(&query)?
        .query_row([sid], |row| row.get::<_, String>(0))
        .optional()?;
    values
        .map(|values| serde_json::from_str(&values).map_err(|_| rusqlite::Error::InvalidQuery))
        .transpose()
}

fn blob(db: &Connection, hash: &Value) -> Result<Value> {
    let hash = hash.as_str().ok_or(rusqlite::Error::InvalidQuery)?;
    let value = db
        .prepare_cached("SELECT value FROM instruction_blob WHERE hash=?")?
        .query_row([hash], |row| row.get::<_, String>(0))?;
    serde_json::from_str(&value).map_err(|_| rusqlite::Error::InvalidQuery)
}

/// Records what changed since the model was last told, as a message unless it is the baseline.
pub(super) fn sync(
    db: &Connection,
    sid: &str,
    guidance: &Guidance,
) -> Result<Option<(Recorded, Value)>> {
    let known = stored(db, sid, "current_values")?;
    let initial = known.is_none();
    let mut current = known.unwrap_or_default();
    let (mut delta, mut texts) = (Map::new(), Vec::new());
    for (key, seen) in &guidance.sources {
        let value = match seen {
            Seen::Unknown => continue,
            Seen::Nothing => None,
            Seen::Value(value) => Some(value),
        };
        let next = value.map(hash);
        let last = current.get(&**key).cloned();
        if last.as_ref().and_then(Value::as_str) == next.as_deref() {
            continue;
        }
        let before = last.map(|hash| blob(db, &hash)).transpose()?;
        if !initial {
            texts.extend((guidance.render)(key, before.as_ref(), value));
        }
        match (value, next) {
            (Some(value), Some(next)) => {
                db.execute(
                    "INSERT OR IGNORE INTO instruction_blob(hash,value) VALUES(?,?)",
                    params![next, value.to_string()],
                )?;
                delta.insert(key.to_string(), json!(next));
                current.insert(key.to_string(), json!(next));
            }
            _ => {
                delta.insert(key.to_string(), json!("removed"));
                current.remove(&**key);
            }
        }
    }
    if !initial && delta.is_empty() {
        return Ok(None);
    }
    let at = now();
    let text = texts.join("\n\n");
    let mut body = json!({"sessionID":sid,"delta":delta});
    if !text.is_empty() {
        body["text"] = json!(text);
    }
    let recorded = event(db, sid, "session.instructions.updated", at, &body)?;
    let current = Value::Object(current).to_string();
    if initial {
        db.execute("INSERT INTO instruction_state(session_id,epoch_start,through_seq,initial_values,current_values) VALUES(?1,?2,?2,?3,?3)",params![sid,recorded.seq,current])?;
    } else {
        db.execute(
            "UPDATE instruction_state SET through_seq=?,current_values=? WHERE session_id=?",
            params![recorded.seq, current, sid],
        )?;
    }
    if !text.is_empty() {
        let sources = delta.keys().cloned().collect::<Vec<_>>();
        let about = format!("Instructions updated: {}", sources.join(", "));
        let notice = json!({"text":text,"description":about,"time":{"created":at},
            "metadata":{"notice":"instructions","instructionSources":sources,"instructionDelta":delta}});
        message(
            db,
            sid,
            &recorded.message(),
            "system",
            recorded.seq,
            at,
            notice,
        )?;
    }
    Ok(Some((recorded, body)))
}

/// Makes what the model was last told the baseline: a summary replaces the messages that said so.
pub(super) fn restart(db: &Connection, sid: &str, seq: i64) -> Result<()> {
    db.execute(
        "UPDATE instruction_state SET epoch_start=?1,through_seq=?1,initial_values=current_values WHERE session_id=?2",
        params![seq, sid],
    )?;
    Ok(())
}

/// The hashes of what the model was last told.
pub(super) fn current(db: &Connection, sid: &str) -> Result<Option<Map<String, Value>>> {
    stored(db, sid, "current_values")
}

/// Where the baseline starts. Messages before it that told a change are part of it.
pub(super) fn epoch(db: &Connection, sid: &str) -> Result<i64> {
    let found = db
        .prepare_cached("SELECT epoch_start FROM instruction_state WHERE session_id=?")?
        .query_row([sid], |row| row.get(0))
        .optional()?;
    Ok(found.unwrap_or_default())
}

/// What the model had been told at one point.
struct Told {
    start: i64,
    through: i64,
    initial: Map<String, Value>,
    current: Map<String, Value>,
}

/// Nothing before the last summary, which replaced it.
fn at(db: &Connection, sid: &str, seq: i64) -> Result<Option<Told>> {
    let start = epoch(db, sid)?;
    let Some(initial) = stored(db, sid, "initial_values")?.filter(|_| seq >= start) else {
        return Ok(None);
    };
    let mut query = db.prepare_cached("SELECT seq,json_extract(data,'$.metadata.instructionDelta') FROM session_message WHERE session_id=? AND type='system' AND seq BETWEEN ? AND ? AND json_extract(data,'$.metadata.notice')='instructions' ORDER BY seq")?;
    let notices = query
        .query_map(params![sid, start, seq], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>>>()?;
    let (mut current, mut through) = (initial.clone(), start);
    for (seq, delta) in notices {
        let delta: Map<String, Value> =
            serde_json::from_str(&delta).map_err(|_| rusqlite::Error::InvalidQuery)?;
        for (key, hash) in delta {
            if hash == "removed" {
                current.remove(&key);
            } else {
                current.insert(key, hash);
            }
        }
        through = seq;
    }
    Ok(Some(Told {
        start,
        through,
        initial,
        current,
    }))
}

/// Gives a copy what its original had been told at `copied`, so that its requests start the same and
/// stay cached. When that is gone, the newest values start over at `seq`.
pub(super) fn fork(
    db: &Connection,
    sid: &str,
    child: &str,
    copied: Option<i64>,
    seq: i64,
) -> Result<()> {
    let Some(newest) = current(db, sid)? else {
        return Ok(());
    };
    let known = copied.map(|copied| at(db, sid, copied)).transpose()?;
    let told = known.flatten().unwrap_or_else(|| {
        let start = seq.max(copied.unwrap_or_default() + 1);
        Told {
            start,
            through: start,
            initial: newest.clone(),
            current: newest,
        }
    });
    db.execute("INSERT INTO instruction_state(session_id,epoch_start,through_seq,initial_values,current_values) VALUES(?,?,?,?,?)",params![child,told.start,told.through,Value::Object(told.initial).to_string(),Value::Object(told.current).to_string()])?;
    Ok(())
}

/// A copy keeps what was attached to its original, and what was detached from it.
pub(super) fn copy_entries(db: &Connection, sid: &str, child: &str) -> Result<()> {
    let at = now();
    db.execute("INSERT INTO instruction_entry(session_id,key,value,removed,time_created,time_updated) SELECT ?1,key,value,removed,?2,?2 FROM instruction_entry WHERE session_id=?3", params![child, at, sid])?;
    Ok(())
}

/// Something a client attached to what a session's model is told.
pub struct Entry {
    pub key: String,
    /// Nothing once it was detached: the model is told so.
    pub value: Option<Value>,
}

impl Store {
    pub fn instruction_entries(&self, sid: &str) -> Result<Vec<Entry>> {
        self.0
            .prepare_cached(
                "SELECT key,value,removed FROM instruction_entry WHERE session_id=? ORDER BY key",
            )?
            .query_map([sid], |row| {
                let text = row.get::<_, Option<String>>(1)?;
                let value = text.as_deref().map(serde_json::from_str).transpose();
                let value = value.map_err(|_| rusqlite::Error::InvalidQuery)?;
                let removed = row.get::<_, bool>(2)?;
                Ok(Entry {
                    key: row.get(0)?,
                    value: (!removed).then(|| value.unwrap_or_default()),
                })
            })?
            .collect()
    }

    /// Attaches or replaces one, or detaches it.
    pub fn set_instruction_entry(&self, sid: &str, key: &str, value: Option<&Value>) -> Result<()> {
        let at = now();
        match value {
            Some(value) => self.0.execute(
                "INSERT INTO instruction_entry(session_id,key,value,removed,time_created,time_updated) VALUES(?1,?2,?3,0,?4,?4)
                ON CONFLICT(session_id,key) DO UPDATE SET value=excluded.value,removed=0,time_updated=excluded.time_updated",
                params![sid, key, value.to_string(), at],
            )?,
            None => self.0.execute(
                "UPDATE instruction_entry SET value=NULL,removed=1,time_updated=?3 WHERE session_id=?1 AND key=?2 AND removed=0",
                params![sid, key, at],
            )?,
        };
        Ok(())
    }
}

/// Forgets what the model was told from `boundary` on, once those messages are gone.
pub(super) fn rewind(db: &Connection, sid: &str, boundary: i64) -> Result<()> {
    match at(db, sid, boundary - 1)? {
        Some(told) => db.execute(
            "UPDATE instruction_state SET through_seq=?,current_values=? WHERE session_id=?",
            params![told.through, Value::Object(told.current).to_string(), sid],
        )?,
        // The next request starts over.
        None => db.execute("DELETE FROM instruction_state WHERE session_id=?", [sid])?,
    };
    Ok(())
}

/// The baseline this session, or the part since its last summary, started with.
pub(super) fn baseline(
    db: &Connection,
    sid: &str,
    guidance: &Guidance,
) -> Result<Vec<(Cow<'static, str>, String)>> {
    let values = stored(db, sid, "initial_values")?.unwrap_or_default();
    let mut texts = Vec::new();
    for (key, _) in &guidance.sources {
        if let Some(hash) = values.get(&**key) {
            let text = (guidance.render)(key, None, Some(&blob(db, hash)?));
            texts.extend(text.map(|text| (key.clone(), text)));
        }
    }
    Ok(texts)
}

/// The same by name, without what the sources say now.
pub(super) fn told(
    db: &Connection,
    sid: &str,
    render: fn(&str, Option<&Value>, Option<&Value>) -> Option<String>,
) -> Result<Vec<(Cow<'static, str>, String)>> {
    let values = stored(db, sid, "initial_values")?.unwrap_or_default();
    let mut texts = Vec::new();
    for (key, hash) in values {
        let text = render(&key, None, Some(&blob(db, &hash)?));
        texts.extend(text.map(|text| (key.into(), text)));
    }
    Ok(texts)
}

/// Paths of the instruction files the model was given after a read and still has.
pub(super) fn added(db: &Connection, sid: &str) -> Result<Vec<String>> {
    db.prepare_cached("SELECT path.value FROM session_message, json_each(session_message.data,'$.metadata.instruction.paths') AS path WHERE session_id=? AND seq>=? AND session_message.type='synthetic'")?
        .query_map(params![sid, start(db, sid)?], |row| row.get(0))?
        .collect()
}
