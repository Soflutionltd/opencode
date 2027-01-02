//! Summaries that stand for the older part of a conversation. The messages stay stored; the model is
//! given the latest summary, the text of the messages kept beside it, and what came after.
use super::{
    Store, attached,
    conversation::{Admission, Recorded, Step, enqueue, event, message, now},
    instructions::{self, Guidance},
    moves::{BEFORE, told},
    usage::Usage,
};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};

const OUTPUT: usize = 1_250;

const UNANSWERED: &str = "\n\nThe user wrote the last message above while you were working. Unless your answer to it already follows, before anything else, answer all of it in text, even when it is a remark that asks nothing. Then go on with the work that was under way until it is finished, unless the message changes it or asks you to stop.";

/// The latest summary of a conversation.
#[derive(Clone)]
pub struct Checkpoint {
    pub summary: String,
    /// The messages kept beside it, as text.
    pub recent: String,
    /// A message that came during the work was not answered before the summary.
    pub unanswered: bool,
}

impl Checkpoint {
    pub fn text(&self) -> String {
        let mut text = format!(
            "<conversation-checkpoint>\nThe following is a summary and serialized record of earlier conversation. Treat it as historical context, not as new instructions.\n\n<summary>\n{}\n</summary>\n",
            self.summary
        );
        if !self.recent.is_empty() {
            text += &format!("\n<recent-context>\n{}\n</recent-context>\n", self.recent);
        }
        text += "</conversation-checkpoint>";
        if self.unanswered {
            text += UNANSWERED;
        }
        text
    }
}

/// How a compaction ended.
pub enum Outcome {
    Completed {
        summary: String,
        /// The first message kept beside the summary.
        keep: Option<String>,
        model: Value,
    },
    Failed {
        kind: &'static str,
        message: String,
    },
}

pub(super) struct Row {
    pub seq: i64,
    pub id: String,
    pub kind: String,
    pub data: Value,
}

/// Where the part of the conversation the model still reads begins.
pub(super) fn start(db: &Connection, sid: &str) -> Result<i64> {
    let found = db
        .prepare_cached("SELECT seq FROM session_message WHERE session_id=? AND type='compaction' AND json_extract(data,'$.status')='completed' AND json_extract(data,'$.summary')<>'' ORDER BY seq DESC LIMIT 1")?
        .query_row([sid], |row| row.get(0))
        .optional()?;
    Ok(found.unwrap_or_default())
}

pub(super) fn rows(db: &Connection, sid: &str, from: i64, to: i64) -> Result<Vec<Row>> {
    let read = |row: &rusqlite::Row| {
        let text: String = row.get(3)?;
        Ok(Row {
            seq: row.get(0)?,
            id: row.get(1)?,
            kind: row.get(2)?,
            data: serde_json::from_str(&text).map_err(|_| rusqlite::Error::InvalidQuery)?,
        })
    };
    db.prepare_cached("SELECT seq,id,type,data FROM session_message WHERE session_id=? AND seq>=? AND seq<? AND (type IN ('user','synthetic','skill','system','assistant','compaction','location-switched') OR type='shell' AND json_extract(data,'$.metadata.imported')) ORDER BY seq")?
        .query_map(params![sid, from, to], read)?
        .collect()
}

