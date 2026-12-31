//! What a conversation works toward, under the main server's names.
use super::{
    Store,
    conversation::{Admission, Recorded, enqueue, now},
    kv, revert,
};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The names of `opencode.goal`, as the main server spells them.
pub(super) const PREFIX: &str =
    "plugin:006f00700065006e0063006f00640065002e0067006f0061006c:session:";
/// The last message that set the goal or asked to go on. A reminder is neither.
const MARK: &str = "SELECT max(seq) FROM session_message WHERE session_id=?1 AND type IN ('user','synthetic') AND json_extract(data,'$.metadata.goalID')=?2 AND coalesce(json_extract(data,'$.metadata.reminder'),0)=0";

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Active,
    Paused,
    Complete,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Goal {
    pub id: String,
    pub objective: String,
    pub status: Status,
    /// Why it last changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// How often the model was asked to go on since the goal was set or resumed.
    pub rounds: u32,
    pub max_rounds: u32,
    /// Rounds in a row without progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stalls: Option<u32>,
    /// The start of the service that works on it.
    pub boot: String,
    pub updated_at: i64,
}

impl Goal {
    /// The same goal, changed now. Two changes never have the same time.
    pub fn after(&self, status: Status, reason: Option<String>) -> Self {
        Self {
            status,
            reason,
            updated_at: now().max(self.updated_at + 1),
            ..self.clone()
        }
    }

    fn same(&self, other: &Self) -> bool {
        self.id == other.id && self.status == other.status && self.updated_at == other.updated_at
    }
}

/// What happened since the model was last asked to go on.
pub struct Round {
    /// Whether it did something besides talking.
    pub progress: bool,
    /// What the user wrote meanwhile, oldest first.
    pub users: Vec<String>,
}

fn read(db: &Connection, sid: &str) -> Result<Option<Goal>> {
    let text = db
        .prepare_cached("SELECT value FROM kv WHERE key=?1||?2")?
        .query_row([PREFIX, sid], |row| row.get::<_, String>(0))
        .optional()?;
    // One that cannot be read is none, as for the main server.
    Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
}

fn write(db: &Connection, sid: &str, goal: Option<&Goal>) -> Result<()> {
    let key = format!("{PREFIX}{sid}");
    let Some(goal) = goal else {
        return forget(db, sid);
    };
    let text = serde_json::to_string(goal).map_err(|_| rusqlite::Error::InvalidQuery)?;
    kv::set(db, &key, &text, now()).map(|_| ())
}

/// Forgets the goal of a conversation that is gone.
pub(super) fn forget(db: &Connection, sid: &str) -> Result<()> {
    kv::remove(db, &format!("{PREFIX}{sid}")).map(|_| ())
}

fn mark(db: &Connection, sid: &str, id: &str) -> Result<Option<i64>> {
    db.prepare_cached(MARK)?
        .query_row([sid, id], |row| row.get(0))
}

impl Store {
    pub fn goal(&self, sid: &str) -> Result<Option<Goal>> {
        read(&self.0, sid)
    }

    pub fn set_goal(&self, sid: &str, goal: Option<&Goal>) -> Result<()> {
        write(&self.0, sid, goal)
    }

    /// Changes a goal unless something else did since it was read.
    pub fn change_goal(&mut self, sid: &str, before: &Goal, after: &Goal) -> Result<bool> {
        let tx = self.0.transaction()?;
        if !read(&tx, sid)?.is_some_and(|own| own.same(before)) {
            return Ok(false);
        }
        write(&tx, sid, Some(after))?;
        tx.commit()?;
        Ok(true)
    }

