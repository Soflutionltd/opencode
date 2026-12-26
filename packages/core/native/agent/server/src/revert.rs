//! Going back to an earlier message. What followed is hidden first, and only forgotten when the user
//! goes on from there.
use super::{
    Store, attached,
    conversation::{Recorded, event, now},
    instructions, moves,
};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

fn place(db: &Connection, sid: &str, mid: &str) -> Result<Option<i64>> {
    db.prepare_cached("SELECT seq FROM session_message WHERE session_id=? AND id=?")?
        .query_row([sid, mid], |row| row.get(0))
        .optional()
}

/// What was taken back and can still be given back.
pub(super) fn staged(db: &Connection, sid: &str) -> Result<Option<Value>> {
    let text = db
        .prepare_cached("SELECT \"revert\" FROM session_v2 WHERE id=?")?
        .query_row([sid], |row| row.get::<_, Option<String>>(0))
        .optional()?
        .flatten();
    text.map(|text| serde_json::from_str(&text).map_err(|_| rusqlite::Error::InvalidQuery))
        .transpose()
}

fn set(db: &Connection, sid: &str, value: Option<&Value>, at: i64) -> Result<()> {
    db.execute(
        "UPDATE session_v2 SET \"revert\"=?,time_updated=? WHERE id=?",
        params![value.map(Value::to_string), at, sid],
    )?;
    Ok(())
}

/// Forgets the message the user went back to and everything after it.
pub(super) fn commit(db: &Connection, sid: &str) -> Result<Option<(Recorded, Value)>> {
    let Some(revert) = staged(db, sid)? else {
        return Ok(None);
    };
    let to = revert["messageID"].as_str();
    let to = to.ok_or(rusqlite::Error::InvalidQuery)?;
    let boundary = place(db, sid, to)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    let at = now();
    let body = json!({"sessionID":sid,"to":to});
    let recorded = event(db, sid, "session.revert.committed", at, &body)?;
    // The files are deleted when the service starts, since this may still be undone.
    attached::release(db, "session_id=? AND seq>=?", params![sid, boundary])?;
    for query in [
        "DELETE FROM session_message WHERE session_id=? AND seq>=?",
        "DELETE FROM session_inbox WHERE session_id=? AND enqueued_seq>=?",
    ] {
        db.execute(query, params![sid, boundary])?;
    }
    // How the last run that is left ended.
    db.execute("UPDATE session_v2 SET (time_idle,idle_outcome)=(SELECT max(time_created),json_extract(data,'$.outcome') FROM session_message WHERE session_id=?1 AND type='idle' AND seq=(SELECT max(seq) FROM session_message WHERE session_id=?1 AND type='idle')),time_busy=NULL WHERE id=?1",[sid])?;
    instructions::rewind(db, sid, boundary)?;
    set(db, sid, None, at)?;
    Ok(Some((recorded, body)))
}

/// Why a range of messages cannot be compared.
pub enum Range {
    /// The trees at its ends, when files were kept.
    Known {
        from: Option<String>,
        to: Option<String>,
        /// Whether nothing ended it yet.
        open: bool,
        /// Where these steps were made, when the conversation has moved since or before.
        directory: Option<PathBuf>,
    },
    Missing(String),
    /// The name of the end that is wrong, and why.
    Wrong(&'static str, String),
}

impl Store {
    /// Whether something waits that the session may go on with.
    pub fn can_resume(&self, sid: &str) -> Result<bool> {
        Ok(staged(&self.0, sid)?.is_none()
            && self
                .0
                .prepare_cached(
                    "SELECT 1 FROM session_inbox WHERE session_id=? AND wake_on_restart=1",
                )?
                .exists([sid])?)
    }

    pub fn staged_revert(&self, sid: &str) -> Result<Option<Value>> {
        staged(&self.0, sid)
    }

    /// The files changed after a message, each with the tree it had before. `None` without that
    /// message. Those of a folder the conversation has left stay as they are.
    pub fn changed_since(&self, sid: &str, mid: &str) -> Result<Option<BTreeMap<String, String>>> {
        let Some(boundary) = place(&self.0, sid, mid)? else {
            return Ok(None);
        };
        let mut query = self.0.prepare_cached("SELECT file.value,json_extract(message.data,'$.snapshot.start') FROM session_message message, json_each(message.data,'$.snapshot.files') file WHERE message.session_id=? AND message.type='assistant' AND message.seq>max(?,(SELECT coalesce(max(seq),0) FROM session_message WHERE session_id=message.session_id AND type='location-switched')) AND json_extract(message.data,'$.snapshot.start') IS NOT NULL ORDER BY message.seq")?;
        let mut files = BTreeMap::new();
        for row in query.query_map(params![sid, boundary], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })? {
            let (file, tree) = row?;
            files.entry(file).or_insert(tree);
        }
        Ok(Some(files))
    }

