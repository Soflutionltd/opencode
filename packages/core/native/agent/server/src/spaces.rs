use crate::encode;
use rusqlite::{Connection, Error, OptionalExtension, Result, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Deserialize)]
pub struct Change {
    space: String,
    key: String,
    // A missing value must never be treated as an explicit deletion.
    value: serde_json::Value,
}

#[derive(Serialize)]
struct Written {
    space: String,
    key: String,
    value: Option<String>,
    revision: i64,
}

#[derive(Serialize)]
struct Head {
    space: String,
    revision: i64,
}

#[derive(Serialize)]
struct Commit {
    written: Vec<Written>,
    heads: Vec<Head>,
}

fn validate(space: &str) -> Result<()> {
    if space.is_empty()
        || space.len() > 128
        || !space
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    {
        return Err(Error::InvalidQuery);
    }
    Ok(())
}

fn head(db: &Connection, space: &str) -> Result<i64> {
    db.prepare_cached("SELECT coalesce(max(revision),0) FROM space WHERE space=?1")?
        .query_row([space], |row| row.get(0))
}

pub fn epoch(db: &mut Connection, id: &str, reset: bool) -> Result<String> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO space(space,key,value,revision) VALUES('','epoch',?1,0)
        ON CONFLICT(space,key) DO UPDATE SET value=excluded.value WHERE ?2",
        params![id, reset],
    )?;
    let epoch: String = tx.query_row(
        "SELECT value FROM space WHERE space='' AND key='epoch'",
        [],
        |row| row.get(0),
    )?;
    tx.commit()?;
    encode(&epoch)
}

