//! Taking a conversation to another folder. While the model works it waits in the inbox, and what was
//! said after it stays behind it.
use super::{
    Store,
    conversation::{Recorded, event, id, message, now},
    revert,
};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};
use std::path::PathBuf;

/// What waits in front of the next move of its kind, for queries on `session_inbox`.
pub(super) const BEFORE: &str = "type<>'move' AND enqueued_seq<coalesce((SELECT min(other.enqueued_seq) FROM session_inbox other WHERE other.session_id=session_inbox.session_id AND other.type='move' AND other.delivery=session_inbox.delivery),9223372036854775807)";

/// The move whose turn has come. A queued one waits its turn between runs.
pub(super) fn due(db: &Connection, sid: &str, idle: bool) -> Result<Option<(String, Value)>> {
    let found = db
        .prepare_cached("SELECT id,type,payload FROM session_inbox WHERE session_id=? AND (delivery='steer' OR ?) ORDER BY delivery='steer' DESC,enqueued_seq LIMIT 1")?
        .query_row(params![sid, idle], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .optional()?;
    let Some((mid, _, payload)) = found.filter(|(_, kind, _)| kind == "move") else {
        return Ok(None);
    };
    let payload = serde_json::from_str(&payload).map_err(|_| rusqlite::Error::InvalidQuery)?;
    Ok(Some((mid, payload)))
}

/// What the model is told about a move.
pub(super) fn told(message: &Value) -> String {
    let directory = message["location"]["directory"].as_str();
    let directory = directory.unwrap_or_default();
    format!("The working directory has been changed to {directory}.")
}

fn apply(db: &Connection, sid: &str, payload: &Value) -> Result<(Recorded, Value)> {
    let at = now();
    let previous = db.query_row(
        "SELECT directory,project_id,path FROM session_v2 WHERE id=?",
        [sid],
        |row| {
            let (directory, project) = (row.get::<_, String>(0)?, row.get::<_, String>(1)?);
            let mut place = json!({"location":{"directory":directory},"projectID":project});
            if let Some(path) = row.get::<_, Option<String>>(2)? {
                place["subpath"] = json!(path);
            }
            Ok(place)
        },
    )?;
    let mut body = payload.clone();
    body["sessionID"] = json!(sid);
    let recorded = event(db, sid, "session.moved", at, &body)?;
    let mut row = payload.clone();
    row["previous"] = previous;
    row["time"] = json!({"created":at});
    let mid = recorded.id.replacen("evt_", "msg_", 1);
    message(db, sid, &mid, "location-switched", recorded.seq, at, row)?;
    db.execute(
        "UPDATE session_v2 SET directory=?,project_id=?,path=?,time_updated=? WHERE id=?",
        params![
            payload["location"]["directory"].as_str(),
            payload["projectID"].as_str(),
            payload["subpath"].as_str(),
            at,
            sid
        ],
    )?;
    Ok((recorded, body))
}

impl Store {
    /// Makes the move whose turn has come, and returns what clients are told.
    pub fn take_move(&mut self, sid: &str, idle: bool) -> Result<Vec<(Recorded, Value)>> {
        let tx = self.0.transaction()?;
        let Some((mid, payload)) = due(&tx, sid, idle)? else {
            return Ok(vec![]);
        };
        let delivered = event(
            &tx,
            sid,
            "session.inbox.delivered",
            now(),
            &json!({"id":mid}),
        )?;
        tx.execute("DELETE FROM session_inbox WHERE id=?", [&mid])?;
        let moved = apply(&tx, sid, &payload)?;
        tx.commit()?;
        let body = json!({"sessionID":sid,"inboxID":mid});
        Ok(vec![(delivered, body), moved])
    }

    /// Moves a conversation at rest. It replaces the moves that wait.
    pub fn move_now(&mut self, sid: &str, payload: &Value) -> Result<Vec<(Recorded, Value)>> {
        let tx = self.0.transaction()?;
        let waiting = tx
            .prepare_cached("SELECT id FROM session_inbox WHERE session_id=? AND type='move' ORDER BY enqueued_seq")?
            .query_map([sid], |row| row.get(0))?
            .collect::<Result<Vec<String>>>()?;
        let mut told = Vec::new();
        for mid in waiting {
            tx.execute("DELETE FROM session_inbox WHERE id=?", [&mid])?;
            let body = json!({"sessionID":sid,"inboxID":mid});
            told.push((
                event(&tx, sid, "session.inbox.cancelled", now(), &body)?,
                body,
            ));
        }
        // What was taken back is given up: its files are in the folder left behind.
        told.extend(revert::commit(&tx, sid)?);
        told.push(apply(&tx, sid, payload)?);
        tx.commit()?;
        Ok(told)
    }

    /// Leaves a move for the end of the step, or of the work when queued.
    pub fn admit_move(
        &mut self,
        sid: &str,
        payload: &Value,
        delivery: &str,
    ) -> Result<super::conversation::Admission> {
        let tx = self.0.transaction()?;
        let mid = id("msg")?;
        let admission =
            super::conversation::enqueue(&tx, sid, &mid, "move", payload, delivery, true)?;
        tx.commit()?;
        Ok(admission)
    }

    /// The conversations started by this one in the folder it works in.
    pub fn children_beside(&self, sid: &str) -> Result<Vec<String>> {
        self.0
            .prepare_cached("SELECT child.id FROM session_v2 child JOIN session_v2 parent ON parent.id=child.parent_id AND parent.directory=child.directory WHERE parent.id=?")?
            .query_map([sid], |row| row.get(0))?
            .collect()
    }
}

/// The folder where the steps between two points were made. `Err` when there are several.
pub(super) fn place(
    db: &Connection,
    sid: &str,
    first: i64,
    last: i64,
) -> Result<std::result::Result<Option<PathBuf>, ()>> {
    let one = |query: &str, bounds: [i64; 2]| {
        db.prepare_cached(query)?
            .query_row(params![sid, bounds[0], bounds[1]], |row| {
                row.get::<_, String>(0)
            })
            .optional()
    };
    const WITHIN: &str = "SELECT id FROM session_message WHERE session_id=? AND type='location-switched' AND seq>? AND seq<? LIMIT 1";
    if one(WITHIN, [first, last])?.is_some() {
        return Ok(Err(()));
    }
    const BEFORE: &str = "SELECT json_extract(data,'$.location.directory') FROM session_message WHERE session_id=? AND type='location-switched' AND seq>? AND seq<? ORDER BY seq DESC LIMIT 1";
    const AFTER: &str = "SELECT json_extract(data,'$.previous.location.directory') FROM session_message WHERE session_id=? AND type='location-switched' AND seq>? AND seq<? ORDER BY seq LIMIT 1";
    let known = match one(BEFORE, [-1, first])? {
        None => one(AFTER, [first, i64::MAX])?,
        known => known,
    };
    Ok(Ok(known.map(PathBuf::from)))
}
