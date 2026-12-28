//! How sources are laid out in folders: names that share a prefix belong in a folder, and a
//! folder does not hold too many files.
use super::{Ratchet, Report, listed};
use crate::{
    re,
    repo::{Failed, Repo},
};
use std::collections::{BTreeMap, BTreeSet};

const SOFT: usize = 40;
const HARD: usize = 60;
const LIST: &str = "scripts/folder-shape-exceptions.txt";

struct Named<'a> {
    rust: bool,
    stem: &'a str,
}

pub fn check(repo: &Repo, args: &[String]) -> Result<Report, Failed> {
    let options = Ratchet::read(args)?;
    let source = re!(r"\.(?:rs|tsx?|swift)$");
    let skipped = re!(
        r"(?:^|/)(?:node_modules|vendor|vendored|third_party|target|dist|build|\.build|out|generated|__generated__|gen|fixtures?|Pods|DerivedData)/|\.d\.ts$|\.(?:generated|gen|g|pb)\.(?:rs|tsx?|swift)$|_generated\.rs$"
    );
    let test = re!(
        r"(?:^|/)(?:tests?|benches|e2e|__tests__)/|(?:^|/)[^/]*Tests/|(?:^|/)tests?\.rs$|_tests?\.rs$|\.(?:test|spec)\.tsx?$|Tests\.swift$"
    );
    let (mut dirs, mut folders) = (BTreeSet::new(), BTreeMap::<&str, Vec<&str>>::new());
    for path in &repo.files {
        dirs.extend(path.match_indices('/').map(|(at, _)| &path[..at]));
        if source.is_match(path) && !skipped.is_match(path) && !test.is_match(path) {
            let (dir, name) = path.rsplit_once('/').unwrap_or((".", path));
            folders.entry(dir).or_default().push(name);
        }
    }
    // How many files each problem has, and what to do.
    let mut found = BTreeMap::<String, (usize, String)>::new();
    for (folder, names) in &folders {
        if names.len() > SOFT {
            found.insert(
                format!("{folder}/"),
                (names.len(), "group into capability subfolders".into()),
            );
        }
        let programs = re!(r"(?:^|/)(?:examples|benches|bin)$").is_match(folder);
        let stems = names.iter().filter_map(|name| {
            let (stem, end) = name.rsplit_once('.')?;
            match end {
                "rs" if !programs => Some(Named { rust: true, stem }),
                "ts" | "tsx" => Some(Named { rust: false, stem }),
                _ => None,
            }
        });
        let stems = stems.collect::<Vec<_>>();
        let mut families = BTreeMap::<(bool, &str), usize>::new();
        for own in &stems {
            let cut = own.stem.find(|c| c == '_' || (c == '-' && !own.rust));
            if let Some(at) = cut.filter(|at| *at > 0 && *at < own.stem.len() - 1) {
                *families.entry((own.rust, &own.stem[..at])).or_default() += 1;
            }
        }
        for ((rust, prefix), count) in families {
            let base = if *folder == "." {
                prefix.to_owned()
            } else {
                format!("{folder}/{prefix}")
            };
            let anchored = dirs.contains(base.as_str())
                || stems
                    .iter()
                    .any(|own| own.rust == rust && own.stem == prefix);
            if count >= if anchored { 2 } else { 3 } {
                let mark = if rust { '_' } else { '-' };
                found.insert(
                    format!("{base}{mark}*"),
                    (count, format!("move into {prefix}/")),
                );
            }
        }
    }

    let mut ceilings = BTreeMap::new();
    for line in listed(repo, LIST)? {
        let (key, limit) = line.split_once(char::is_whitespace).unwrap_or((&line, ""));
        let whole = key.ends_with(['*', '/']);
        let key = if whole {
            key.to_owned()
        } else {
            format!("{key}/")
        };
        let limit = match limit.trim() {
            "" => usize::MAX,
            limit => limit
                .parse::<usize>()
                .map_err(|_| format!("{LIST}: {line}"))?,
        };
        ceilings.insert(key, limit);
    }
    let mut report = Report::default();
    let limited = |key: &str, count: usize| key.ends_with('*') || count > HARD;
    if options.update {
        let mut kept = BTreeMap::new();
        for (key, (count, _)) in found
            .iter()
            .filter(|(key, (count, _))| limited(key, *count))
        {
            match ceilings.get(key) {
                _ if options.raise => kept.insert(key, *count),
                Some(old) => kept.insert(key, (*count).min(*old)),
                None => {
                    report.say(format!(
                        "not listing new violation {key} ({count}); use --allow-raise"
                    ));
                    None
                }
            };
        }
        let mut text = "# <key> <ceiling>: existing folder-shape violations (see scripts/folder-shape.sh). Ceilings only go down.\n# Refresh with scripts/folder-shape.sh --update-exceptions.\n".to_owned();
        text.extend(kept.iter().map(|(key, count)| format!("{key} {count}\n")));
        repo.write(LIST, &text)?;
        report.say(format!("wrote {LIST} ({} entries)", kept.len()));
        return Ok(report);
    }
    let mut rows = found.iter().collect::<Vec<_>>();
    rows.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(b.0)));
    let mut errors = 0;
    for (key, (count, hint)) in &rows {
        let limit = ceilings.get(*key).copied();
        let line = match limit {
            _ if !limited(key, *count) => {
                format!("{count:>6}  warn   {key} ({hint}, soft limit {SOFT})")
            }
            Some(limit) if *count <= limit => {
                format!("{count:>6}  warn   {key} ({hint}; exception, ceiling {limit})")
            }
            _ => {
                errors += 1;
                let limit = limit.map_or_else(String::new, |limit| format!("; limit {limit}"));
                format!("{count:>6}  ERROR  {key} ({hint}{limit})")
            }
        };
        report.say(line);
    }
    let families = found.keys().filter(|key| key.ends_with('*')).count();
    report.say(format!(
        "folder shape: families: {families}, folders over {SOFT}: {}, errors: {errors}, warnings: {}",
        rows.len() - families,
        rows.len() - errors
    ));
    report.failed = errors > 0 && !options.warn_only;
    Ok(report)
}
