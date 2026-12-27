//! The plan of a conversation: the agent that plans writes it, the user changes and starts it.
use super::{Store, conversation::now, kv};
use rusqlite::{Connection, OptionalExtension, Result};
use serde::{Deserialize, Serialize};

const PREFIX: &str = "arccode:plan:";

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Plan {
    pub text: String,
    /// Grows with each change, so that two of them do not undo each other.
    pub version: u64,
    /// The user changed it since the agent wrote it.
    pub edited: bool,
    pub updated: i64,
    /// When the user last started it as it is.
    pub started: Option<i64>,
}

fn read(db: &Connection, sid: &str) -> Result<Option<Plan>> {
    let text = db
        .prepare_cached("SELECT value FROM kv WHERE key=?1||?2")?
        .query_row([PREFIX, sid], |row| row.get::<_, String>(0))
        .optional()?;
    Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
}

fn write(db: &Connection, sid: &str, plan: &Plan) -> Result<()> {
    let text = serde_json::to_string(plan).map_err(|_| rusqlite::Error::InvalidQuery)?;
    kv::set(db, &format!("{PREFIX}{sid}"), &text, plan.updated).map(|_| ())
}

/// Forgets the plan of a conversation that is gone.
pub(super) fn forget(db: &Connection, sid: &str) -> Result<()> {
    kv::remove(db, &format!("{PREFIX}{sid}")).map(|_| ())
}

impl Store {
    pub fn plan(&self, sid: &str) -> Result<Option<Plan>> {
        read(&self.0, sid)
    }

    /// Replaces the text. The user gives the version that was changed: `None` when it is no longer
    /// the last one.
    pub fn write_plan(
        &mut self,
        sid: &str,
        text: String,
        from: Option<u64>,
    ) -> Result<Option<Plan>> {
        let tx = self.0.transaction()?;
        let last = read(&tx, sid)?.map_or(0, |plan| plan.version);
        if from.is_some_and(|from| from != last) {
            return Ok(None);
        }
        let plan = Plan {
            text,
            version: last + 1,
            edited: from.is_some(),
            updated: now(),
            started: None,
        };
        write(&tx, sid, &plan)?;
        tx.commit()?;
        Ok(Some(plan))
    }

    /// Notes that this version was started, unless it changed since.
    pub fn start_plan(&mut self, sid: &str, version: u64) -> Result<()> {
        let tx = self.0.transaction()?;
        let known = read(&tx, sid)?.filter(|plan| plan.version == version);
        if let Some(mut plan) = known {
            plan.started = Some(now());
            write(&tx, sid, &plan)?;
        }
        tx.commit()
    }

    pub fn drop_plan(&self, sid: &str) -> Result<()> {
        forget(&self.0, sid)
    }
}