pub fn write(db: &mut Connection, changes: Vec<Change>) -> Result<String> {
    // The writer lock covers both head lookup and mutation. A missing delete
    // consumes no revision, even if the key was already removed in this batch.
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut positions = HashMap::<String, usize>::new();
    let mut commit = Commit {
        written: Vec::with_capacity(changes.len()),
        heads: Vec::new(),
    };
    for Change { space, key, value } in changes {
        validate(&space)?;
        let pos = match positions.get(&space) {
            Some(pos) => *pos,
            None => {
                let pos = commit.heads.len();
                positions.insert(space.clone(), pos);
                commit.heads.push(Head {
                    space: space.clone(),
                    revision: head(&tx, &space)?,
                });
                pos
            }
        };
        let latest = &mut commit.heads[pos].revision;
        let revision = latest.checked_add(1).ok_or(Error::InvalidQuery)?;
        let value = match value {
            serde_json::Value::Null => {
                if tx
                    .prepare_cached(
                        "UPDATE space SET value=NULL,revision=?3
                    WHERE space=?1 AND key=?2 AND value IS NOT NULL",
                    )?
                    .execute(params![space, key, revision])?
                    == 0
                {
                    continue;
                }
                None
            }
            serde_json::Value::String(value) => {
                tx.prepare_cached("INSERT INTO space(space,key,value,revision) VALUES(?1,?2,?3,?4)
                    ON CONFLICT(space,key) DO UPDATE SET value=excluded.value,revision=excluded.revision")?
                    .execute(params![space,key,value,revision])?;
                Some(value)
            }
            _ => return Err(Error::InvalidQuery),
        };
        *latest = revision;
        commit.written.push(Written {
            space,
            key,
            value,
            revision,
        });
    }
    let reply = encode(&commit)?;
    tx.commit()?;
    Ok(reply)
}

pub fn purge(db: &mut Connection, space: &str, limit: u32) -> Result<String> {
    validate(space)?;
    if limit == 0 {
        return Err(Error::InvalidQuery);
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let floor: Option<i64> = tx
        .query_row(
            "SELECT revision FROM space WHERE space=?1 AND value IS NULL
        ORDER BY revision DESC LIMIT 1 OFFSET ?2",
            params![space, limit],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(revision) = floor {
        tx.execute(
            "DELETE FROM space WHERE space=?1 AND value IS NULL AND revision<=?2",
            params![space, revision],
        )?;
        tx.execute(
            "INSERT INTO space(space,key,value,revision) VALUES('',?1,?2,0)
            ON CONFLICT(space,key) DO UPDATE SET value=excluded.value",
            params![format!("floor:{space}"), revision.to_string()],
        )?;
    }
    tx.commit()?;
    Ok("null".into())
}

#[derive(Deserialize)]
pub struct Query {
    pub space: String,
    cursor: Option<String>,
}

enum Cursor {
    Delta(i64),
    Snapshot(i64, i64),
}

fn parse(epoch: &str, cursor: &str) -> Option<Cursor> {
    let revision = |part: &str| {
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse::<i64>()
            .ok()
            .filter(|n| *n <= 9_007_199_254_740_991)
    };
    let suffix = cursor.strip_prefix(epoch)?.strip_prefix('.')?;
    match suffix.split_once('.') {
        None => Some(Cursor::Delta(revision(suffix)?)),
        Some((since, until)) => Some(Cursor::Snapshot(revision(since)?, revision(until)?)),
    }
}

fn valid_delta(db: &Connection, space: &str, since: i64, latest: i64) -> Result<bool> {
    let floor: Option<i64> = db
        .prepare_cached("SELECT CAST(value AS INTEGER) FROM space WHERE space='' AND key=?1")?
        .query_row([format!("floor:{space}")], |row| row.get(0))
        .optional()?;
    Ok(since <= latest && since >= floor.unwrap_or(0))
}

#[derive(Serialize)]
struct Row {
    key: String,
    value: Option<String>,
    revision: i64,
}

fn read(db: &Connection, space: &str, position: Cursor, limit: usize) -> Result<Vec<Row>> {
    let (query, since, until) = match position {
        Cursor::Delta(since) => (
            "SELECT key,value,revision FROM space WHERE space=?1 AND revision>?2
            ORDER BY revision LIMIT ?3",
            since,
            None,
        ),
        Cursor::Snapshot(since, until) => (
            "SELECT key,value,revision FROM space WHERE space=?1 AND value IS NOT NULL
            AND revision>?2 AND revision<=?4 ORDER BY revision LIMIT ?3",
            since,
            Some(until),
        ),
    };
    let sql_limit = u32::try_from(limit).map_err(|_| rusqlite::Error::InvalidQuery)? as i64 + 1;
    let mut statement = db.prepare_cached(query)?;
    let decode = |row: &rusqlite::Row<'_>| {
        Ok(Row {
            key: row.get(0)?,
            value: row.get(1)?,
            revision: row.get(2)?,
        })
    };
    let rows = match until {
        None => statement.query_map(params![space, since, sql_limit], decode)?,
        Some(until) => statement.query_map(params![space, since, sql_limit, until], decode)?,
    };
    rows.collect()
}

#[derive(Serialize)]
struct Entry {
    key: String,
    value: String,
}

#[derive(Serialize)]
pub struct Page {
    space: String,
    epoch: String,
    revision: i64,
    r#type: &'static str,
    entries: Vec<Entry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deleted: Option<Vec<String>>,
    cursor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<String>,
}

pub fn sync(
    db: &mut Connection,
    epoch: &str,
    requests: Vec<Query>,
    budget: usize,
) -> Result<String> {
    let tx = db.transaction()?;
    let pages = read_pages(&tx, epoch, requests, budget)?;
    tx.commit()?;
    encode(&pages)
}

impl Query {
    pub fn valid(&self) -> bool {
        validate(&self.space).is_ok()
    }
}

impl crate::Store {
    pub fn space_pages(&mut self, requests: Vec<Query>, local_epoch: &str) -> Result<Vec<Page>> {
        // Read the epoch and revisions from the same snapshot, including after a reset.
        let tx = self.0.transaction()?;
        let epoch: Option<String> = tx
            .query_row(
                "SELECT value FROM space WHERE space='' AND key='epoch'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let pages = read_pages(&tx, epoch.as_deref().unwrap_or(local_epoch), requests, 500)?;
        tx.commit()?;
        Ok(pages)
    }
}

fn read_pages(
    tx: &Connection,
    epoch: &str,
    requests: Vec<Query>,
    mut budget: usize,
) -> Result<Vec<Page>> {
    let mut pages = Vec::new();
    for Query { space, cursor } in requests {
        if budget == 0 {
            break;
        }
        validate(&space)?;
        let latest = head(tx, &space)?;
        let position = match cursor.as_deref().and_then(|s| parse(epoch, s)) {
            Some(Cursor::Delta(since)) if valid_delta(tx, &space, since, latest)? => {
                Cursor::Delta(since)
            }
            Some(Cursor::Snapshot(since, until)) if since <= until && until <= latest => {
                Cursor::Snapshot(since, until)
            }
            _ => Cursor::Snapshot(0, latest),
        };
        let (kind, until, mut deleted) = match position {
            Cursor::Delta(_) => ("delta", latest, Some(Vec::new())),
            Cursor::Snapshot(_, until) => ("snapshot", until, None),
        };
        let mut rows = read(tx, &space, position, budget)?;
        let more = rows.len() > budget;
        rows.truncate(budget);
        budget -= rows.len();
        let revision = if more {
            rows.last().ok_or(Error::InvalidQuery)?.revision
        } else {
            until
        };
        let cursor = format!("{epoch}.{revision}");
        let next = match (kind, more) {
            ("snapshot", true) => Some(format!("{cursor}.{until}")),
            (_, true) => Some(cursor.clone()),
            (_, false) if latest > until => Some(cursor.clone()),
            _ => None,
        };
        let mut entries = Vec::with_capacity(rows.len());
        for Row { key, value, .. } in rows {
            match value {
                Some(value) => entries.push(Entry { key, value }),
                None => deleted.as_mut().ok_or(Error::InvalidQuery)?.push(key),
            }
        }
        pages.push(Page {
            space,
            epoch: epoch.to_owned(),
            revision,
            r#type: kind,
            entries,
            deleted,
            cursor,
            next,
        });
    }
    Ok(pages)
}

#[derive(Serialize)]
struct CatchUp {
    read: usize,
    covered: i64,
    rows: Option<Vec<Row>>,
}

pub fn catch_up(
    db: &mut Connection,
    epoch: &str,
    space: &str,
    cursor: &str,
    budget: usize,
) -> Result<String> {
    validate(space)?;
    let resync = |read| {
        encode(&CatchUp {
            read,
            covered: 0,
            rows: None,
        })
    };
    let Some(Cursor::Delta(since)) = parse(epoch, cursor) else {
        return resync(0);
    };
    if budget == 0 {
        return resync(0);
    }
    let tx = db.transaction()?;
    if !valid_delta(&tx, space, since, head(&tx, space)?)? {
        return resync(0);
    }
    let rows = read(&tx, space, Cursor::Delta(since), budget)?;
    tx.commit()?;
    if rows.len() > budget {
        return resync(rows.len());
    }
    let covered = rows.last().map_or(since, |r| r.revision);
    encode(&CatchUp {
        read: rows.len(),
        covered,
        rows: Some(rows),
    })
}