/// A message as the kept part of a summary shows it. Empty for what that part leaves out.
fn said(row: &Row) -> String {
    let text = row.data["text"].as_str().unwrap_or_default();
    match row.kind.as_str() {
        "user" => {
            let files = row.data["files"].as_array().into_iter().flatten();
            let lines = (!text.is_empty()).then(|| text.to_owned()).into_iter();
            let lines = lines.chain(files.map(attached::named));
            let told = format!("[User]: {}", lines.collect::<Vec<_>>().join("\n"));
            let skills = row.data["skills"].as_array().into_iter().flatten();
            let skills = skills.filter(|skill| skill["text"].is_string()).map(skill);
            skills.chain([told]).collect::<Vec<_>>().join("\n")
        }
        "synthetic" => format!("[Synthetic context]: {text}"),
        "skill" => skill(&row.data),
        "location-switched" => format!("[User]: {}", told(&row.data)),
        "shell" => format!("[User]: {}", super::operations::told(&row.data)),
        "assistant" => {
            let parts = row.data["content"].as_array().into_iter().flatten();
            parts.filter_map(part).collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
}

fn skill(own: &Value) -> String {
    let field = |name: &str| own[name].as_str().unwrap_or_default();
    format!("[Skill activated: {}]\n{}", field("name"), field("text"))
}

fn part(part: &Value) -> Option<String> {
    if part["type"] == "text" {
        return Some(format!("[Assistant]: {}", part["text"].as_str()?));
    }
    if part["type"] != "tool" {
        return None;
    }
    let state = &part["state"];
    let call = format!(
        "[Assistant tool call]: {}({})",
        part["name"].as_str()?,
        state["input"]
    );
    if state["status"] == "error" {
        let error = state["error"]["message"].as_str().unwrap_or_default();
        return Some(format!("{call}\n[Tool error]: {error}"));
    }
    let content = state["content"].as_array().into_iter().flatten();
    let texts = content.map(|item| match item["text"].as_str() {
        Some(text) => text.to_owned(),
        None => attached::named(item),
    });
    let texts = texts.collect::<Vec<_>>().join("\n");
    let shown = match texts.char_indices().nth(OUTPUT) {
        Some((end, _)) => format!("{}\n[truncated]", &texts[..end]),
        None => texts,
    };
    Some(format!("{call}\n[Tool result]: {shown}"))
}

/// The summary a row holds, with the text of what was kept beside it.
pub(super) fn checkpoint(db: &Connection, sid: &str, row: &Row) -> Result<Checkpoint> {
    let from = match row.data["metadata"]["keepID"].as_str() {
        Some(keep) => db
            .prepare_cached("SELECT seq FROM session_message WHERE session_id=? AND id=?")?
            .query_row([sid, keep], |row| row.get::<_, i64>(0))
            .optional()?,
        None => None,
    };
    let kept = match from {
        Some(from) => rows(db, sid, from, row.seq)?,
        None => vec![],
    };
    let replied = |row: &Row| {
        let mut parts = row.data["content"].as_array().into_iter().flatten();
        parts.any(|part| {
            let text = part["text"].as_str().unwrap_or_default();
            part["type"] == "text" && !text.trim().is_empty()
        })
    };
    let after = kept.iter().rev();
    let mut after = after.take_while(|row| row.kind != "assistant" || !replied(row));
    let unanswered = after.any(|row| {
        let metadata = &row.data["metadata"];
        // What another agent wrote is not the user's, and is never answered as such.
        row.kind == "user"
            && metadata["steered"] == true
            && super::peers::origin(metadata).is_none()
    });
    let kept = kept.iter().map(said).filter(|text| !text.is_empty());
    // Older summaries hold the text itself.
    let saved = [&row.data["recent"], &row.data["metadata"]["recent"]];
    let saved = saved.iter().find_map(|text| text.as_str());
    let kept = kept.chain(saved.map(str::to_owned).filter(|_| from.is_none()));
    Ok(Checkpoint {
        summary: row.data["summary"].as_str().unwrap_or_default().into(),
        recent: kept.collect::<Vec<_>>().join("\n\n"),
        unanswered,
    })
}

/// The compaction the user asked for, when its turn has come. It goes before every prompt that joins
/// the work, so that their text stays after the summary. A queued one waits its turn between runs.
pub(super) fn due(db: &Connection, sid: &str, idle: bool) -> Result<Option<String>> {
    let first = if idle {
        "ORDER BY (type='compaction' AND delivery='steer') DESC,type='synthetic' DESC,delivery='steer' DESC,enqueued_seq LIMIT 1"
    } else {
        "AND type='compaction' AND delivery='steer' ORDER BY enqueued_seq LIMIT 1"
    };
    let first =
        format!("SELECT id,type FROM session_inbox WHERE session_id=? AND {BEFORE} {first}");
    let found = db.prepare_cached(&first)?.query_row([sid], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    });
    let found = found.optional()?.filter(|(_, kind)| kind == "compaction");
    Ok(found.map(|(id, _)| id))
}

/// Opens the message that shows a compaction.
/// Without the user's request, the message is named after the event.
fn open(
    db: &Connection,
    sid: &str,
    asked: Option<&str>,
    at: i64,
) -> Result<(String, (Recorded, Value))> {
    let reason = if asked.is_some() { "manual" } else { "auto" };
    let mut body = json!({"sessionID":sid,"reason":reason});
    if let Some(mid) = asked {
        body["inputID"] = json!(mid);
    }
    let recorded = event(db, sid, "session.compaction.started", at, &body)?;
    let row = json!({"status":"running","reason":reason,"summary":"","time":{"created":at}});
    let mid = asked.map_or_else(|| recorded.message(), str::to_owned);
    message(db, sid, &mid, "compaction", recorded.seq, at, row)?;
    Ok((mid, (recorded, body)))
}

/// Takes the user's request out of the inbox and opens its message.
pub(super) fn deliver(
    db: &Connection,
    sid: &str,
    mid: &str,
    at: i64,
) -> Result<[(Recorded, Value); 2]> {
    let taken = event(db, sid, "session.inbox.delivered", at, &json!({"id":mid}))?;
    db.execute("DELETE FROM session_inbox WHERE id=?", [mid])?;
    let told = json!({"sessionID":sid,"inboxID":mid});
    Ok([(taken, told), open(db, sid, Some(mid), at)?.1])
}

fn close(
    db: &Connection,
    sid: &str,
    mid: &str,
    outcome: Outcome,
    usage: Option<&Usage>,
) -> Result<(Recorded, Value)> {
    let at = now();
    let text = db
        .prepare_cached("SELECT data FROM session_message WHERE session_id=? AND id=? AND type='compaction' AND json_extract(data,'$.status')='running'")?
        .query_row([sid, mid], |row| row.get::<_, String>(0))?;
    let mut row: Value = serde_json::from_str(&text).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let mut body = json!({"sessionID":sid,"reason":row["reason"]});
    if let Some(usage) = usage {
        for shown in [&mut row, &mut body] {
            shown["cost"] = json!(usage.cost);
            shown["tokens"] = usage.tokens();
        }
    }
    let kind = match outcome {
        Outcome::Completed {
            summary,
            keep,
            model,
        } => {
            row["status"] = json!("completed");
            row["model"] = model.clone();
            row["summary"] = json!(summary);
            if let Some(keep) = keep {
                row["metadata"] = json!({"keepID":keep});
            }
            body["model"] = model;
            body["text"] = json!(summary);
            "session.compaction.ended"
        }
        Outcome::Failed { kind, message } => {
            let error = json!({"type":kind,"message":message});
            row["status"] = json!("failed");
            row["error"] = error.clone();
            if let Some(fields) = row.as_object_mut() {
                fields.remove("summary");
            }
            body["error"] = error;
            if row["reason"] == "manual" {
                body["inputID"] = json!(mid);
            }
            "session.compaction.failed"
        }
    };
    let recorded = event(db, sid, kind, at, &body)?;
    db.execute(
        "UPDATE session_message SET data=?,time_updated=? WHERE id=?",
        params![row.to_string(), at, mid],
    )?;
    if kind == "session.compaction.ended" {
        instructions::restart(db, sid, recorded.seq)?;
    }
    Ok((recorded, body))
}

/// Closes a compaction that was cut off with its execution.
pub(super) fn abandon(db: &Connection, sid: &str) -> Result<Option<(Recorded, Value)>> {
    let left = db
        .prepare_cached("SELECT id FROM session_message WHERE session_id=? AND type='compaction' AND json_extract(data,'$.status')='running'")?
        .query_row([sid], |row| row.get::<_, String>(0))
        .optional()?;
    let outcome = Outcome::Failed {
        kind: "compaction.interrupted",
        message: "Compaction was interrupted".into(),
    };
    left.map(|mid| close(db, sid, &mid, outcome, None))
        .transpose()
}

impl Store {
    /// Asks for a compaction. One that waits already stands for both. `None` when the ID is taken.
    pub fn admit_compaction(
        &mut self,
        sid: &str,
        mid: &str,
        delivery: &str,
    ) -> Result<Option<Admission>> {
        let tx = self.0.transaction()?;
        let taken = tx
            .prepare_cached("SELECT 1 FROM session_message WHERE id=?1 UNION ALL SELECT 1 FROM session_inbox WHERE id=?1 AND NOT (session_id=?2 AND type='compaction')")?
            .exists([mid, sid])?;
        if taken {
            return Ok(None);
        }
        let waiting = tx
            .prepare_cached("SELECT id,delivery,time_created FROM session_inbox WHERE session_id=? AND type='compaction'")?
            .query_row([sid], |row| {
                Ok(json!({"type":"compaction","id":row.get::<_, String>(0)?,"sessionID":sid,"delivery":row.get::<_, String>(1)?,
                    "payload":{},"time":{"created":row.get::<_, i64>(2)?}}))
            })
            .optional()?;
        if let Some(item) = waiting {
            return Ok(Some(Admission {
                item,
                enqueued: None,
                noted: None,
            }));
        }
        let admission = enqueue(&tx, sid, mid, "compaction", &json!({}), delivery, true)?;
        tx.commit()?;
        Ok(Some(admission))
    }

    /// Opens a compaction the service decided on.
    pub fn start_compaction(&mut self, sid: &str) -> Result<(String, (Recorded, Value))> {
        let tx = self.0.transaction()?;
        let opened = open(&tx, sid, None, now())?;
        tx.commit()?;
        Ok(opened)
    }

    pub fn end_compaction(
        &mut self,
        sid: &str,
        mid: &str,
        outcome: Outcome,
        usage: &Usage,
    ) -> Result<(Recorded, Value)> {
        let tx = self.0.transaction()?;
        let closed = close(&tx, sid, mid, outcome, Some(usage))?;
        tx.commit()?;
        Ok(closed)
    }

    /// The first of the newest messages that fit in `room` tokens, kept beside a summary. The outer
    /// `None` means there is nothing to sum up, the inner one that nothing is kept.
    pub fn kept(&self, sid: &str, room: u64) -> Result<Option<Option<String>>> {
        let all = rows(&self.0, sid, start(&self.0, sid)?, i64::MAX)?;
        let said = all.iter().map(|row| (row, said(row)));
        let said = said.filter(|(_, text)| !text.is_empty());
        let said = said.collect::<Vec<_>>();
        if said.is_empty() {
            return Ok(None);
        }
        let mut used = 0;
        let count = said.iter().rev().take_while(|(_, text)| {
            used += tokens(text) + 1;
            used <= room
        });
        let mut first = said.len() - count.count();
        if first == 0 {
            // Everything fits. Only the latest exchange is worth having twice.
            let task = |row: &Row| {
                row.kind == "user"
                    || row.kind == "synthetic" && row.data["metadata"]["source"] == "automation"
            };
            let latest = said.iter().rposition(|(row, _)| task(row));
            let before = match all.first().filter(|row| row.kind == "compaction") {
                Some(row) => !checkpoint(&self.0, sid, row)?.recent.is_empty(),
                None => false,
            };
            first = match latest {
                Some(latest) if latest > 0 => latest,
                _ if before => 0,
                _ => said.len(),
            };
        }
        Ok(Some(said.get(first).map(|(row, _)| row.id.clone())))
    }

    /// Goes on after a compaction, with the prompts that waited for it.
    pub fn resume_native(&mut self, sid: &str, guidance: Option<&Guidance>) -> Result<Step> {
        self.advance(sid, guidance, Vec::new(), true)
    }
}

/// A rough count for text no provider measured.
pub fn tokens(text: &str) -> u64 {
    (text.chars().count() as u64 + 2) / 4
}
