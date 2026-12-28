//! What a built-in plugin gives to `ui.<node>(..)` is in the plugin contract. The host ignores
//! anything else, so that a mistake would silently do nothing.
use super::{Report, listed};
use crate::{
    re,
    repo::{Failed, Repo},
    scan::{balanced, blank_js, line_at, split_top},
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const LIST: &str = "scripts/plugin-props-exceptions.txt";

fn names<'a>(
    types: &BTreeMap<&str, &'a Value>,
    name: &str,
    seen: &mut BTreeSet<&'a str>,
    out: &mut BTreeSet<&'a str>,
) {
    let Some(own) = types.get(name) else { return };
    if !own["name"].as_str().is_some_and(|name| seen.insert(name)) {
        return;
    }
    let list = |field: &str| own[field].as_array().into_iter().flatten();
    out.extend(list("fields").filter_map(|field| field["name"].as_str()));
    for base in list("extends").filter_map(Value::as_str) {
        names(types, base, seen, out);
    }
}

/// The names of an object literal: `a: b`, `a`, `a() {`. What is spread or computed is not named.
fn keys(object: &str) -> Vec<(&str, usize)> {
    let body = &object[1..object.len().saturating_sub(1).max(1)];
    let parts = split_top(body).into_iter().filter_map(|part| {
        let at = part.as_ptr() as usize - object.as_ptr() as usize;
        let name = re!(r"^(?:async\s+)?([A-Za-z_$][A-Za-z0-9_$]*)\s*(?:[:(]|$)")
            .captures(part)?
            .get(1)?;
        Some((name.as_str(), at + name.start()))
    });
    parts.collect()
}

pub fn check(repo: &Repo, args: &[String]) -> Result<Report, Failed> {
    let contract = repo.json("crates/opencode-plugin-spec/contract.json")?;
    let list = |field: &str| contract[field].as_array().into_iter().flatten();
    let types = list("types")
        .filter_map(|own| Some((own["name"].as_str()?, own)))
        .collect::<BTreeMap<_, _>>();
    let nodes = list("nodes").filter_map(|node| {
        let mut found = BTreeSet::new();
        names(
            &types,
            node["props"].as_str()?,
            &mut BTreeSet::new(),
            &mut found,
        );
        Some((node["name"].as_str()?, found))
    });
    let nodes = nodes.collect::<BTreeMap<_, _>>();
    let (mut calls, mut tables, mut misses) = (0, 0, Vec::new());
    for path in repo.list(&[
        "--cached",
        "--others",
        "--exclude-standard",
        "--",
        "plugins/**/*.js",
    ])? {
        let Some(text) = repo.find(&path)? else {
            continue;
        };
        let code = blank_js(&text);
        for call in re!(r"\bui\.([A-Za-z_][A-Za-z0-9_]*)\s*\(").captures_iter(&code) {
            let (Some(known), Some(all)) = (nodes.get(&call[1]), call.get(0)) else {
                continue;
            };
            calls += 1;
            let Some((inner, _)) = balanced(&code, all.end() - 1) else {
                continue;
            };
            // Properties, a style, or properties over a style. Children start with `[`.
            for own in split_top(inner)
                .into_iter()
                .take(3)
                .filter(|own| own.starts_with('{'))
            {
                let object = &own[..balanced(own, 0).map_or(own.len(), |(_, end)| end)];
                let found = keys(object);
                tables += usize::from(!found.is_empty());
                let start = own.as_ptr() as usize - code.as_ptr() as usize;
                let unknown = found.into_iter().filter(|(name, _)| !known.contains(name));
                misses.extend(unknown.map(|(name, at)| {
                    let line = line_at(&code, start + at);
                    (
                        format!("{path} {} {name}", &call[1]),
                        format!("{path}:{line}: ui.{} has no prop `{name}`", &call[1]),
                    )
                }));
            }
        }
    }
    let known = listed(repo, LIST)?;
    let mut report = Report::default();
    if args.iter().any(|arg| arg == "--list") {
        report.lines = misses.iter().map(|(key, _)| key.clone()).collect();
    }
    let new = misses
        .iter()
        .filter(|(key, _)| !known.contains(key))
        .collect::<Vec<_>>();
    let gone = known
        .iter()
        .filter(|line| !misses.iter().any(|(key, _)| key == *line))
        .collect::<Vec<_>>();
    report.say(format!(
        "plugin props: {calls} ui calls, {tables} props tables checked; {} unknown prop use(s): {} covered by {} listed line(s), {} not listed; {} error(s)",
        misses.len(),
        misses.len() - new.len(),
        known.len(),
        new.len(),
        new.len() + gone.len()
    ));
    for (_, text) in new {
        report.error(format!("{text} in the contract: the host ignores it"));
    }
    for line in gone {
        report.error(format!("{LIST}: \"{line}\" no longer occurs: remove it"));
    }
    Ok(report)
}
