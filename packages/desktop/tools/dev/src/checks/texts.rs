//! Translations: no key that English does not have, the same `{{values}}`, and all the texts of
//! the plugins that every language needs.
use super::tables::Found;
use crate::{
    re,
    repo::{Failed, Repo},
};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};

const APP: &str = "crates/opencode-i18n/locales/rune";
const LOCALES: &str = "crates/opencode-i18n/locales/locales.json";
/// Plugins that are translated in full.
const COMPLETE: [&str; 2] = ["context", "updater"];

/// The names in a folder, sorted.
pub fn names(repo: &Repo, folder: &str) -> Result<Vec<String>, Failed> {
    let failed = |error: std::io::Error| format!("{folder}: {error}");
    let entries = fs::read_dir(repo.root.join(folder)).map_err(failed)?;
    let names = entries.map(|entry| {
        Ok(entry
            .map_err(failed)?
            .file_name()
            .to_string_lossy()
            .into_owned())
    });
    let mut names = names.collect::<Result<Vec<_>, Failed>>()?;
    names.sort();
    Ok(names)
}

/// The texts of a file. What is wrong with it is noted.
fn read(repo: &Repo, path: &str, found: &mut Found) -> Option<BTreeMap<String, String>> {
    let texts = match repo.json(path) {
        Ok(Value::Object(texts)) => texts,
        Ok(_) => {
            found.errors.push(format!("{path}: expected a JSON object"));
            return None;
        }
        Err(error) => {
            found.errors.push(error);
            return None;
        }
    };
    let texts: Map<_, _> = texts;
    let texts = texts.into_iter().filter_map(|(key, text)| match text {
        Value::String(text) => Some((key, text)),
        _ => {
            found
                .errors
                .push(format!("{path}: key \"{key}\" must have a string value"));
            None
        }
    });
    Some(texts.collect())
}

/// `name.one` as `name` and `one`.
fn plural(key: &str) -> Option<(&str, &str)> {
    let (stem, form) = key.rsplit_once('.')?;
    ["zero", "one", "two", "few", "many", "other"]
        .contains(&form)
        .then_some((stem, form))
}

pub fn app(repo: &Repo, found: &mut Found) -> Result<(), Failed> {
    let source = format!("{APP}/en.json");
    let Some(english) = read(repo, &source, found) else {
        return Ok(());
    };
    let stems = english
        .keys()
        .filter_map(|key| Some(plural(key)?.0))
        .collect::<BTreeSet<_>>();
    let all = english.len();
    let mut covered = Vec::new();
    for name in names(repo, APP)?
        .into_iter()
        .filter(|name| name.ends_with(".json") && name != "en.json")
    {
        let path = format!("{APP}/{name}");
        let Some(texts) = read(repo, &path, found) else {
            continue;
        };
        let known = |key: &str| {
            english.contains_key(key) || plural(key).is_some_and(|(stem, _)| stems.contains(stem))
        };
        for key in texts.keys().filter(|key| !known(key)) {
            found.errors.push(format!(
                "{path}: unknown key \"{key}\" not present in {source}"
            ));
        }
        covered.push((
            texts
                .keys()
                .filter(|key| english.contains_key(*key))
                .count(),
            name,
        ));
    }
    covered.sort();
    let part = |count: usize| (count * 200 + all) / (all * 2).max(1);
    if let (Some((least, name)), Some((most, _)), Some((middle, _))) = (
        covered.first(),
        covered.last(),
        covered.get(covered.len() / 2),
    ) {
        found.notes.push(format!(
            "rune i18n: {} locales vs en.json ({all} keys), coverage {}%-{}% (median {}%, lowest {name} {least}/{all})",
            covered.len(),
            part(*least),
            part(*most),
            part(*middle)
        ));
    }
    Ok(())
}

fn values(text: &str) -> BTreeSet<&str> {
    let found = re!(r"\{\{([^{}]+)\}\}").captures_iter(text);
    found.filter_map(|own| Some(own.get(1)?.as_str())).collect()
}

