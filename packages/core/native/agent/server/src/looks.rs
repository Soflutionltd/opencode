//! How the MCP servers of the user are shown, kept once they are gone for the conversations that used them.
use super::{Store, kv};
use rusqlite::{OptionalExtension, Result};
use serde::{Deserialize, Serialize};

const PREFIX: &str = "arccode:look:";
/// What follows every key that starts with the prefix.
const END: &str = "arccode:look;";
/// The newest ones. No one has as many.
const MOST: i64 = 200;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Look {
    pub name: String,
    pub title: String,
    /// What the server said its name is.
    pub said: Option<String>,
    /// A picture as a `data:` address.
    pub icon: Option<String>,
    pub at: i64,
}

impl Store {
    pub fn look(&self, key: &str) -> Result<Option<Look>> {
        let text = self
            .0
            .prepare_cached("SELECT value FROM kv WHERE key=?1||?2")?
            .query_row([PREFIX, key], |row| row.get::<_, String>(0))
            .optional()?;
        Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
    }

    pub fn set_look(&self, key: &str, look: &Look) -> Result<()> {
        let text = serde_json::to_string(look).map_err(|_| rusqlite::Error::InvalidQuery)?;
        kv::set(&self.0, &format!("{PREFIX}{key}"), &text, look.at).map(|_| ())
    }

    /// Each with what the names of its tools start with.
    pub fn looks(&self) -> Result<Vec<(String, Look)>> {
        let mut rows = self.0.prepare_cached(
            "SELECT key,value FROM kv WHERE key>=?1 AND key<?2 ORDER BY time_updated DESC LIMIT ?3",
        )?;
        let rows = rows.query_map((PREFIX, END, MOST), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut found = Vec::new();
        for row in rows {
            let (key, text) = row?;
            // One that cannot be read is found again when its server connects.
            if let Ok(look) = serde_json::from_str(&text) {
                found.push((key[PREFIX.len()..].to_owned(), look));
            }
        }
        Ok(found)
    }
}
