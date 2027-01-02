//! What a client does to a conversation besides writing to it: change what waits, copy it, and
//! record the commands the user runs in it.
use super::{
    Store, attached, binders, claude, compare,
    conversation::{Recorded, event, event_as, id, message, now},
    goals, instructions, permissions, plans, points, pulls, remarks, resume, tasks,
};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};

/// A copy that works for the conversation it comes from.
pub struct Branch {
    pub key: String,
    pub title: String,
    pub agent: String,
    pub model: Value,
}

pub enum Fork {
    Made {
        row: Value,
        recorded: Recorded,
        body: Value,
    },
    /// The message to stop at is not in the conversation.
    Unknown,
    Empty,
}

/// `Name` becomes `Name (fork #1)`, and that one `Name (fork #2)`.
fn copied_title(title: &str) -> String {
    let numbered = title
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once(" (fork #"))
        .and_then(|(name, number)| Some((name, number.parse::<u64>().ok()?)));
    match numbered {
        Some((name, number)) if !name.is_empty() => {
            format!("{name} (fork #{})", number.saturating_add(1))
        }
        _ => format!("{title} (fork #1)"),
    }
}

fn close_shell(
    db: &Connection,
    sid: &str,
    info: &Value,
    output: &Value,
) -> Result<Option<(Recorded, Value)>> {
    let found = db
        .prepare_cached("SELECT id,data FROM session_message WHERE session_id=? AND type='shell' AND json_extract(data,'$.shellID')=?")?
        .query_row(params![sid, info["id"].as_str()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .optional()?;
    let Some((mid, text)) = found else {
        return Ok(None);
    };
    let mut row: Value = serde_json::from_str(&text).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let at = now();
    row["status"] = info["status"].clone();
    if !info["exit"].is_null() {
        row["exit"] = info["exit"].clone();
    }
    row["output"] = output.clone();
    row["time"]["completed"] = json!(at);
    let body = json!({"sessionID":sid,"shell":info,"output":output});
    let recorded = event(db, sid, "session.shell.ended", at, &body)?;
    db.execute(
        "UPDATE session_message SET data=?,time_updated=? WHERE id=?",
        params![row.to_string(), at, mid],
    )?;
    Ok(Some((recorded, body)))
}

/// What stands for output nobody can read any more.
pub fn lost() -> Value {
    let text = "Shell command output is no longer available.";
    json!({"output":text,"cursor":text.len(),"size":text.len(),"truncated":false})
}

/// Closes the commands that were running when the service was cut off.
/// A command the user ran before the conversation came here, as the model is told.
pub(super) fn told(shell: &Value) -> String {
    format!(
        "The following shell command was executed by the user:\n\nCommand:\n{}\n\nOutput:\n{}",
        shell["command"].as_str().unwrap_or_default(),
        shell["output"]["output"].as_str().unwrap_or_default()
    )
}

pub(super) fn abandon_shells(db: &Connection) -> Result<()> {
    let left = db
        .prepare("SELECT message.session_id,event.data FROM session_message message JOIN event ON event.aggregate_id=message.session_id AND event.seq=message.seq WHERE message.type='shell' AND json_extract(message.data,'$.status')='running'")?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>>>()?;
    for (sid, body) in left {
        let mut body: Value =
            serde_json::from_str(&body).map_err(|_| rusqlite::Error::InvalidQuery)?;
        body["shell"]["status"] = json!("killed");
        body["shell"]["time"]["completed"] = json!(now());
        close_shell(db, &sid, &body["shell"], &lost())?;
    }
    Ok(())
}

impl Store {
    /// Deletes a conversation and those it started, with the files only they use. Gives what to tell
    /// clients about each.
    pub fn remove_native(&mut self, sid: &str) -> Result<Vec<(Recorded, Value)>> {
        let family = self.family(sid)?;
        // What is deleted is overwritten, or it could still be read in the file or in its journal.
        self.0.pragma_update(None, "secure_delete", true)?;
        self.0
            .pragma_update_and_check(None, "journal_size_limit", 0, |_| Ok(()))?;
        let tx = self.0.transaction()?;
        let (mut removed, mut unused) = (Vec::new(), Vec::new());
        for kin in family {
            let body = json!({"sessionID":kin.id});
            let recorded = event(&tx, &kin.id, "session.deleted", now(), &body)?;
            removed.push((recorded, body));
            unused.extend(attached::release(&tx, "session_id=?", [&kin.id])?);
            tx.execute("DELETE FROM session_v2 WHERE id=?", [&kin.id])?;
            tx.execute("DELETE FROM event_sequence WHERE aggregate_id=?", [&kin.id])?;
            claude::forget(&tx, &kin.id)?;
            compare::forget(&tx, &kin.id)?;
            goals::forget(&tx, &kin.id)?;
            plans::forget(&tx, &kin.id)?;
            remarks::forget(&tx, &kin.id)?;
            tasks::forget(&tx, &kin.id)?;
            points::forget(&tx, &kin.id)?;
            binders::forget(&tx, &kin.id)?;
            pulls::forget(&tx, &kin.id)?;
            resume::forget(&tx, &kin.id)?;
            permissions::forget(&tx, &kin.id)?;
        }
        tx.commit()?;
        attached::discard(self.1.as_deref(), &unused);
        Ok(removed)
    }

    /// Takes back what was not delivered yet. `None` when it was, or never waited.
    pub fn cancel_native(&mut self, sid: &str, mid: &str) -> Result<Option<(Recorded, Value)>> {
        let tx = self.0.transaction()?;
        if tx.execute(
            "DELETE FROM session_inbox WHERE session_id=? AND id=? AND delivery IN ('steer','queue')",
            [sid, mid],
        )? == 0
        {
            return Ok(None);
        }
        let unused = attached::release(&tx, "session_id=? AND message_id=?", [sid, mid])?;
        let body = json!({"sessionID":sid,"inboxID":mid});
        let recorded = event(&tx, sid, "session.inbox.cancelled", now(), &body)?;
        tx.commit()?;
        attached::discard(self.1.as_deref(), &unused);
        Ok(Some((recorded, body)))
    }

    /// Changes when a message that waits is delivered. `None` when none waits the other way.
    pub fn redeliver_native(
        &mut self,
        sid: &str,
        mid: &str,
        steer: bool,
    ) -> Result<Option<(Recorded, Value)>> {
        let (was, delivery) = if steer {
            ("queue", "steer")
        } else {
            ("steer", "queue")
        };
        let tx = self.0.transaction()?;
        if tx.execute(
            "UPDATE session_inbox SET delivery=?1,wake_on_restart=CASE WHEN ?2 THEN 1 ELSE wake_on_restart END WHERE session_id=?3 AND id=?4 AND delivery=?5",
            params![delivery, steer, sid, mid, was],
        )? == 0
        {
            return Ok(None);
        }
        let body = json!({"sessionID":sid,"inboxID":mid,"delivery":delivery});
        let recorded = event(&tx, sid, "session.inbox.delivery.changed", now(), &body)?;
        tx.commit()?;
        Ok(Some((recorded, body)))
    }

    /// Copies a conversation up to a message, or whole. Work under way stays with the original.
    pub fn fork_native(
        &mut self,
        sid: &str,
        before: Option<&str>,
        branch: Option<&Branch>,
    ) -> Result<Fork> {
        let tx = self.0.transaction()?;
        let boundary = tx
            .prepare_cached("SELECT id,seq FROM session_message WHERE session_id=?1 AND (?2 IS NULL OR id=?2) ORDER BY seq DESC LIMIT 1")?
            .query_row(params![sid, before], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .optional()?;
        let Some((boundary, last)) = boundary else {
            return Ok(match before {
                Some(_) => Fork::Unknown,
                None => Fork::Empty,
            });
        };
        let copied = tx
            .prepare_cached("SELECT max(seq) FROM session_message WHERE session_id=? AND seq<=?")?
            .query_row(params![sid, last - i64::from(before.is_some())], |row| {
                row.get::<_, Option<i64>>(0)
            })?;
        let title = tx.query_row(
            "SELECT coalesce(title,'') FROM session_v2 WHERE id=?",
            [sid],
            |row| row.get::<_, String>(0),
        )?;
        // Without a name, it gets its own with its next prompt.
        let title = match (branch, title.as_str()) {
            (Some(branch), _) => branch.title.clone(),
            (None, "") => title,
            (None, title) => copied_title(title),
        };
        let child = branch.map_or_else(|| id("ses"), |branch| Ok(branch.key.clone()))?;
        let kind = if before.is_some() {
            "before"
        } else {
            "through"
        };
        let boundary = json!({"type":kind,"messageID":boundary});
        let mut body = json!({"sessionID":child,"parentID":sid,"boundary":boundary});
        if let Some(values) = instructions::current(&tx, sid)? {
            body["instructions"] = values.into();
        }
        let at = now();
        let recorded = event(&tx, &child, "session.forked", at, &body)?;
        tx.execute("INSERT INTO session_v2(id,fork_session_id,fork_boundary,project_id,workspace_id,slug,directory,path,title,agent,model,metadata,permission,version,time_created,time_updated) SELECT ?1,id,?2,project_id,workspace_id,?1,directory,path,?3,agent,model,metadata,permission,version,?4,?4 FROM session_v2 WHERE id=?5",params![child,boundary.to_string(),title,at,sid])?;
        if let Some(branch) = branch {
            tx.execute(
                "UPDATE session_v2 SET parent_id=?,agent=?,model=? WHERE id=?",
                params![sid, branch.agent, branch.model.to_string(), child],
            )?;
        }
        // What the account said before may only be shown to the same account.
        tx.execute("INSERT INTO native_session_identity(session_id,provider,signature) SELECT ?,provider,signature FROM native_session_identity WHERE session_id=?",[&*child,sid])?;
        // Clients that follow the events name the copies this way.
        let prefix = recorded.id.replacen("evt_", "msg_", 1);
        if let Some(copied) = copied {
            tx.execute("INSERT INTO session_message(id,session_id,type,seq,time_created,time_updated,data) SELECT ?1||'_'||seq,?2,type,seq,time_created,time_updated,data FROM session_message WHERE session_id=?3 AND seq<=?4 AND NOT (type IN ('shell','compaction') AND json_extract(data,'$.status')='running')",params![prefix,child,sid,copied])?;
            tx.execute("INSERT INTO blob_ref_v2(session_id,message_id,blob_id,seq) SELECT ?1,?2||'_'||message.seq,ref.blob_id,message.seq FROM blob_ref_v2 ref JOIN session_message message ON message.id=ref.message_id WHERE ref.session_id=?3 AND message.session_id=?3 AND message.seq<=?4",params![child,prefix,sid,copied])?;
            // A summary names the first message it kept.
            tx.execute("UPDATE session_message SET data=json_set(session_message.data,'$.metadata.keepID',?1||'_'||kept.seq) FROM session_message kept WHERE session_message.session_id=?2 AND session_message.type='compaction' AND kept.session_id=?3 AND kept.id=json_extract(session_message.data,'$.metadata.keepID')",params![prefix,child,sid])?;
            tx.execute(
                "UPDATE event_sequence SET seq=max(seq,?) WHERE aggregate_id=?",
                params![copied, child],
            )?;
        }
        instructions::fork(&tx, sid, &child, copied, recorded.seq)?;
        instructions::copy_entries(&tx, sid, &child)?;
        tx.commit()?;
        let row = self
            .session(&child)?
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        Ok(Fork::Made {
            row,
            recorded,
            body,
        })
    }

    /// Whether something already has this ID.
    pub fn taken(&self, mid: &str) -> Result<bool> {
        let event = mid.replacen("msg_", "evt_", 1);
        self.0
            .prepare_cached("SELECT 1 FROM session_message WHERE id=?1 UNION ALL SELECT 1 FROM session_inbox WHERE id=?1 UNION ALL SELECT 1 FROM event WHERE id=?2")?
            .exists([mid, &event])
    }

    /// Shows a command the user started.
    pub fn open_shell(
        &mut self,
        sid: &str,
        mid: Option<&str>,
        info: &Value,
    ) -> Result<(Recorded, Value)> {
        let tx = self.0.transaction()?;
        let at = now();
        let body = json!({"sessionID":sid,"shell":info});
        let key = match mid {
            Some(mid) => mid.replacen("msg_", "evt_", 1),
            None => id("evt")?,
        };
        let recorded = event_as(&tx, sid, key, "session.shell.started", at, &body)?;
        let mid = recorded.message();
        let row = json!({"metadata":{"background":true},"shellID":info["id"],"command":info["command"],
            "status":"running","time":{"created":at}});
        message(&tx, sid, &mid, "shell", recorded.seq, at, row)?;
        tx.commit()?;
        Ok((recorded, body))
    }

    pub fn close_shell(
        &mut self,
        sid: &str,
        info: &Value,
        output: &Value,
    ) -> Result<Option<(Recorded, Value)>> {
        let tx = self.0.transaction()?;
        let closed = close_shell(&tx, sid, info, output)?;
        tx.commit()?;
        Ok(closed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_numbered() {
        assert_eq!(copied_title("Plan"), "Plan (fork #1)");
        assert_eq!(copied_title("Plan (fork #9)"), "Plan (fork #10)");
        assert_eq!(copied_title("Plan (fork #x)"), "Plan (fork #x) (fork #1)");
    }

    #[test]
    fn a_summary_does_not_hide_a_message_that_waits_for_its_answer() {
        let thought = json!([{"type":"reasoning","text":"hm"}]);
        let reply = json!([{"type":"text","text":"Yes."}]);
        let mine = json!({"steered":true});
        let note = json!({"steered":true,"sessionOrigin":{"sessionID":"ses_2"}});
        for (content, metadata, waits) in [
            (&thought, &mine, true),
            (&reply, &mine, false),
            (&thought, &json!({}), false),
            (&thought, &note, false),
        ] {
            let profile = tempfile::tempdir().unwrap();
            let path = profile.path().join("interactive.sqlite");
            let mut store = Store::interactive(&path, profile.path(), profile.path()).unwrap();
            let model = json!({"id":"model","providerID":"local"});
            store.create_native("ses_1", "", &model).unwrap();
            let time = json!({"created":1});
            let asked = json!({"text":"a remark","metadata":metadata,"time":time});
            let sum = json!({"status":"completed","summary":"sum","metadata":{"keepID":"msg_a"},"time":time});
            for (seq, mid, kind, row) in [
                (2, "msg_a", "user", asked),
                (
                    3,
                    "msg_b",
                    "assistant",
                    json!({"content":content,"time":time}),
                ),
                (4, "msg_c", "compaction", sum),
            ] {
                message(&store.0, "ses_1", mid, kind, seq, 1, row).unwrap();
            }
            let step = store.native_history("ses_1", None).unwrap();
            let told = step.messages[0]["content"].as_str().unwrap();
            assert_eq!(
                told.contains("before anything else, answer"),
                waits,
                "{told}"
            );
        }
    }

    #[test]
    fn a_copied_summary_keeps_its_own_messages() {
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path().join("interactive.sqlite");
        let mut store = Store::interactive(&path, profile.path(), profile.path()).unwrap();
        let model = json!({"id":"model","providerID":"local"});
        store.create_native("ses_1", "", &model).unwrap();
        let time = json!({"created":1});
        for (seq, mid, kind, row) in [
            (2, "msg_a", "user", json!({"text":"alpha","time":time})),
            (3, "msg_b", "user", json!({"text":"beta","time":time})),
            (
                4,
                "msg_c",
                "compaction",
                json!({"status":"completed","summary":"sum","metadata":{"keepID":"msg_b"},"time":time}),
            ),
            (
                5,
                "msg_d",
                "compaction",
                json!({"status":"running","summary":"","time":time}),
            ),
        ] {
            message(&store.0, "ses_1", mid, kind, seq, 1, row).unwrap();
        }
        let Fork::Made { row, .. } = store.fork_native("ses_1", None, None).unwrap() else {
            panic!("not copied");
        };
        assert_eq!(row["title"], "");
        let child = row["id"].as_str().unwrap();
        store
            .admit_native(child, "msg_e", json!({"text":"gamma"}), "steer", true)
            .unwrap();
        let step = store.next_native(child, None).unwrap().unwrap();
        assert_eq!(step.messages.len(), 2);
        assert_eq!(step.checkpoint.unwrap().recent, "[User]: beta");
        let Fork::Made { row, .. } = store.fork_native("ses_1", Some("msg_a"), None).unwrap()
        else {
            panic!("not copied");
        };
        let child = row["id"].as_str().unwrap();
        assert!(store.next_native(child, None).unwrap().is_none());
        let stranger = store.fork_native(child, Some("msg_a"), None).unwrap();
        assert!(matches!(stranger, Fork::Unknown));
    }

    #[test]
    fn a_command_cut_off_with_the_service_is_closed() {
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path().join("interactive.sqlite");
        let mut store = Store::interactive(&path, profile.path(), profile.path()).unwrap();
        let model = json!({"id":"model","providerID":"local"});
        store.create_native("ses_1", "", &model).unwrap();
        let info = json!({"id":"sh_1","command":"sleep 9","status":"running","time":{"started":1}});
        store.open_shell("ses_1", Some("msg_own"), &info).unwrap();
        assert!(store.taken("msg_own").unwrap());
        assert!(store.recover_native().unwrap().is_empty());
        let shown = store.0.query_row(
            "SELECT data FROM session_message WHERE id='msg_own'",
            [],
            |row| row.get::<_, String>(0),
        );
        let shown: Value = serde_json::from_str(&shown.unwrap()).unwrap();
        assert_eq!(shown["status"], "killed");
        assert_eq!(shown["output"], lost());
    }
}
