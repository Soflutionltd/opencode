//! File-backed blobs are distinct from session media. Their session ID is a label.
use crate::{
    Store,
    catalog::{Direction, row_value},
};
use rusqlite::{Error, OptionalExtension, Result, params_from_iter};
use serde::Deserialize;
use serde_json::Value;
use std::{fs::File, io, path::Path};

const SELECT: &str = "SELECT id,session_id,hash,mime,bytes,name,width,height,duration_ms,metadata,time_created,time_updated FROM blob_v2";

#[derive(Deserialize)]
pub struct Anchor {
    #[serde(rename = "sessionID")]
    pub session: Option<String>,
    pub mime: Option<String>,
    pub time: i64,
    pub id: String,
    pub direction: Direction,
}

impl Store {
    pub fn blob(&self, id: &str) -> Result<Option<Value>> {
        self.0
            .prepare_cached(&format!("{SELECT} WHERE id=?"))?
            .query_row([id], row_value)
            .optional()
    }

    pub fn blobs(
        &self,
        session: Option<&str>,
        mime: Option<&str>,
        anchor: Option<&Anchor>,
        limit: u32,
    ) -> Result<Vec<Value>> {
        let mut query = format!("{SELECT} WHERE 1");
        let mut args = Vec::<rusqlite::types::Value>::new();
        if let Some(session) = session {
            query.push_str(" AND session_id=?");
            args.push(session.to_owned().into());
        }
        if let Some(mime) = mime {
            query.push_str(" AND substr(mime,1,length(?))=?");
            args.extend([mime.to_owned().into(), mime.to_owned().into()]);
        }
        let previous = anchor.is_some_and(|a| matches!(a.direction, Direction::Previous));
        if let Some(anchor) = anchor {
            query.push_str(if previous {
                " AND (time_created>? OR (time_created=? AND id<?))"
            } else {
                " AND (time_created<? OR (time_created=? AND id>?))"
            });
            args.extend([
                anchor.time.into(),
                anchor.time.into(),
                anchor.id.clone().into(),
            ]);
        }
        query.push_str(if previous {
            " ORDER BY time_created ASC,id DESC LIMIT ?"
        } else {
            " ORDER BY time_created DESC,id ASC LIMIT ?"
        });
        args.push(limit.into());
        let mut rows = self
            .0
            .prepare_cached(&query)?
            .query_map(params_from_iter(args), row_value)?
            .collect::<Result<Vec<_>>>()?;
        if previous {
            rows.reverse()
        }
        Ok(rows)
    }

    pub fn blob_file(&self, hash: &str) -> Result<Option<File>> {
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Ok(None);
        }
        let directory = self
            .1
            .as_deref()
            .ok_or(Error::InvalidPath("blobs".into()))?;
        match open_blob(directory, hash) {
            Ok(file) if file.metadata().is_ok_and(|m| m.is_file()) => Ok(Some(file)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            _ => Err(Error::InvalidQuery),
        }
    }
}

#[cfg(unix)]
fn open_blob(dir: &Path, hash: &str) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let folder = open(dir, flags | OFlags::DIRECTORY, Mode::empty())?;
    Ok(openat(&folder, hash, flags, Mode::empty())?.into())
}

#[cfg(not(unix))]
fn open_blob(dir: &Path, hash: &str) -> io::Result<File> {
    let file = dir.join(hash);
    if !dir.symlink_metadata()?.is_dir() || !file.symlink_metadata()?.is_file() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    File::open(file)
}