pub fn plugins(repo: &Repo, found: &mut Found) -> Result<(), Failed> {
    let locales = repo.json(LOCALES)?;
    let locales = locales["locales"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|own| own["id"].as_str());
    let locales = locales.filter(|id| *id != "en").collect::<Vec<_>>();
    if locales.is_empty() {
        found
            .errors
            .push(format!("{LOCALES}: expected non-empty `locales` array"));
    }
    let (mut count, mut files, mut complete) = (0, 0, String::new());
    for plugin in names(repo, "plugins")? {
        let folder = format!("plugins/{plugin}/locales");
        let source = format!("{folder}/en.json");
        if !repo.exists(&source) {
            continue;
        }
        count += 1;
        let Some(english) = read(repo, &source, found) else {
            continue;
        };
        let plurals = english.keys().filter_map(|key| key.strip_suffix(".one"));
        let plurals = plurals
            .filter(|stem| english.contains_key(&format!("{stem}.other")))
            .collect::<BTreeSet<_>>();
        let mut translated = BTreeMap::<String, BTreeSet<String>>::new();
        for folder in [folder.clone(), format!("{folder}/fill")] {
            if !repo.exists(&folder) {
                continue;
            }
            for name in names(repo, &folder)? {
                let path = format!("{folder}/{name}");
                let Some(locale) = name.strip_suffix(".json").filter(|_| path != source) else {
                    continue;
                };
                files += 1;
                let Some(texts) = read(repo, &path, found) else {
                    continue;
                };
                let own = translated.entry(locale.to_owned()).or_default();
                for (key, text) in &texts {
                    let form = plural(key).filter(|(stem, _)| plurals.contains(stem));
                    let other = form.and_then(|(stem, _)| english.get(&format!("{stem}.other")));
                    let Some(model) = english.get(key).or(other) else {
                        found.errors.push(format!(
                            "{path}: unknown key \"{key}\" not present in {source}"
                        ));
                        continue;
                    };
                    own.insert(key.clone());
                    let (expected, got) = (values(model), values(text));
                    // A language can say "one file" without its number.
                    let silent =
                        form.is_some_and(|(_, form)| ["zero", "one", "two"].contains(&form));
                    let missing = expected
                        .difference(&got)
                        .filter(|name| !(silent && **name == "count"));
                    let part = |what: &str, names: Vec<&&str>| match names.len() {
                        0 => None,
                        _ => Some(format!(
                            "{what} {}",
                            names
                                .iter()
                                .map(|name| format!("{{{{{name}}}}}"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        )),
                    };
                    let parts = [
                        part("missing", missing.collect()),
                        part("unexpected", got.difference(&expected).collect()),
                    ];
                    let parts = parts.into_iter().flatten().collect::<Vec<_>>().join("; ");
                    if !parts.is_empty() {
                        found.errors.push(format!(
                            "{path}: key \"{key}\" placeholder mismatch ({parts})"
                        ));
                    }
                }
            }
        }
        if !COMPLETE.contains(&plugin.as_str()) {
            continue;
        }
        let mut full = 0;
        for locale in &locales {
            let own = translated.get(*locale);
            let missing = english
                .keys()
                .filter(|key| !own.is_some_and(|own| own.contains(*key)))
                .map(String::as_str);
            let missing = missing.collect::<Vec<_>>();
            if missing.is_empty() {
                full += 1;
                continue;
            }
            let more = if missing.len() > 8 {
                format!(", … (+{})", missing.len() - 8)
            } else {
                String::new()
            };
            let shown = missing
                .iter()
                .take(8)
                .copied()
                .collect::<Vec<_>>()
                .join(", ");
            found.errors.push(format!(
                "{folder}: locale \"{locale}\" is missing {}/{} key(s) in merged (fill + own): {shown}{more}",
                missing.len(),
                english.len()
            ));
        }
        complete += &format!(
            ", {plugin} {full}/{} locales at 100% ({} keys)",
            locales.len(),
            english.len()
        );
    }
    found.notes.push(format!(
        "plugin i18n: {count} plugins, {files} catalog files{complete}"
    ));
    Ok(())
}
