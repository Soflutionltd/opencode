//! Tables kept by hand, against what they are about: stories, commands, translations, the records
//! of plugins prepared in advance, and what the plugin contract generates.
use super::{Report, prebaked, texts};
use crate::{
    re,
    repo::{Failed, Repo},
    scan::{balanced, literals, split_top, strip_rust},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    process::Command,
};

const STORIES: &str = "apps/desktop/src/stories/order.rs";
const COMMANDS: &str = "apps/desktop/src/shell/commands/order.rs";

/// What the steps found.
#[derive(Default)]
pub struct Found {
    pub notes: Vec<String>,
    pub errors: Vec<String>,
}

pub fn check(repo: &Repo, _: &[String]) -> Result<Report, Failed> {
    let mut found = Found::default();
    stories(repo, &mut found)?;
    commands(repo, &mut found)?;
    texts::app(repo, &mut found)?;
    texts::plugins(repo, &mut found)?;
    prebaked::check(repo, &mut found)?;
    contract(repo, &mut found);
    let mut report = Report::default();
    found
        .notes
        .iter()
        .for_each(|note| report.say(format!("  INFO   {note}")));
    found.errors.iter().for_each(|error| report.error(error));
    report.say(match found.errors.len() {
        0 => "tables check: ok".into(),
        errors => format!("tables check: {errors} error(s)"),
    });
    Ok(report)
}

