//! Secrets kept in the memory. Notes, their index and their vectors only hold what a secret is for. Its
//! text is encrypted beside them, with a key that stays in the keychain.
use memorypilot_core::{
    db::{arc_mask, arc_open, seal_text},
    secrets,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use std::borrow::Cow;

pub const TAG: &str = "arc:secret";
const KEY: &str = "ARCCODE_MEMORY_KEY";
pub const TABLE: &str = "CREATE TABLE IF NOT EXISTS arc_secrets(id TEXT NOT NULL, sealed TEXT NOT NULL, at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, PRIMARY KEY(id, sealed))";

pub fn marked(tags: &Value) -> bool {
    tags.as_array().is_some_and(|tags| tags.iter().any(|tag| tag == TAG))
}

fn key() -> Result<[u8; 32], String> {
    let text = std::env::var(KEY).map_err(|_| "The keychain gave no key, so secrets cannot be kept or read")?;
    let digits = text.as_bytes();
    if digits.len() != 64 {
        return Err("The key of the memory is damaged".into());
    }
    let mut key = [0; 32];
    for (byte, pair) in key.iter_mut().zip(digits.chunks(2)) {
        let pair = std::str::from_utf8(pair).ok();
        let value = pair.and_then(|pair| u8::from_str_radix(pair, 16).ok());
        *byte = value.ok_or("The key of the memory is damaged")?;
    }
    Ok(key)
}

/// What can be shown of a text and the text encrypted, when it holds a secret.
pub fn hide(text: &str) -> Result<Option<(String, String)>, String> {
    // The engine masks a note the same way, and would keep the value nowhere.
    let shown = match arc_mask(text) {
        Some(Cow::Borrowed(_)) => return Ok(None),
        Some(Cow::Owned(shown)) => Some(shown),
        None => None,
    };
    let (label, value) = seal_text(&key()?, text).ok_or("The secret could not be encrypted")?;
    let clean = |shown: &String| {
        secrets::findings(shown).is_empty() && matches!(arc_mask(shown), Some(Cow::Borrowed(_)))
    };
    let shown = shown.filter(clean).or_else(|| Some(label).filter(clean));
    Ok(Some((shown.ok_or("The secret could not be masked")?, value)))
}

/// The same text when this key opens what another program sealed.
pub fn opens(sealed: &str) -> Result<String, String> {
    arc_open(&key()?, sealed).ok_or_else(|| "The key does not open a secret".into())
}

fn database() -> Result<Connection, String> {
    let path = std::env::var_os("MEMORYPILOT_DB").ok_or("Missing project database")?;
    let db = Connection::open(path).map_err(|error| error.to_string())?;
    let wait = std::time::Duration::from_secs(5);
    db.busy_timeout(wait).map_err(|error| error.to_string())?;
    db.execute_batch(TABLE).map_err(|error| error.to_string())?;
    Ok(db)
}

pub fn keep(id: &str, sealed: &str) -> Result<(), String> {
    let kept = database()?.execute("INSERT INTO arc_secrets(id,sealed) VALUES(?1,?2)", params![id, sealed]);
    kept.map(|_| ()).map_err(|error| format!("The note was saved without its secret: {error}"))
}

pub fn open(id: &str) -> Result<Option<Vec<String>>, String> {
    let db = database()?;
    let fail = |error: rusqlite::Error| error.to_string();
    let known = db.query_row("SELECT 1 FROM arc_secrets WHERE id=?1", [id], |_| Ok(())).optional();
    if known.map_err(fail)?.is_none() {
        return Ok(None);
    }
    let mut kept = db.prepare("SELECT sealed FROM arc_secrets WHERE id=?1 ORDER BY at DESC, rowid DESC LIMIT 3").map_err(fail)?;
    let values = kept.query_map([id], |row| row.get::<_, String>(0)).map_err(fail)?;
    values.map(|own| opens(&own.map_err(fail)?)).collect::<Result<_, _>>().map(Some)
}
