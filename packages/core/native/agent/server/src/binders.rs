//! The projects the user files their chats in. A project only sorts chats: it changes neither where
//! they work nor what they know, and removing it gives them back to the list.
use super::{Store, conversation::now, kv};
use rusqlite::{Connection, OptionalExtension, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const KEY: &str = "arccode:binders";
/// Drafts opened in a project and never sent are forgotten past this many.
const WAITING: usize = 64;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Binder {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    pub created: i64,
}

/// A chat not started yet, known by the folder it will have for itself.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Draft {
    pub directory: String,
    pub project: String,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug)]
#[serde(default)]
pub struct Binders {
    pub projects: Vec<Binder>,
    /// The project of each filed chat.
    pub chats: BTreeMap<String, String>,
    pub drafts: Vec<Draft>,
}

impl Binders {
    pub fn holds(&self, project: &str) -> bool {
        self.projects.iter().any(|own| own.id == project)
    }

    pub fn await_chat(&mut self, directory: String, project: Option<String>) {
        self.drafts.retain(|own| own.directory != directory);
        self.drafts
            .extend(project.map(|project| Draft { directory, project }));
        let extra = self.drafts.len().saturating_sub(WAITING);
        self.drafts.drain(..extra);
    }

    pub fn remove(&mut self, project: &str) {
        self.projects.retain(|own| own.id != project);
        self.chats.retain(|_, own| own != project);
        self.drafts.retain(|own| own.project != project);
    }
}

/// What is kept, with the drafts that became chats since. Unreadable, it is an error: starting over
/// would lose the projects.
fn read(db: &Connection) -> Result<Binders> {
    let text = db
        .prepare_cached("SELECT value FROM kv WHERE key=?1")?
        .query_row([KEY], |row| row.get::<_, String>(0))
        .optional()?;
    let Some(text) = text else {
        return Ok(Binders::default());
    };
    let mut kept: Binders =
        serde_json::from_str(&text).map_err(|_| rusqlite::Error::InvalidQuery)?;
    // A copy of a chat shares its folder: the first one is the draft.
    let mut first = db.prepare_cached(
        "SELECT id FROM session_v2 WHERE directory=?1 AND parent_id IS NULL AND fork_session_id IS NULL ORDER BY time_created,id LIMIT 1",
    )?;
    for draft in std::mem::take(&mut kept.drafts) {
        let started = first
            .query_row([&draft.directory], |row| row.get::<_, String>(0))
            .optional()?;
        match started {
            Some(sid) => {
                kept.chats.entry(sid).or_insert(draft.project);
            }
            None => kept.drafts.push(draft),
        }
    }
    Ok(kept)
}

fn write(db: &Connection, kept: &Binders) -> Result<()> {
    let text = serde_json::to_string(kept).map_err(|_| rusqlite::Error::InvalidQuery)?;
    kv::set(db, KEY, &text, now()).map(|_| ())
}

/// Forgets where a chat that is gone was filed.
pub(super) fn forget(db: &Connection, sid: &str) -> Result<()> {
    let mut kept = read(db)?;
    if kept.chats.remove(sid).is_some() {
        write(db, &kept)?;
    }
    Ok(())
}

impl Store {
    pub fn binders(&self) -> Result<Binders> {
        read(&self.0)
    }

    /// Changes the projects and what they hold. Gives what `change` gives.
    pub fn change_binders<T>(&mut self, change: impl FnOnce(&mut Binders) -> T) -> Result<T> {
        let tx = self.0.transaction()?;
        let mut kept = read(&tx)?;
        let given = change(&mut kept);
        write(&tx, &kept)?;
        tx.commit()?;
        Ok(given)
    }
}
