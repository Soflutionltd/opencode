//! Chats that are not kept. Each works in a folder of its own, which names its project: that is how
//! every list leaves it out. It is erased when it is closed, once nobody uses it any more, and when
//! the service starts.
use super::{Failure, Host, Shared, operations, projects::Opener, unavailable};
use arccode_server::places::PASSING;
use axum::{
    extract::{Path, State},
    http::StatusCode,
};
use std::{
    fs, io,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const AGENT: &str = "arccode-passing";
pub const PROMPT: &str = "This chat is not kept: it is erased when the user leaves it, and nothing of it is remembered. You can search the web, and read what the user attaches. You cannot change files, run commands or use the user's services: when a request needs that, say that it takes a normal chat.";
/// Where their folders are.
pub const FOLDER: &str = "passing";
/// How long one that nobody uses stays.
const REST: Duration = Duration::from_secs(60 * 60);
const EVERY: Duration = Duration::from_secs(5 * 60);

impl Host {
    pub fn passing(&self) -> bool {
        self.project.starts_with(PASSING)
    }
}

fn erase(folder: &std::path::Path) -> io::Result<()> {
    if let Some(parent) = folder.parent()
        && parent.is_symlink()
    {
        return Err(io::Error::other("Unsafe temporary chat directory"));
    }
    if folder.is_symlink() {
        return Err(io::Error::other("Unsafe temporary chat folder"));
    }
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Lets go of the folder, once its conversation is deleted.
pub async fn close(host: &Shared, place: &Shared) -> Result<(), Failure> {
    let project = place.project.clone();
    let closed = host.persist(move |db| db.close_passing(&project).map_err(|_| unavailable()));
    let Some(opener) = host.places.open.as_ref().filter(|_| place.passing()) else {
        return Ok(());
    };
    if closed.await? {
        host.leave(&place.feed.directory);
        super::locked(&host.phones.temporary).remove(&place.feed.directory);
        let folders = [
            place.feed.directory.clone(),
            opener.outputs.join(&place.project),
        ];
        for folder in folders {
            erase(&folder).map_err(|_| unavailable())?;
        }
    }
    Ok(())
}

/// Erases the files of those the service left when it stopped.
pub fn clear(opener: &Opener) -> io::Result<()> {
    for (root, prefix) in [
        (opener.folders.join(FOLDER), ""),
        (opener.outputs.clone(), PASSING),
    ] {
        if root.is_symlink() {
            return Err(io::Error::other("Unsafe temporary chat directory"));
        }
        let entries = match fs::read_dir(root) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.strip_prefix(prefix))
                    .is_some_and(super::identity::uuid)
            {
                erase(&entry.path())?;
            }
        }
    }
    Ok(())
}

/// Erases those left open.
pub async fn follow(host: Shared) {
    loop {
        tokio::time::sleep(EVERY).await;
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let cutoff = now.unwrap_or_default().saturating_sub(REST).as_millis() as i64;
        let Ok(old) = host
            .read(move |db| db.passed(cutoff).map_err(|_| unavailable()))
            .await
        else {
            continue;
        };
        let working = match &host.interactive {
            Some(state) => state.lock().await.working(),
            None => return,
        };
        for sid in old.into_iter().filter(|sid| !working.contains(sid)) {
            let removed = operations::remove(State(host.clone()), Path(sid)).await;
            if !matches!(removed, Ok(StatusCode::NO_CONTENT)) {
                eprintln!("ArcCode could not erase a chat that is not kept");
            }
        }
    }
}
