//! File-backed server storage. The host migrates the database before opening this connection.
#![forbid(unsafe_code)]

mod asked;
pub mod attached;
pub mod automations;
pub mod binders;
pub mod blobs;
pub mod calls;
pub mod catalog;
pub mod claude;
pub mod compaction;
pub mod compare;
pub mod conversation;
pub mod credentials;
pub mod daily;
pub mod goals;
pub mod history;
pub mod import;
pub mod instructions;
mod kv;
pub mod looks;
pub mod media;
pub mod messages;
pub mod moves;
pub mod operations;
pub mod peers;
pub mod permissions;
pub mod places;
pub mod plans;
pub mod points;
pub mod pulls;
pub mod reading;
mod recovery;
pub mod remarks;
pub mod resume;
pub mod revert;
pub mod schedule;
mod spaces;
pub mod spent;
pub mod stats;
pub mod subagents;
/// What reading or writing the database gives.
pub use rusqlite::Result as Stored;
pub use spaces::{Page as SpacePage, Query as SpaceQuery};
pub mod tasks;
#[cfg(test)]
mod tests;
pub mod titles;
pub mod transcripts;
pub mod transfer;
pub mod usage;
mod websearch;
mod works;
pub mod worktrees;

use rusqlite::{Connection, OpenFlags, Result};
use serde::Deserialize;
use std::{path::Path, time::Duration};

pub struct Store(Connection, Option<std::path::PathBuf>);

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Request {
    Messages {
        selection: messages::Selection,
    },
    LastModel {
        session: String,
    },
    Suspended {},
    Ringing {
        muted: bool,
    },
    ClaimSession {
        id: String,
        now: i64,
    },
    ReleaseSession {
        id: String,
    },
    CountResume {
        id: String,
    },
    Abandon {
        marker: Option<String>,
        keep: Vec<String>,
    },
    Get {
        key: String,
    },
    Set {
        key: String,
        value: String,
        now: i64,
    },
    Remove {
        key: String,
    },
    Scan {
        prefix: String,
        after: Option<String>,
        limit: usize,
    },
    Claim {
        key: String,
        owner: String,
        now: i64,
        until: i64,
    },
    Release {
        key: String,
        owner: String,
    },
    Epoch {
        id: String,
        reset: bool,
    },
    Write {
        changes: Vec<spaces::Change>,
    },
    Purge {
        space: String,
        limit: u32,
    },
    Sync {
        epoch: String,
        requests: Vec<spaces::Query>,
        budget: usize,
    },
    CatchUp {
        epoch: String,
        space: String,
        cursor: String,
        budget: usize,
    },
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        // Never create a database or interpret a file name as a SQLite URI.
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;")?;
        db.prepare("SELECT key,value,time_created,time_updated FROM kv LIMIT 0")?;
        db.prepare("SELECT space,key,value,revision FROM space LIMIT 0")?;
        Ok(Self(db, None))
    }

    pub fn message_rows(
        &mut self,
        selection: messages::Selection,
    ) -> Result<Vec<messages::Message>> {
        messages::select(&mut self.0, selection)
    }

    /// What the model still reads: the last summary and what follows it.
    pub fn context_rows(&mut self, sid: &str) -> Result<Vec<messages::Message>> {
        let from = compaction::start(&self.0, sid)?;
        let session = sid.to_owned();
        messages::select(&mut self.0, messages::Selection::Since { session, from })
    }

    pub fn execute(&mut self, request: &str) -> Result<String> {
        let request: Request =
            serde_json::from_str(request).map_err(|_| rusqlite::Error::InvalidQuery)?;
        let db = &mut self.0;
        match request {
            Request::Messages { selection } => encode(&messages::select(db, selection)?),
            Request::LastModel { session } => messages::last_model(db, &session),
            Request::Suspended {} => recovery::suspended(db),
            Request::Ringing { muted } => recovery::ringing(db, muted),
            Request::ClaimSession { id, now } => recovery::claim(db, &id, now),
            Request::ReleaseSession { id } => recovery::release(db, &id),
            Request::CountResume { id } => recovery::count_resume(db, &id),
            Request::Abandon { marker, keep } => recovery::abandon(db, marker.as_deref(), &keep),
            Request::Get { key } => kv::get(db, &key),
            Request::Set { key, value, now } => kv::set(db, &key, &value, now),
            Request::Remove { key } => kv::remove(db, &key),
            Request::Scan {
                prefix,
                after,
                limit,
            } => kv::scan(db, &prefix, after.as_deref(), limit),
            Request::Claim {
                key,
                owner,
                now,
                until,
            } => kv::claim(db, &key, &owner, now, until),
            Request::Release { key, owner } => kv::release(db, &key, &owner),
            Request::Epoch { id, reset } => spaces::epoch(db, &id, reset),
            Request::Write { changes } => spaces::write(db, changes),
            Request::Purge { space, limit } => spaces::purge(db, &space, limit),
            Request::Sync {
                epoch,
                requests,
                budget,
            } => spaces::sync(db, &epoch, requests, budget),
            Request::CatchUp {
                epoch,
                space,
                cursor,
                budget,
            } => spaces::catch_up(db, &epoch, &space, &cursor, budget),
        }
    }
}

fn encode(value: &impl serde::Serialize) -> Result<String> {
    serde_json::to_string(value).map_err(|_| rusqlite::Error::InvalidQuery)
}
