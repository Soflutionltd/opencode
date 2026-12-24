use crate::encode;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::Serialize;

// Keep stored JSON opaque. Decoding at the host preserves object order, numeric
// representation, and the caller's handling of damaged legacy entries.
pub fn get(db: &Connection, key: &str) -> Result<String> {
    let value = db
        .prepare_cached("SELECT value FROM kv WHERE key=?1")?
        .query_row([key], |row| row.get::<_, String>(0))
        .optional()?;
    encode(&value)
}

pub fn set(db: &Connection, key: &str, value: &str, now: i64) -> Result<String> {
    db.prepare_cached(
        "INSERT INTO kv(key,value,time_created,time_updated) VALUES(?1,?2,?3,?3)
        ON CONFLICT(key) DO UPDATE SET value=excluded.value,time_updated=excluded.time_updated",
    )?
    .execute(params![key, value, now])?;
    Ok("null".into())
}

pub fn remove(db: &Connection, key: &str) -> Result<String> {
    db.prepare_cached("DELETE FROM kv WHERE key=?1")?
        .execute([key])?;
    Ok("null".into())
}

pub fn claim(db: &Connection, key: &str, owner: &str, now: i64, until: i64) -> Result<String> {
    let changed = db
        .prepare_cached(
            "INSERT INTO kv(key,value,time_created,time_updated)
        VALUES(?1,json_object('owner',?2,'until',?3),?4,?4)
        ON CONFLICT(key) DO UPDATE SET value=excluded.value,time_updated=excluded.time_updated
        WHERE json_extract(kv.value,'$.owner')=?2 OR json_extract(kv.value,'$.until')<=?4",
        )?
        .execute(params![key, owner, until, now])?;
    encode(&(changed == 1))
}

pub fn release(db: &Connection, key: &str, owner: &str) -> Result<String> {
    db.prepare_cached("DELETE FROM kv WHERE key=?1 AND json_extract(value,'$.owner')=?2")?
        .execute([key, owner])?;
    Ok("null".into())
}

fn prefix_end(prefix: &str) -> Option<String> {
    prefix.char_indices().rev().find_map(|(pos, character)| {
        let next = match character {
            char::MAX => return None,
            '\u{d7ff}' => '\u{e000}',
            _ => char::from_u32(character as u32 + 1)?,
        };
        let mut end = String::from(&prefix[..pos]);
        end.push(next);
        Some(end)
    })
}

#[derive(Serialize)]
struct Entry {
    key: String,
    value: String,
}

#[derive(Serialize)]
struct Scan {
    entries: Vec<Entry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<String>,
}

pub fn scan(db: &Connection, prefix: &str, after: Option<&str>, limit: usize) -> Result<String> {
    let limit = limit.clamp(1, 1000);
    let end = prefix_end(prefix);
    let lower = after.filter(|key| *key >= prefix);
    let bound = if lower.is_some() { ">" } else { ">=" };
    let upper = if end.is_some() { "AND key<?3" } else { "" };
    let sql_limit = u32::try_from(limit).map_err(|_| rusqlite::Error::InvalidQuery)? as i64 + 1;
    let mut statement = db.prepare_cached(&format!(
        "SELECT key,value FROM kv WHERE key{bound}?1 {upper} ORDER BY key LIMIT ?2"
    ))?;
    let read = |row: &rusqlite::Row<'_>| {
        Ok(Entry {
            key: row.get(0)?,
            value: row.get(1)?,
        })
    };
    let start = lower.unwrap_or(prefix);
    let rows = match end {
        Some(end) => statement.query_map(params![start, sql_limit, end], read)?,
        None => statement.query_map(params![start, sql_limit], read)?,
    };
    let mut entries = rows.collect::<Result<Vec<_>>>()?;
    let next = if entries.len() > limit {
        entries.pop();
        entries.last().map(|entry| entry.key.clone())
    } else {
        None
    };
    encode(&Scan { entries, next })
}
