//! Finds files by a few letters of their path. The names are read in the background and kept, so
//! that every letter typed gets its answer at once.
use super::order;
use crate::{Failure, Shared, unavailable};
use indexmap::IndexSet;
use neo_frizbee::{CaseMatching, Config, Match, Matcher, Pattern, PatternConfig};
use std::{
    cmp::Reverse,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use tokio::sync::OwnedMutexGuard;

const FRESH: Duration = Duration::from_secs(10);
/// A folder without version control can hold anything, up to a whole disk.
const LOOSE: usize = 100_000;
/// About the score of two letters.
const PIECE: u32 = 32;
/// Folders of the home folder that macOS asks the user about, or that hold nothing to work on.
const PROTECTED: [&str; 9] = [
    "Music",
    "Pictures",
    "Movies",
    "Downloads",
    "Desktop",
    "Documents",
    "Public",
    "Applications",
    "Library",
];

#[derive(Default)]
struct Names {
    files: Vec<String>,
    /// Each ends with a slash.
    folders: Vec<String>,
}

/// The names of one project.
#[derive(Default)]
pub struct Index {
    /// Held by the one scan that runs.
    scan: Arc<tokio::sync::Mutex<()>>,
    known: Mutex<Option<(Instant, Arc<Names>)>>,
}

impl Index {
    fn known(&self) -> Option<(Instant, Arc<Names>)> {
        let known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        known.clone()
    }
}

fn scan(host: &Shared, turn: OwnedMutexGuard<()>) {
    let directory = &host.feed.directory;
    let home = std::env::var_os("HOME").is_some_and(|home| Path::new(&home) == directory);
    let skipped: &[&str] = if home { &PROTECTED } else { &[] };
    let limit = match super::repository(directory) {
        Some(_) if !home => usize::MAX,
        _ => LOOSE,
    };
    let stopped = || *host.feed.stop.borrow();
    let mut files = arccode_tools::names(directory, skipped, limit, &stopped);
    files.sort_unstable();
    let mut folders = IndexSet::new();
    for file in &files {
        // From the deepest, so that a known one ends the climb.
        for (end, _) in file.rmatch_indices('/') {
            if folders.contains(&file[..=end]) {
                break;
            }
            folders.insert(file[..=end].to_owned());
        }
    }
    let names = Names {
        files,
        folders: folders.into_iter().collect(),
    };
    let known = host.names.known.lock();
    let mut known = known.unwrap_or_else(PoisonError::into_inner);
    *known = Some((Instant::now(), Arc::new(names)));
    drop(turn);
}

async fn names(host: &Shared) -> Result<Arc<Names>, Failure> {
    let lock = host.names.scan.clone();
    if let Some((at, names)) = host.names.known() {
        if at.elapsed() >= FRESH
            && let Ok(turn) = lock.try_lock_owned()
        {
            let host = host.clone();
            tokio::task::spawn_blocking(move || scan(&host, turn));
        }
        return Ok(names);
    }
    let turn = lock.lock_owned().await;
    if let Some((_, names)) = host.names.known() {
        return Ok(names);
    }
    let scanned = host.clone();
    let work = tokio::task::spawn_blocking(move || scan(&scanned, turn));
    work.await.map_err(|_| unavailable())?;
    let (_, names) = host.names.known().ok_or_else(unavailable)?;
    Ok(names)
}

fn config() -> Config {
    let mut config = Config {
        casing: CaseMatching::Ignore,
        ..Config::default()
    };
    config.scoring.matching_case_bonus = 0;
    config
}

/// One word to find. A longer one may hold typing mistakes.
fn pattern(word: &str) -> Pattern {
    let mistakes = match word.chars().count() {
        0..=3 => 0,
        4..=7 => 1,
        _ => 2,
    };
    Pattern::new(word, PatternConfig::default()).max_typos(Some(mistakes))
}

fn name(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    path.rsplit('/').next().unwrap_or(path)
}

/// The best first: what is in the name itself counts twice, and a whole name comes before all.
fn rank<'a>(names: &'a Names, query: &str, kind: Option<Kind>, limit: usize) -> Vec<&'a str> {
    let mut paths = Vec::new();
    if kind != Some(Kind::Directory) {
        paths.extend(names.files.iter().map(String::as_str));
    }
    if kind != Some(Kind::File) {
        paths.extend(names.folders.iter().map(String::as_str));
    }
    let query = query.trim();
    if query.is_empty() {
        paths.sort_by_cached_key(|path| {
            let depth = path.trim_end_matches('/').matches('/').count();
            (depth, order(path))
        });
        paths.truncate(limit);
        return paths;
    }
    let words = query.to_lowercase();
    let words = words.split_whitespace().collect::<Vec<_>>();
    // Every word must be found, in any order.
    let patterns = words.iter().copied().map(pattern).collect::<Vec<_>>();
    let inside = patterns.iter().cloned();
    let mut inside = inside
        .map(|word| Matcher::new(word, &config()))
        .collect::<Vec<_>>();
    let found = Matcher::from_patterns(&patterns, &config()).match_list(&paths);
    let scored = found.into_iter().map(|Match { score, index, .. }| {
        let path = paths[index as usize];
        let name = name(path);
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        if [name, stem]
            .iter()
            .any(|own| own.eq_ignore_ascii_case(query))
        {
            return (Reverse(u32::MAX), path.len(), path);
        }
        let own = inside.iter_mut().filter_map(|word| word.match_one(name, 0));
        let own = own.map(|found| u32::from(found.score)).sum::<u32>();
        // Letters in one piece are worth more than the same ones scattered along the path.
        let plain = path.to_lowercase();
        let pieces = words.iter().filter(|word| plain.contains(*word)).count() as u32;
        let own = own + pieces * PIECE;
        (Reverse(u32::from(score) + own), path.len(), path)
    });
    let mut scored = scored.collect::<Vec<_>>();
    scored.sort_unstable();
    let best = scored.into_iter().take(limit);
    best.map(|(_, _, path)| path).collect()
}

#[derive(serde::Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    File,
    Directory,
}

pub async fn find(
    host: &Shared,
    query: String,
    kind: Option<Kind>,
    limit: usize,
) -> Result<Vec<String>, Failure> {
    let names = names(host).await?;
    let work = tokio::task::spawn_blocking(move || {
        let found = rank(&names, &query, kind, limit).into_iter();
        found.map(String::from).collect()
    });
    work.await.map_err(|_| unavailable())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_come_before_folders_that_only_contain_the_letters() {
        let names = Names {
            files: [
                "main/readme/other.txt",
                "src/main.rs",
                "src/domain/index.ts",
                "docs/Maintenance.md",
                "src/session/prompt.ts",
            ]
            .map(String::from)
            .into(),
            folders: ["main/", "main/readme/", "src/", "src/session/"]
                .map(String::from)
                .into(),
        };
        let find = |query, kind| rank(&names, query, kind, 10);
        assert_eq!(find("main", Some(Kind::File))[0], "src/main.rs");
        assert_eq!(
            find("MAIN", Some(Kind::Directory)),
            ["main/", "main/readme/"]
        );
        assert_eq!(find("promt ses", None)[0], "src/session/prompt.ts");
        assert_eq!(find("sesion", None)[0], "src/session/");
        assert_eq!(find("", Some(Kind::Directory))[..2], ["main/", "src/"]);
        assert!(find("zzz", None).is_empty());
        assert_eq!(rank(&names, "s", None, 2).len(), 2);
    }
}