    pub fn stage_revert(&mut self, sid: &str, revert: &Value) -> Result<(Recorded, Value)> {
        let tx = self.0.transaction()?;
        let at = now();
        let body = json!({"sessionID":sid,"revert":revert});
        let recorded = event(&tx, sid, "session.revert.staged", at, &body)?;
        set(&tx, sid, Some(revert), at)?;
        tx.commit()?;
        Ok((recorded, body))
    }

    pub fn clear_revert(&mut self, sid: &str) -> Result<(Recorded, Value)> {
        let tx = self.0.transaction()?;
        let at = now();
        let body = json!({"sessionID":sid});
        let recorded = event(&tx, sid, "session.revert.cleared", at, &body)?;
        set(&tx, sid, None, at)?;
        tx.commit()?;
        Ok((recorded, body))
    }

    pub fn commit_revert(&mut self, sid: &str) -> Result<Option<(Recorded, Value)>> {
        let tx = self.0.transaction()?;
        let done = commit(&tx, sid)?;
        tx.commit()?;
        Ok(done)
    }

    /// The trees around the work that answered a message, or all messages up to another one. Work goes
    /// from the first prompt after the session was idle until it is idle again.
    pub fn worked(&self, sid: &str, from: Option<&str>, to: Option<&str>) -> Result<Range> {
        let db = &self.0;
        let one = |query: &str, seq: i64| {
            db.prepare_cached(query)?
                .query_row(params![sid, seq], |row| row.get::<_, Option<i64>>(0))
        };
        let mut ends = [None, None];
        for (index, (name, wanted)) in [("from", from), ("to", to)].into_iter().enumerate() {
            let Some(mid) = wanted else { continue };
            let found = db
                .prepare_cached("SELECT type,seq FROM session_message WHERE session_id=? AND id=?")?
                .query_row([sid, mid], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })
                .optional()?;
            match found {
                None => return Ok(Range::Missing(mid.into())),
                Some((kind, seq)) if kind == "user" => ends[index] = Some(seq),
                Some(_) => {
                    let text = format!("Message {mid} is not a user message");
                    return Ok(Range::Wrong(name, text));
                }
            }
        }
        const LAST: &str =
            "SELECT max(seq) FROM session_message WHERE session_id=? AND type='user' AND seq<=?";
        let first = match ends[0] {
            None => one(LAST, i64::MAX)?,
            known => known,
        };
        let Some(first) = first else {
            return Ok(Range::Known {
                from: None,
                to: None,
                open: false,
                directory: None,
            });
        };
        let last = ends[1].unwrap_or(first);
        if last < first {
            let text = "The last message comes before the first one";
            return Ok(Range::Wrong("to", text.into()));
        }
        const IDLE: &str =
            "SELECT max(seq) FROM session_message WHERE session_id=? AND type='idle' AND seq<?";
        const PROMPT: &str =
            "SELECT min(seq) FROM session_message WHERE session_id=? AND type='user' AND seq>?";
        const END: &str =
            "SELECT min(seq) FROM session_message WHERE session_id=? AND type='idle' AND seq>?";
        let before = one(IDLE, first)?.unwrap_or(-1);
        let start = one(PROMPT, before)?.unwrap_or(first);
        let end = one(END, last)?;
        let last = end.unwrap_or(i64::MAX);
        let steps = db
            .prepare_cached("SELECT min(seq),max(seq) FROM session_message WHERE session_id=? AND type='assistant' AND seq>? AND seq<?")?
            .query_row(params![sid, start, last], |row| {
                Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?))
            })?;
        let directory = match steps {
            (Some(first), Some(last)) => match moves::place(db, sid, first, last)? {
                Ok(directory) => directory,
                Err(()) => {
                    let text = "Turn range spans a location change";
                    return Ok(Range::Wrong("to", text.into()));
                }
            },
            _ => None,
        };
        let tree = |query: &str| {
            db.prepare_cached(query)?
                .query_row(params![sid, start, end.unwrap_or(i64::MAX)], |row| {
                    row.get::<_, Option<String>>(0)
                })
                .optional()
                .map(Option::flatten)
        };
        Ok(Range::Known {
            from: tree(
                "SELECT json_extract(data,'$.snapshot.start') tree FROM session_message WHERE session_id=? AND type='assistant' AND seq>? AND seq<? AND tree IS NOT NULL ORDER BY seq LIMIT 1",
            )?,
            to: tree(
                "SELECT json_extract(data,'$.snapshot.end') tree FROM session_message WHERE session_id=? AND type='assistant' AND seq>? AND seq<? AND tree IS NOT NULL ORDER BY seq DESC LIMIT 1",
            )?,
            open: end.is_none(),
            directory,
        })
    }
}
