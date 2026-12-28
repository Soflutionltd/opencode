//! The messages of the web build: each language but the source one, which the module carries, as a
//! dense list `["<hash of the keys>", <what the page shows first>, [<text or null>, ...]]`, its
//! layers merged in the order of `locales.json` (as `rune_i18n::codegen` does). `boot.js` and
//! `crates/opencode-i18n/src/web.rs` read them.
use super::{json, write};
use crate::repo::Failed;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::Path,
};

const FORMS: [&str; 6] = ["zero", "one", "two", "few", "many", "other"];

/// The keys the page itself shows, before the module is there.
pub fn of_page(key: &str) -> bool {
    key.starts_with("rune.web.") || SHARED.contains(&key)
}

pub const SHARED: [&str; 1] = ["server.connect.address.invalid"];

/// Whether what a language lacks comes straight from the source one, as
/// `rune_i18n::catalog::fallback_parents` finds it (RFC 4647, 3.4): only then can a text that is
/// the same as the source be left out.
fn follows_source(tag: &str, first: &HashMap<String, usize>) -> bool {
    let mut tag = tag;
    while let Some((shorter, _)) = tag.rsplit_once('-') {
        tag = shorter;
        while let Some((shorter, last)) = tag.rsplit_once('-') {
            if last.len() != 1 {
                break;
            }
            tag = shorter;
        }
        if let Some(parent) = first.get(tag) {
            return *parent == 0;
        }
    }
    true
}

pub fn run(out: &Path) -> Result<(), Failed> {
    let dir = crate::home().join("crates/opencode-i18n/locales");
    let manifest = json(&dir.join("locales.json"))?;
    let locales = manifest["locales"].as_array().filter(|own| !own.is_empty());
    let locales = locales.ok_or("locales.json lists no locales")?;
    let layers = manifest["layers"].as_array().into_iter().flatten();
    let layers = layers.filter_map(Value::as_str).collect::<Vec<_>>();
    let id = |locale: &Value| locale["id"].as_str().unwrap_or_default().to_owned();

    let mut messages = Vec::new();
    for locale in locales {
        let mut merged = Map::new();
        for layer in &layers {
            let path = dir.join(layer).join(format!("{}.json", id(locale)));
            if path.exists() {
                let Value::Object(own) = json(&path)? else {
                    return Err(format!("{}: expected an object", path.display()));
                };
                merged.extend(own.into_iter().filter(|(_, value)| value.is_string()));
            }
        }
        messages.push(merged);
    }
    let source = &messages[0];
    let plurals = source.keys().filter_map(|key| key.strip_suffix(".other"));
    let plurals = plurals.filter(|base| source.contains_key(&format!("{base}.one")));
    let plurals = plurals.collect::<HashSet<_>>();
    let plural = |key: &str| {
        let parts = key.rsplit_once('.');
        parts.is_some_and(|(base, form)| plurals.contains(base) && FORMS.contains(&form))
    };
    let forms = messages
        .iter()
        .flat_map(Map::keys)
        .filter(|key| plural(key));
    let keys = source.keys().chain(forms).collect::<BTreeSet<_>>();
    let hash = crate::checks::fnv(keys.iter().flat_map(|key| [key.as_bytes(), &[0xff]]));

    let tags = locales.iter().map(|locale| {
        let tag = locale["tag"]
            .as_str()
            .map_or_else(|| id(locale), str::to_owned);
        let parts = tag.trim().split(['-', '_']).filter(|part| !part.is_empty());
        parts.collect::<Vec<_>>().join("-").to_lowercase()
    });
    let tags = tags.collect::<Vec<_>>();
    let mut first = HashMap::new();
    for (index, tag) in tags.iter().enumerate().filter(|(_, tag)| !tag.is_empty()) {
        first.entry(tag.clone()).or_insert(index);
    }
    std::fs::create_dir_all(out).map_err(|error| format!("{}: {error}", out.display()))?;
    let mut bytes = 0;
    for (index, locale) in locales.iter().enumerate().skip(1) {
        let own = &messages[index];
        let page = own.iter().filter(|(key, _)| of_page(key));
        let page = page.map(|(key, value)| (key.clone(), value.clone()));
        let same = (locale["rtl"] == true) == (locales[0]["rtl"] == true)
            && follows_source(&tags[index], &first);
        // The forms of a plural stay, so that one a language lacks is not taken for `other`.
        let dense = keys.iter().map(|key| {
            let value = own.get(*key);
            value.filter(|value| !same || plural(key) || source.get(*key) != Some(*value))
        });
        let text = json!([hash, page.collect::<Map<_, _>>(), dense.collect::<Vec<_>>()]);
        let text = text.to_string();
        bytes += text.len();
        write(&out.join(format!("{}.json", id(locale))), text)?;
    }
    println!("web i18n: {} locales, {bytes} bytes", locales.len() - 1);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_after_another_keeps_its_texts() {
        let first = ["en", "pt", "pt-br", "zh", "zh-hant-tw"];
        let first = first
            .iter()
            .enumerate()
            .map(|(index, tag)| ((*tag).to_owned(), index));
        let first = first.collect();
        assert!(follows_source("fr", &first));
        assert!(follows_source("en-gb", &first));
        assert!(!follows_source("pt-br", &first));
        assert!(!follows_source("zh-hant-tw", &first));
        assert!(!follows_source("zh-x-own", &first));
    }
}