    /// Sets a goal together with the message that tells the model. Nothing happens when it is no longer
    /// as `before`.
    pub fn tell_goal(
        &mut self,
        sid: &str,
        mid: &str,
        payload: &Value,
        delivery: &str,
        goal: &Goal,
        before: Option<&Goal>,
    ) -> Result<Option<Admission>> {
        let tx = self.0.transaction()?;
        if let Some(before) = before
            && !read(&tx, sid)?.is_some_and(|own| own.same(before))
        {
            return Ok(None);
        }
        let noted = revert::commit(&tx, sid)?;
        let mut admission = enqueue(&tx, sid, mid, "synthetic", payload, delivery, true)?;
        admission.noted = noted;
        write(&tx, sid, Some(goal))?;
        tx.commit()?;
        Ok(Some(admission))
    }

    /// Whether something the model has to read waits.
    pub fn input_waits(&self, sid: &str) -> Result<bool> {
        self.0
            .prepare_cached("SELECT 1 FROM session_inbox WHERE session_id=? AND type IN ('user','synthetic','compaction') AND wake_on_restart<>2")?
            .exists([sid])
    }

    /// The same for what is read before the conversation comes to rest.
    pub fn steered(&self, sid: &str) -> Result<bool> {
        self.0
            .prepare_cached("SELECT 1 FROM session_inbox WHERE session_id=? AND delivery='steer'")?
            .exists([sid])
    }

