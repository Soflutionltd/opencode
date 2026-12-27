//! Files clients show, looked at again as long as they do. As `packages/core/src/filesystem/file-watch.ts`.
use super::{Shared, events::Feed};
use serde_json::json;
use std::{
    collections::BTreeMap,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant, SystemTime},
};

/// How long a file is looked at after it was last asked for.
const KEPT: Duration = Duration::from_secs(24 * 60 * 60);
const EVERY: Duration = Duration::from_millis(500);
/// How many files a folder can have looked at.
const MOST: usize = 256;

/// What tells that a file changed. None when it is gone.
type Stamp = Option<(SystemTime, u64, u64)>;

struct Watched {
    feed: Feed,
    ends: Instant,
    seen: Stamp,
}

#[derive(Default)]
pub struct Watches {
    /// By folder of the project, since one file can be shown in several.
    known: Mutex<BTreeMap<(PathBuf, PathBuf), Watched>>,
    added: tokio::sync::Notify,
}

fn stamp(file: &Path) -> Stamp {
    let info = std::fs::metadata(file).ok()?;
    Some((info.modified().ok()?, info.len(), info.ino()))
}

impl Watches {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<(PathBuf, PathBuf), Watched>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asked for again, a file is only kept longer.
    pub fn add(&self, feed: &Feed, file: PathBuf) {
        let seen = stamp(&file);
        let ends = Instant::now() + KEPT;
        let key = (feed.directory.clone(), file);
        let mut known = self.lock();
        if let Some(own) = known.get_mut(&key) {
            own.ends = ends;
            return;
        }
        let own = known.iter().filter(|(own, _)| own.0 == key.0);
        if own.clone().count() >= MOST {
            let first = own.min_by_key(|(_, own)| own.ends);
            if let Some(first) = first.map(|(own, _)| own.clone()) {
                known.remove(&first);
            }
        }
        let feed = feed.clone();
        known.insert(key, Watched { feed, ends, seen });
        self.added.notify_one();
    }

    pub fn remove(&self, feed: &Feed, file: PathBuf) {
        self.lock().remove(&(feed.directory.clone(), file));
    }
}

/// Tells clients what changed, until the service stops. Without a file to look at, it waits.
pub async fn follow(host: Shared) {
    let watches = &host.places.watches;
    loop {
        let files = {
            let mut known = watches.lock();
            let now = Instant::now();
            known.retain(|_, own| own.ends > now);
            known.keys().cloned().collect::<Vec<_>>()
        };
        if files.is_empty() {
            watches.added.notified().await;
            continue;
        }
        tokio::time::sleep(EVERY).await;
        let look = move || {
            let each = files.into_iter().map(|key| {
                let now = stamp(&key.1);
                (key, now)
            });
            each.collect::<Vec<_>>()
        };
        let Ok(looked) = tokio::task::spawn_blocking(look).await else {
            continue;
        };
        let mut known = watches.lock();
        for (key, now) in looked {
            let Some(own) = known.get_mut(&key).filter(|own| own.seen != now) else {
                continue;
            };
            own.seen = now;
            let event = if now.is_some() { "change" } else { "unlink" };
            let body = json!({"file":key.1,"event":event});
            own.feed.send("filesystem.changed", &body);
        }
    }
}
