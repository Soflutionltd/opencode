//! The tasks of a conversation that coordinates others.
use super::{Store, conversation::now, kv};
use rusqlite::{Connection, OptionalExtension, Result};
use serde::{Deserialize, Serialize};

const PREFIX: &str = "arccode:tasks:";

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Todo,
    Doing,
    Checking,
    Done,
    Blocked,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub title: String,
    pub status: Status,
    /// The subagent that does it.
    #[serde(rename = "sessionID", default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// What came out of it, or what blocks it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Forgets the tasks of a conversation that is gone.
pub(super) fn forget(db: &Connection, sid: &str) -> Result<()> {
    kv::remove(db, &format!("{PREFIX}{sid}")).map(|_| ())
}

impl Store {
    pub fn tasks(&self, sid: &str) -> Result<Vec<Task>> {
        let text = self
            .0
            .prepare_cached("SELECT value FROM kv WHERE key=?1||?2")?
            .query_row([PREFIX, sid], |row| row.get::<_, String>(0))
            .optional()?;
        let tasks = text.and_then(|text| serde_json::from_str(&text).ok());
        Ok(tasks.unwrap_or_default())
    }

    pub fn set_tasks(&self, sid: &str, tasks: &[Task]) -> Result<()> {
        if tasks.is_empty() {
            return forget(&self.0, sid);
        }
        let text = serde_json::to_string(tasks).map_err(|_| rusqlite::Error::InvalidQuery)?;
        kv::set(&self.0, &format!("{PREFIX}{sid}"), &text, now()).map(|_| ())
    }
}
