//! The pointer's cursor follows the official app: the arrow on controls, another one only where
//! its source gives one. Each place that sets one is in the list with the line that justifies it:
//! a `.cursor(..)` by the shapes it names (`dynamic` when it names none), a text link `.link(..)`
//! and selectable text `.selectable(..)`. The list is exact, not a ceiling.
use super::Report;
use crate::{
    re,
    repo::{Failed, Repo},
    scan::{balanced, line_at},
};
use std::collections::{BTreeMap, BTreeSet};

const LIST: &str = "scripts/cursor-allow.txt";
/// The terminal's own `cursor` is the caret of its grid.
const SKIPPED: [&str; 4] = [
    "crates/terminal/",
    "crates/ureq-web/",
    "apps/browser-engine/",
    "apps/office-engine/",
];

pub fn check(repo: &Repo, args: &[String]) -> Result<Report, Failed> {
    // The lines of each `path | kind`.
    let mut found = BTreeMap::<String, Vec<usize>>::new();
    let sources = repo
        .sources
        .iter()
        .filter(|own| !SKIPPED.iter().any(|dir| own.path.starts_with(dir)));
    for own in sources.filter(|own| {
        [".cursor", ".link", ".selectable"]
            .iter()
            .any(|name| own.text.contains(name))
    }) {
        let code = own.clean();
        for call in re!(r"\.(cursor|link|selectable)\s*\(").captures_iter(code) {
            let Some(all) = call.get(0) else { continue };
            let mut kind = call[1].to_owned();
            if kind == "cursor" {
                let body = balanced(code, all.end() - 1).map_or("", |(body, _)| body);
                // Without an argument it reads the caret of a text or a list.
                if body.trim().is_empty() {
                    continue;
                }
                let mut seen = BTreeSet::new();
                let names = re!(r"\bCursor::([A-Z][A-Za-z]*)").captures_iter(body);
                let names = names
                    .map(|name| name[1].to_owned())
                    .filter(|name| seen.insert(name.clone()));
                kind = names.collect::<Vec<_>>().join("+");
                if kind.is_empty() {
                    kind = "dynamic".into();
                }
            }
            found
                .entry(format!("{} | {kind}", own.path))
                .or_default()
                .push(line_at(code, all.start()));
        }
    }
    let mut report = Report::default();
    if args.iter().any(|arg| arg == "--list") {
        report.lines = found
            .iter()
            .map(|(key, lines)| format!("{key} | {} | ?", lines.len()))
            .collect();
        return Ok(report);
    }
    let (mut listed, mut errors) = (BTreeMap::new(), Vec::new());
    for (n, line) in repo.read(LIST)?.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let at = format!("{LIST}:{}", n + 1);
        let mut parts = line.splitn(4, " | ");
        let mut part = || parts.next().unwrap_or_default().trim();
        let (path, kind, count, reason) = (part(), part(), part().parse::<usize>(), part());
        let key = format!("{path} | {kind}");
        match count {
            Ok(1..) if matches!(reason, "" | "?") => errors.push(format!(
                "{at}  no reason: name the official line (or the browser default) that decides this cursor"
            )),
            Ok(1..) if listed.contains_key(&key) => errors.push(format!("{at}  listed twice: {key}")),
            Ok(count @ 1..) => _ = listed.insert(key, count),
            _ => errors.push(format!("{at}  expected `path | kind | count | reason`: {line}")),
        }
    }
    for (key, lines) in &found {
        let (path, kind) = key.split_once(" | ").unwrap_or((key, ""));
        let count = lines.len();
        match listed.get(key) {
            None => errors.push(format!("{path}:{}  `{kind}` is not in {LIST}: the official app shows the arrow unless its source says otherwise; match it, then add `{key} | {count} | <official file:line>`", lines[0])),
            Some(want) if *want != count => {
                let lines = lines.iter().map(usize::to_string).collect::<Vec<_>>().join(", ");
                errors.push(format!("{path}  `{kind}` occurs {count} times (lines {lines}), {LIST} says {want}: check each against the official app and correct the count"));
            }
            Some(_) => {}
        }
    }
    let gone = listed.keys().filter(|key| !found.contains_key(*key));
    errors.extend(gone.map(|key| format!("{LIST}  a line whose calls are gone: remove `{key}`")));
    let calls = found.values().map(Vec::len).sum::<usize>();
    report.say(format!(
        "cursor allow-list: {} entries, {calls} calls, errors: {}",
        found.len(),
        errors.len()
    ));
    errors.iter().for_each(|error| report.error(error));
    Ok(report)
}