/// Every story is in the order, and the order names no other.
fn stories(repo: &Repo, found: &mut Found) -> Result<(), Failed> {
    let order = strip_rust(&repo.read(STORIES)?, false);
    let order = re!(r"\bORDER\s*:\s*&\[&str\]\s*=\s*&\[([\s\S]*?)\]\s*;").captures(&order);
    let order =
        literals(&order.ok_or_else(|| format!("{STORIES}: cannot read `ORDER: &[&str]`"))?[1]);
    let mut registered = BTreeMap::<String, &str>::new();
    let mut count = 0;
    for own in repo
        .under("apps/desktop/src/")
        .filter(|own| own.text.contains("STORY_LIST"))
    {
        let (path, code) = (own.path.as_str(), own.code());
        for list in re!(r"\bregister!\s*\([^;]*?\bSTORY_LIST\b[^=]*=\s*\[").find_iter(code) {
            let Some((list, _)) = balanced(code, list.end() - 1) else {
                found.errors.push(format!(
                    "{path}: unbalanced brackets in STORY_LIST register! block"
                ));
                continue;
            };
            let named =
                re!(r#"(?:Story::(?:session|composer)\s*\(\s*|\bpath\s*:\s*)("(?:\\.|[^"\\])*")"#)
                    .captures_iter(list);
            let mut names = named.flat_map(|own| literals(&own[1])).collect::<Vec<_>>();
            // `[story(0), story(1)]`, by their place in `PATHS`.
            let paths = re!(r"\bconst\s+PATHS\s*:\s*\[&str;\s*\d+\]\s*=\s*\[([\s\S]*?)\]\s*;")
                .captures(code);
            if let (true, Some(paths)) = (names.is_empty(), paths) {
                let paths = literals(&paths[1]);
                for call in re!(r"\b[a-z_][a-z0-9_]*\s*\(\s*(\d+)\s*\)").captures_iter(list) {
                    match call[1].parse::<usize>().ok().and_then(|at| paths.get(at)) {
                        Some(name) => names.push(name.clone()),
                        None => found.errors.push(format!(
                            "{path}: STORY_LIST helper index {} out of bounds for PATHS (len {})",
                            &call[1],
                            paths.len()
                        )),
                    }
                }
            }
            if names.is_empty() {
                found.errors.push(format!(
                    "{path}: could not extract story paths from STORY_LIST register! block"
                ));
            }
            for name in names {
                count += 1;
                if !order.contains(&name) {
                    found.errors.push(format!("{path}: story \"{name}\" is registered in STORY_LIST but missing from {STORIES}"));
                }
                if let Some(other) = registered.insert(name.clone(), path) {
                    found.errors.push(format!(
                        "{path}: duplicate story registration \"{name}\" (also in {other})"
                    ));
                }
            }
        }
    }
    let mut seen = BTreeSet::new();
    for name in &order {
        if !seen.insert(name) {
            found
                .errors
                .push(format!("{STORIES}: duplicate story \"{name}\""));
        } else if !registered.contains_key(name) {
            found.errors.push(format!(
                "{STORIES}: story \"{name}\" is listed in ORDER but not registered in STORY_LIST"
            ));
        }
    }
    found.notes.push(format!(
        "stories: {count} registered, {} ordered",
        order.len()
    ));
    Ok(())
}

/// Every command has a place of its own in the order, and every place a command.
fn commands(repo: &Repo, found: &mut Found) -> Result<(), Failed> {
    let order = strip_rust(&repo.read(COMMANDS)?, false);
    let (mut places, mut values) = (BTreeSet::new(), BTreeMap::<u16, Vec<String>>::new());
    for own in re!(r"\bpub\s+const\s+([A-Z0-9_]+)\s*:\s*u16\s*=\s*(\d+)\s*;").captures_iter(&order)
    {
        let value = own[2]
            .parse()
            .map_err(|_| format!("{COMMANDS}: {} is too large", &own[1]))?;
        places.insert(own[1].to_owned());
        values.entry(value).or_default().push(own[1].to_owned());
    }
    for (value, names) in values.iter().filter(|(_, names)| names.len() > 1) {
        found.errors.push(format!(
            "{COMMANDS}: duplicate order value {value} shared by {}",
            names.join(", ")
        ));
    }
    let (mut ids, mut uses, mut count) = (
        BTreeMap::<String, Vec<&str>>::new(),
        BTreeMap::<String, Vec<String>>::new(),
        0,
    );
    for own in repo
        .under("apps/desktop/src/")
        .filter(|own| own.text.contains("CommandEntry"))
    {
        let (path, code) = (own.path.as_str(), own.code());
        for call in re!(r"\bCommandEntry(?:::<[^>]+>)?::(?:from_key|new)\s*\(").find_iter(code) {
            let Some((args, _)) = balanced(code, call.end() - 1) else {
                found
                    .errors
                    .push(format!("{path}: unbalanced parens in {}", call.as_str()));
                continue;
            };
            let args = split_top(args);
            let arg = |at: usize| args.get(at).copied().unwrap_or_default();
            let (id, place) = (arg(0), arg(2));
            count += 1;
            ids.entry(id.to_owned()).or_default().push(path);
            let name = re!(r"^(?:(?:crate::(?:shell::)?)?commands::)?order::([A-Z0-9_]+)$")
                .captures(place);
            let Some(name) = name.map(|own| own[1].to_owned()) else {
                found.errors.push(format!("{path}: command {id} must pass a `commands::order::*` constant (found `{place}`)"));
                continue;
            };
            if !places.contains(&name) {
                found.errors.push(format!(
                    "{path}: command {id} references unknown order constant `order::{name}`"
                ));
            }
            uses.entry(name).or_default().push(format!("{path} ({id})"));
        }
    }
    for (id, paths) in ids.iter().filter(|(_, paths)| paths.len() > 1) {
        found.errors.push(format!(
            "duplicate built-in command id {id} registered in: {}",
            paths.join(", ")
        ));
    }
    for (name, uses) in uses.iter().filter(|(_, uses)| uses.len() > 1) {
        found.errors.push(format!(
            "{COMMANDS}: order::{name} is shared by multiple commands: {}",
            uses.join(", ")
        ));
    }
    for name in places.iter().filter(|name| !uses.contains_key(*name)) {
        found.errors.push(format!(
            "{COMMANDS}: order::{name} is defined but unused by any registered command"
        ));
    }
    found.notes.push(format!(
        "commands: {count} registered, {} unique order slots",
        places.len()
    ));
    Ok(())
}

/// The files that the plugin contract generates. This starts Cargo, and a compiler when the crate
/// of the contract changed.
fn contract(repo: &Repo, found: &mut Found) {
    let args = ["run", "-q", "-p", "opencode-plugin-spec", "--", "--check"];
    match Command::new("cargo")
        .args(args)
        .current_dir(&repo.root)
        .output()
    {
        Err(error) => found.errors.push(format!(
            "opencode-plugin-spec --check: failed to run cargo ({error})"
        )),
        Ok(out) if out.status.success() => {
            found.notes.push(format!(
                "plugin spec: {}",
                String::from_utf8_lossy(&out.stdout).trim()
            ));
        }
        Ok(out) => {
            let detail = String::from_utf8_lossy(&out.stderr)
                .trim()
                .replace('\n', " | ");
            found
                .errors
                .push(format!("opencode-plugin-spec --check failed: {detail}"));
        }
    }
}
