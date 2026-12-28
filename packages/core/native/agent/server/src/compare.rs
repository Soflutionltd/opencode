//! The answers of several models to one question of a conversation.
use super::{Store, conversation::now, kv};
use rusqlite::{Connection, OptionalExtension, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const PREFIX: &str = "arccode:compare:";

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Rival {
    /// The session that answers.
    pub session: String,
    pub model: Value,
    /// The message with the question.
    pub asked: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Comparison {
    /// What the user wrote.
    pub text: String,
    pub rivals: Vec<Rival>,
}

/// Forgets the comparison of a conversation that is gone.
pub(super) fn forget(db: &Connection, sid: &str) -> Result<()> {
    kv::remove(db, &format!("{PREFIX}{sid}")).map(|_| ())
}

impl Store {
    pub fn comparison(&self, sid: &str) -> Result<Option<Comparison>> {
        let text = self
            .0
            .prepare_cached("SELECT value FROM kv WHERE key=?1||?2")?
            .query_row([PREFIX, sid], |row| row.get::<_, String>(0))
            .optional()?;
        Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
    }

    pub fn set_comparison(&self, sid: &str, found: Option<&Comparison>) -> Result<()> {
        let Some(found) = found else {
            return forget(&self.0, sid);
        };
        let text = serde_json::to_string(found).map_err(|_| rusqlite::Error::InvalidQuery)?;
        kv::set(&self.0, &format!("{PREFIX}{sid}"), &text, now()).map(|_| ())
    }

    /// The last reply to a message of a session.
    pub fn reply(&self, sid: &str, asked: &str) -> Result<Option<String>> {
        self.0
            .prepare_cached("SELECT reply.id FROM session_message reply JOIN session_message asked ON asked.id=?2 AND asked.session_id=?1 WHERE reply.session_id=?1 AND reply.type='assistant' AND reply.seq>asked.seq ORDER BY reply.seq DESC LIMIT 1")?
            .query_row([sid, asked], |row| row.get(0))
            .optional()
    }

    /// The last message a model wrote in a conversation.
    pub fn last_reply(&self, sid: &str) -> Result<Option<String>> {
        self.0
            .prepare_cached("SELECT id FROM session_message WHERE session_id=?1 AND type='assistant' ORDER BY seq DESC LIMIT 1")?
            .query_row([sid], |row| row.get(0))
            .optional()
    }
}
