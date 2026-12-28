//! One revision of an engine names one source of it.
//!
//! An engine is built and published only when its revision is new, so a change of what it is built
//! from without a new revision would leave published bytes that come from other sources. What each
//! is built from is recorded in `scripts/guardrails/*-inputs.txt`, as the hashes git gives files.
use super::{
    Report,
    arch::{packages, place},
};
use crate::{
    re,
    repo::{Failed, Repo},
    scan::{balanced, line_at},
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const BROWSER: &str = "scripts/guardrails/engine-inputs.txt";
const BROWSER_INSTALLER: &str = "crates/browser-pane/src/installer.rs";
const OFFICE: &str = "scripts/guardrails/office-engine-inputs.txt";
const OFFICE_INSTALLER: &str = "features/office/src/engine/installer.rs";
const OFFICE_PLACES: [&str; 3] = [
    "apps/office-engine",
    "crates/office-preview",
    "crates/office-protocol",
];

/// A revision, and the hash of each file.
type Record = (u32, BTreeMap<String, String>);

struct Engine {
    name: &'static str,
    constant: &'static str,
    installer: &'static str,
    record: &'static str,
    places: Vec<String>,
}

pub fn browser(repo: &Repo, args: &[String]) -> Result<Report, Failed> {
    let engine = Engine {
        name: "engine-revision",
        constant: "ENGINE_REVISION",
        installer: BROWSER_INSTALLER,
        record: BROWSER,
        places: sources(repo)?,
    };
    engine.check(repo, args)
}

pub fn office(repo: &Repo, args: &[String]) -> Result<Report, Failed> {
    let engine = Engine {
        name: "office-engine-revision",
        constant: "OFFICE_ENGINE_REVISION",
        installer: OFFICE_INSTALLER,
        record: OFFICE,
        places: OFFICE_PLACES.map(str::to_owned).to_vec(),
    };
    engine.check(repo, args)
}

impl Engine {
    fn revision(&self, repo: &Repo) -> Result<u32, Failed> {
        let start = format!("pub const {}: u32 = ", self.constant);
        let text = repo.read(self.installer)?;
        let found = text
            .lines()
            .find_map(|line| line.strip_prefix(&start)?.strip_suffix(';')?.parse().ok());
        found.ok_or_else(|| format!("cannot read {} from {}", self.constant, self.installer))
    }

    /// The recorded revision and files.
    fn recorded(&self, repo: &Repo) -> Result<Option<Record>, Failed> {
        let Some(text) = repo.find(self.record)? else {
            return Ok(None);
        };
        let (mut revision, mut files) = (None, BTreeMap::new());
        for line in text
            .lines()
            .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        {
            match line.split_once(' ') {
                Some(("revision", number)) => revision = number.parse().ok(),
                Some((hash, path)) if hash.len() == 40 => {
                    _ = files.insert(path.to_owned(), hash.to_owned())
                }
                _ => return Err(format!("{}: cannot read `{line}`", self.record)),
            }
        }
        let revision = revision.ok_or_else(|| format!("{}: no revision", self.record))?;
        Ok(Some((revision, files)))
    }

    fn check(&self, repo: &Repo, args: &[String]) -> Result<Report, Failed> {
        let mut report = Report::default();
        if args.first().is_some_and(|arg| arg == "--list") {
            report.lines.clone_from(&self.places);
            return Ok(report);
        }
        let Self {
            name,
            constant,
            record,
            ..
        } = self;
        let revision = self.revision(repo)?;
        let files = repo
            .hashes(&self.places)?
            .into_iter()
            .collect::<BTreeMap<_, _>>();
        let old = self.recorded(repo)?;
        let known = old.as_ref().map(|(_, files)| files);
        let names = files
            .keys()
            .chain(known.into_iter().flat_map(BTreeMap::keys))
            .collect::<BTreeSet<_>>();
        let changed = names
            .into_iter()
            .filter(|path| files.get(*path) != known.and_then(|known| known.get(*path)));
        let changed = changed.collect::<Vec<_>>();
        let bumped = old.as_ref().is_none_or(|(old, _)| *old != revision);
        let again = format!("scripts/guardrails.sh {name} --write");

        if args.first().is_some_and(|arg| arg == "--write") {
            // The reason ends in the record, where a review sees it.
            let reason = args.iter().position(|arg| arg == "--same-revision");
            let reason = reason
                .and_then(|at| args.get(at + 1))
                .map_or("", |reason| reason.trim());
            if old.is_some() && bumped && changed.is_empty() {
                return Err(format!(
                    "{name}: {constant} is now {revision}, but nothing the engine is built from changed"
                ));
            }
            if !bumped && !changed.is_empty() && reason.is_empty() {
                return Err(format!(
                    "{name}: the engine's sources changed but {constant} is still {revision}; change it first, or add --same-revision \"<why its bytes may stay the same>\""
                ));
            }
            let mut text = format!(
                "# Written by `{again}`: what the engine is built from.\n# Inputs: {}\n",
                self.places.join(", ")
            );
            if !bumped && !changed.is_empty() {
                text += &format!("# same-revision: {reason}\n");
            }
            text += &format!("revision {revision}\n");
            text.extend(files.iter().map(|(path, hash)| format!("{hash} {path}\n")));
            repo.write(record, &text)?;
            report.say(format!(
                "{name}: recorded {} files at {constant} {revision} in {record}",
                files.len()
            ));
            return Ok(report);
        }
        let mut shown = changed
            .iter()
            .take(5)
            .map(|path| path.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        if changed.len() > 5 {
            shown += &format!(" and {} more", changed.len() - 5);
        }
        match (&old, bumped, changed.is_empty()) {
            (None, ..) => report.error(format!("{record} is missing: run `{again}` and commit it")),
            (Some(_), false, true) => report.say(format!(
                "{name}: ok ({constant} {revision}; {} files under {} match {record})",
                files.len(),
                self.places.join(", ")
            )),
            (Some(_), false, false) => report.error(format!(
                "the engine's sources changed ({shown}) but {constant} is still {revision} ({}); change it, then run `{again}`",
                self.installer
            )),
            (Some((old, _)), true, true) => report.error(format!(
                "{constant} went from {old} to {revision} but nothing the engine is built from changed ({}); undo that, or make the change it is for",
                self.places.join(", ")
            )),
            (Some((old, _)), true, false) => report.error(format!(
                "{constant} went from {old} to {revision} with {} changed file(s): run `{again}` and commit the record",
                changed.len()
            )),
        }
        Ok(report)
    }
}

/// Where the browser engine's sources are: its crate, the crates of the repository it is built
/// with, and the files these take from elsewhere with `#[path]` or `include!`.
///
/// What a `build.rs` reads by itself is only covered inside these crates.
fn sources(repo: &Repo) -> Result<Vec<String>, Failed> {
    let list = |own: &Value| own.as_array().cloned().unwrap_or_default();
    let (mut folders, mut files) = (BTreeSet::new(), BTreeSet::new());
    let mut todo = vec!["apps/browser-engine".to_owned()];
    while let Some(folder) = todo.pop() {
        if !folders.insert(folder.clone()) {
            continue;
        }
        let manifest = format!("{folder}/Cargo.toml");
        if re!(r#"(?m)^\[(?:patch|replace)\b[^\[]*\bpath\s*="#).is_match(&repo.read(&manifest)?) {
            return Err(format!(
                "{manifest}: a crate replaced by one of a folder is not followed"
            ));
        }
        let own = packages(repo, &manifest)?.into_iter();
        let own = own.filter(|own| place(repo, &own["manifest_path"]).as_ref() == Some(&manifest));
        for own in own {
            let needed = list(&own["dependencies"])
                .into_iter()
                .filter(|own| own["kind"] != "dev");
            todo.extend(needed.filter_map(|own| place(repo, &own["path"])));
            for target in list(&own["targets"]) {
                let shapes =
                    |kind: &Value| !["test", "bench", "example"].iter().any(|own| kind == own);
                if list(&target["kind"]).iter().any(shapes) {
                    files.extend(place(repo, &target["src_path"]));
                }
            }
        }
    }
    let within = |path: &str| {
        folders.iter().any(|dir| {
            path.strip_prefix(dir.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        })
    };
    let args = ["--"]
        .into_iter()
        .chain(folders.iter().map(String::as_str))
        .collect::<Vec<_>>();
    files.extend(
        repo.list(&args)?
            .into_iter()
            .filter(|path| path.ends_with(".rs") && repo.exists(path)),
    );
    let (mut todo, mut seen) = (files.into_iter().collect::<Vec<_>>(), BTreeSet::new());
    while let Some(path) = todo.pop() {
        if seen.insert(path.clone()) && path.ends_with(".rs") {
            todo.extend(taken(repo, &path, within(&path))?);
        }
    }
    let outside = seen
        .into_iter()
        .filter(|path| !within(path))
        .collect::<Vec<_>>();
    Ok(folders.iter().cloned().chain(outside).collect())
}

/// The files that a Rust file takes in by their path.
fn taken(repo: &Repo, path: &str, within: bool) -> Result<Vec<String>, Failed> {
    let text = repo.read(path)?;
    let code = crate::scan::strip_rust(&text, false);
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    let mut found = Vec::new();
    let mut follow = |at: usize, what: &str, written: &str| {
        let at = format!("{path}:{}", line_at(&code, at));
        let name = written
            .trim()
            .strip_prefix('"')
            .and_then(|own| own.strip_suffix('"'));
        let name =
            name.ok_or_else(|| format!("{at}: cannot follow {what} without its literal path"))?;
        let mut parts = folder.split('/').collect::<Vec<_>>();
        for part in name.split('/') {
            match part {
                "." | "" => {}
                ".." => _ = parts.pop(),
                part => parts.push(part),
            }
        }
        let target = parts.join("/");
        if !repo.exists(&target) {
            return Err(format!(
                "{at}: {what} points at {target}, which does not exist"
            ));
        }
        found.push(target);
        Ok(())
    };
    // `#[path = ".."]` and `#[cfg_attr(.., path = "..")]`.
    let mut placed = BTreeSet::new();
    for own in re!(r"#\[").find_iter(&code) {
        let Some((inside, end)) = balanced(&code, own.end() - 1) else {
            continue;
        };
        if let Some(name) =
            re!(r"^\s*(?:path|cfg_attr\s*\([\s\S]*,\s*path)\s*=\s*([^,)]*)").captures(inside)
        {
            follow(own.start(), "#[path]", &name[1])?;
            placed.insert(end);
        }
    }
    for own in re!(r"\binclude(?:_str|_bytes)?!\s*[(\[{]").find_iter(&code) {
        let inside = balanced(&code, own.end() - 1).map_or("", |(inside, _)| inside);
        // What the build writes comes from the sources.
        if inside.contains("OUT_DIR") && !inside.contains("..") {
            continue;
        }
        follow(own.start(), "include!", inside.trim().trim_end_matches(','))?;
    }
    // Where the module of a file taken from elsewhere is cannot be known.
    if !within && let Some(own) = re!(r"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*;").find(&code)
    {
        let before = code[..own.start()].trim_end().len();
        if !placed.contains(&before) {
            return Err(format!(
                "{path}:{}: a module of a file taken from elsewhere needs #[path]",
                line_at(&code, own.end())
            ));
        }
    }
    Ok(found)
}
