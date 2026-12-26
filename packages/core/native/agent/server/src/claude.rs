//! What is kept for conversations with Claude Code, under the main server's names.
use super::{Store, conversation::now, kv};
use rusqlite::{Connection, OptionalExtension, Result};

pub const ID: &str = "claude-agent";
/// The names of `opencode.provider.claude-agent`, as the main server spells them.
pub const PREFIX: &str = "plugin:006f00700065006e0063006f00640065002e00700072006f00760069006400650072002e0063006c0061007500640065002d006100670065006e0074:";

pub fn models() -> String {
    format!("{PREFIX}models")
}

/// Where Claude Code keeps a conversation. Each folder of it has its own.
pub fn record(sid: &str, folder: Option<&str>) -> String {
    let own = format!("{PREFIX}sessions/{sid}");
    folder.map_or(own.clone(), |folder| format!("{own}:{folder}"))
}

impl Store {
    /// Something a provider keeps between starts, as JSON text.
    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.0
            .prepare_cached("SELECT value FROM kv WHERE key=?1")?
            .query_row([key], |row| row.get(0))
            .optional()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        kv::set(&self.0, key, value, now()).map(|_| ())
    }
}

/// Forgets where Claude Code keeps a conversation that is gone, in each of its folders.
pub(super) fn forget(db: &Connection, sid: &str) -> Result<()> {
    let own = record(sid, None);
    db.execute(
        "DELETE FROM kv WHERE key=?1 OR substr(key,1,length(?1)+1)=?1||':'",
        [own],
    )?;
    Ok(())
}

/// Forgets all of them: they stay with the service that goes on with these conversations.
pub(super) fn leave(db: &Connection) -> Result<()> {
    let all = format!("{PREFIX}sessions/");
    db.execute("DELETE FROM kv WHERE substr(key,1,length(?1))=?1", [all])?;
    Ok(())
}
