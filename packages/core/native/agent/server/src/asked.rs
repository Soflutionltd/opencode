//! Questions the user had not answered when the service was asked to stop. They are shown again as
//! they were at the next start, without asking the model.
use super::{Store, conversation::now, kv, resume};
use rusqlite::{Connection, OptionalExtension, Result};
use serde_json::Value;

const PREFIX: &str = "arccode:question:";
/// What follows every key that starts with the prefix.
const END: &str = "arccode:question;";

fn read(text: &str) -> Result<Value> {
    serde_json::from_str(text).map_err(|_| rusqlite::Error::InvalidQuery)
}

pub(super) fn forget(db: &Connection, sid: &str) -> Result<()> {
    kv::remove(db, &format!("{PREFIX}{sid}")).map(|_| ())
}

fn kept(db: &Connection) -> Result<Vec<(String, String)>> {
    db.prepare("SELECT substr(key,length(?1)+1),value FROM kv WHERE key>=?1 AND key<?2 ORDER BY time_created,key")?
        .query_map([PREFIX, END], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

/// A conversation that has something else to go on with is told to ask again: its model would
/// otherwise work without the answer. One that is gone asks nothing.
pub(super) fn recover(db: &Connection) -> Result<()> {
    let known = "SELECT 1 FROM session_v2 WHERE id=?";
    let wakes = "SELECT 1 FROM session_inbox WHERE session_id=? AND wake_on_restart=1";
    for (sid, _) in kept(db)? {
        if !db.prepare_cached(known)?.exists([&sid])? {
            forget(db, &sid)?;
        } else if db.prepare_cached(wakes)?.exists([&sid])? {
            forget(db, &sid)?;
            resume::again(db, &sid, None, "")?;
        }
    }
    Ok(())
}

impl Store {
    /// Keeps the questions of a conversation that waited for nothing else. Says whether it did:
    /// other work that was cut short needs its model.
    pub fn keep_questions(&self, sid: &str, forms: &[Value]) -> Result<bool> {
        let db = &self.0;
        if forms.is_empty() || resume::root(db, sid)?.as_deref() != Some(sid) {
            return Ok(false);
        }
        let last = "SELECT data FROM session_message WHERE session_id=? AND type='assistant' ORDER BY seq DESC LIMIT 1";
        let last = db
            .prepare_cached(last)?
            .query_row([sid], |row| row.get::<_, String>(0))
            .optional()?;
        let Some(last) = last else {
            return Ok(false);
        };
        let last = read(&last)?;
        let parts = last["content"].as_array().into_iter().flatten();
        let cut = parts
            .filter(|part| part["state"]["error"]["type"] == "aborted")
            .collect::<Vec<_>>();
        let asks = |part: &&Value| {
            let mut forms = forms.iter();
            forms.any(|form| form["metadata"]["tool"]["id"] == part["id"])
        };
        if cut.len() != forms.len() || !cut.iter().all(asks) {
            return Ok(false);
        }
        let text = Value::from(forms).to_string();
        kv::set(db, &format!("{PREFIX}{sid}"), &text, now())?;
        Ok(true)
    }

    /// The questions to show again, with their conversations.
    pub fn questions(&self) -> Result<Vec<(String, Vec<Value>)>> {
        let kept = kept(&self.0)?.into_iter();
        let kept = kept.map(|(sid, text)| match read(&text)? {
            Value::Array(forms) => Ok((sid, forms)),
            _ => Err(rusqlite::Error::InvalidQuery),
        });
        kept.collect()
    }

    pub fn forget_questions(&self, sid: &str) -> Result<()> {
        forget(&self.0, sid)
    }
}
