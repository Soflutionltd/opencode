//! What a review of a conversation's changes found.
use super::{Store, conversation::now, kv};
use rusqlite::{Connection, OptionalExtension, Result};
use serde::{Deserialize, Serialize};

const PREFIX: &str = "arccode:review:";

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Remark {
    pub id: String,
    pub file: String,
    /// In the file as it was reviewed.
    pub line: u32,
    /// What that line held, to find it again once the file changed.
    #[serde(default)]
    pub code: String,
    pub kind: String,
    pub text: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    /// The session that does it.
    pub session: String,
    /// The files it was given.
    pub files: Vec<String>,
    pub remarks: Vec<Remark>,
}

fn read(db: &Connection, sid: &str) -> Result<Option<Review>> {
    let text = db
        .prepare_cached("SELECT value FROM kv WHERE key=?1||?2")?
        .query_row([PREFIX, sid], |row| row.get::<_, String>(0))
        .optional()?;
    Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
}

/// Forgets the review of a conversation that is gone.
pub(super) fn forget(db: &Connection, sid: &str) -> Result<()> {
    kv::remove(db, &format!("{PREFIX}{sid}")).map(|_| ())
}

impl Store {
    pub fn review(&self, sid: &str) -> Result<Option<Review>> {
        read(&self.0, sid)
    }

    pub fn set_review(&self, sid: &str, review: Option<&Review>) -> Result<()> {
        let Some(review) = review else {
            return forget(&self.0, sid);
        };
        let text = serde_json::to_string(review).map_err(|_| rusqlite::Error::InvalidQuery)?;
        kv::set(&self.0, &format!("{PREFIX}{sid}"), &text, now()).map(|_| ())
    }

    /// What the user last wrote in a conversation.
    pub fn last_words(&self, sid: &str) -> Result<Option<String>> {
        self.0
            .prepare_cached("SELECT json_extract(data,'$.text') FROM session_message WHERE session_id=? AND type='user' ORDER BY seq DESC LIMIT 1")?
            .query_row([sid], |row| row.get(0))
            .optional()
    }

    /// Changes the review of a conversation, when it has one.
    pub fn change_review(&mut self, sid: &str, change: impl FnOnce(&mut Review)) -> Result<bool> {
        let tx = self.0.transaction()?;
        let Some(mut review) = read(&tx, sid)? else {
            return Ok(false);
        };
        change(&mut review);
        let text = serde_json::to_string(&review).map_err(|_| rusqlite::Error::InvalidQuery)?;
        kv::set(&tx, &format!("{PREFIX}{sid}"), &text, now())?;
        tx.commit()?;
        Ok(true)
    }
}