    /// `None` when the message that set the goal is gone.
    pub fn goal_round(&self, sid: &str, id: &str) -> Result<Option<Round>> {
        let Some(mark) = mark(&self.0, sid, id)? else {
            return Ok(None);
        };
        let users = self
            .0
            .prepare_cached("SELECT trim(coalesce(json_extract(data,'$.text'),'')) FROM session_message WHERE session_id=? AND type='user' AND seq>? ORDER BY seq")?
            .query_map(params![sid, mark], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>>>()?;
        let progress = self
            .0
            .prepare_cached("SELECT 1 FROM session_message message WHERE session_id=? AND seq>? AND (type='compaction' AND json_extract(data,'$.status')='completed' OR type='assistant' AND EXISTS (SELECT 1 FROM json_each(message.data,'$.content') part WHERE json_extract(part.value,'$.type')='tool'))")?
            .exists(params![sid, mark])?;
        Ok(Some(Round {
            progress,
            users: users.into_iter().filter(|text| !text.is_empty()).collect(),
        }))
    }

    /// Drops a goal whose message was taken back. Whether it did.
    pub fn reconcile_goal(&mut self, sid: &str) -> Result<bool> {
        let tx = self.0.transaction()?;
        let Some(goal) = read(&tx, sid)? else {
            return Ok(false);
        };
        let pending = tx
            .prepare_cached("SELECT 1 FROM session_inbox WHERE session_id=? AND json_extract(payload,'$.metadata.goalID')=?")?
            .exists([sid, &goal.id])?;
        if pending || mark(&tx, sid, &goal.id)?.is_some() {
            return Ok(false);
        }
        write(&tx, sid, None)?;
        tx.commit()?;
        Ok(true)
    }

    /// Pauses the goals another start of the service worked on.
    pub fn pause_goals(&mut self, boot: &str, reason: &str) -> Result<()> {
        let tx = self.0.transaction()?;
        let left = tx
            .prepare("SELECT substr(key,length(?1)+1) FROM kv WHERE substr(key,1,length(?1))=?1")?
            .query_map([PREFIX], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>>>()?;
        for sid in left {
            let known = "SELECT 1 FROM session_v2 WHERE id=?";
            if !tx.prepare_cached(known)?.exists([&sid])? {
                forget(&tx, &sid)?;
                continue;
            }
            let Some(goal) = read(&tx, &sid)? else {
                continue;
            };
            if goal.status != Status::Active || goal.boot == boot {
                continue;
            }
            // Its conversation is about to go on, and the goal with it.
            let wakes = "SELECT 1 FROM session_inbox WHERE session_id=? AND wake_on_restart=1";
            if tx.prepare_cached(wakes)?.exists([&sid])? {
                let mut kept = goal.clone();
                kept.boot = boot.into();
                write(&tx, &sid, Some(&kept))?;
            } else {
                let paused = goal.after(Status::Paused, Some(reason.into()));
                write(&tx, &sid, Some(&paused))?;
            }
        }
        tx.commit()
    }

    /// When a conversation or one that works for it last said something.
    pub fn last_said(&self, sid: &str) -> Result<i64> {
        self.0
            .prepare_cached(&format!("WITH RECURSIVE family(id) AS (SELECT ?1 UNION SELECT c.id FROM {} JOIN family ON p.id=family.id) SELECT coalesce(max(m.time_updated),0) FROM session_message m JOIN family ON m.session_id=family.id",super::subagents::LINK))?
            .query_row([sid], |row| row.get(0))
    }

    /// Adds a message for the model while it works.
    pub fn remind(&mut self, sid: &str, payload: Value) -> Result<(Recorded, Value)> {
        let tx = self.0.transaction()?;
        let noted = super::conversation::synthetic(&tx, sid, payload, now())?;
        tx.commit()?;
        Ok(noted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn goal(id: &str) -> Goal {
        Goal {
            id: id.into(),
            objective: "Ship".into(),
            status: Status::Active,
            reason: None,
            rounds: 0,
            max_rounds: 50,
            stalls: None,
            boot: "one".into(),
            updated_at: 5,
        }
    }

    #[test]
    fn a_goal_follows_the_message_that_set_it() {
        let profile = tempfile::tempdir().unwrap();
        let dir = profile.path();
        let mut store = Store::interactive(&dir.join("interactive.sqlite"), dir, dir).unwrap();
        let model = json!({"id":"model","providerID":"local"});
        store.create_native("ses_1", "", &model).unwrap();
        let own = goal("g");
        let told = json!({"text":"go","metadata":{"source":"goal","goalID":"g"}});
        store
            .tell_goal("ses_1", "msg_a", &told, "steer", &own, None)
            .unwrap();
        assert!(store.input_waits("ses_1").unwrap());
        assert!(store.goal_round("ses_1", "g").unwrap().is_none());
        assert!(!store.reconcile_goal("ses_1").unwrap());
        store.next_native("ses_1", None).unwrap().unwrap();
        let round = store.goal_round("ses_1", "g").unwrap().unwrap();
        assert!(!round.progress && round.users.is_empty());
        let reminder = json!({"text":"r","metadata":{"goalID":"g","reminder":true}});
        store
            .admit_native("ses_1", "msg_b", json!({"text":" wait "}), "steer", true)
            .unwrap();
        store.resume_native("ses_1", None).unwrap();
        store.remind("ses_1", reminder).unwrap();
        let round = store.goal_round("ses_1", "g").unwrap().unwrap();
        assert_eq!(round.users, ["wait"]);

        // Only the first of two changes to the same state counts.
        let paused = own.after(Status::Paused, Some("Stopped".into()));
        assert!(paused.updated_at > own.updated_at);
        assert!(store.change_goal("ses_1", &own, &paused).unwrap());
        assert!(!store.change_goal("ses_1", &own, &paused).unwrap());

        store.set_goal("ses_1", Some(&goal("g"))).unwrap();
        store.set_goal("ses_gone", Some(&goal("h"))).unwrap();
        store.pause_goals("one", "Restarted").unwrap();
        assert_eq!(store.goal("ses_1").unwrap().unwrap().status, Status::Active);
        assert!(store.goal("ses_gone").unwrap().is_none());
        store.pause_goals("two", "Restarted").unwrap();
        let left = store.goal("ses_1").unwrap().unwrap();
        assert_eq!(left.status, Status::Paused);
        assert_eq!(left.reason.as_deref(), Some("Restarted"));

        store
            .stage_revert("ses_1", &json!({"messageID":"msg_a","files":[]}))
            .unwrap();
        store.commit_revert("ses_1").unwrap();
        assert!(store.reconcile_goal("ses_1").unwrap());
        assert!(store.goal("ses_1").unwrap().is_none());
    }
}
