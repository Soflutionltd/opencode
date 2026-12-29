//! What a release of ArcCode gives to the copies already installed: the whole app, the difference
//! from earlier releases, the manifest they read (`features/updater`) and the notes they show.
use crate::repo::Failed;
use rune_update::delta::diff::{DiffOptions, create_patch};
use rune_update::tar_zst::{PackOptions, pack_dir};
use serde_json::{Value, json};
use std::{fs, path::Path};

/// How many releases the notes go back to.
const NOTES: usize = 40;

fn said(error: impl std::fmt::Display) -> Failed {
    error.to_string()
}

/// `earlier` holds one folder for each release to update from, with its `ArcCode.app` and the
/// `latest.json` it was published with.
pub fn run(app: &Path, changelog: &Path, earlier: Option<&Path>, out: &Path) -> Result<(), Failed> {
    let version = version_of(app)?;
    let notes = notes(&fs::read_to_string(changelog).map_err(said)?);
    let newest = notes.first().map(|own| own["tag"].clone());
    if newest != Some(json!(version)) {
        return Err(format!("the changelog does not start with {version}"));
    }
    fs::create_dir_all(out).map_err(said)?;
    let name = format!("ArcCode-{version}-arm64.app.tar.zst");
    let whole = PackOptions {
        root_prefix: Some("ArcCode.app"),
        portable_names: false,
        ..PackOptions::default()
    };
    pack_dir(app, &out.join(&name), &whole).map_err(said)?;
    let (size, sum) = weigh(&out.join(&name))?;
    let mut patches = Vec::new();
    for folder in folders(earlier)? {
        let from = version_of(&folder.join("ArcCode.app"))?;
        let known = fs::read_to_string(folder.join("latest.json")).map_err(said)?;
        let known: Value = serde_json::from_str(&known).map_err(said)?;
        let release = &known["release"];
        let old = release["targets"]["darwin-aarch64"]["sha256"].as_str();
        let old =
            old.filter(|_| release["version"] == json!(from) && order(&from) < order(&version));
        let old = old.ok_or_else(|| format!("{} is not an earlier release", folder.display()))?;
        let name = format!("ArcCode-{from}-to-{version}-arm64.rnpatch");
        let options = DiffOptions {
            from_sha256: Some(old.to_owned()),
            to_sha256: Some(sum.clone()),
            ..DiffOptions::default()
        };
        create_patch(&folder.join("ArcCode.app"), app, &out.join(&name), &options)?;
        let (size, own) = weigh(&out.join(&name))?;
        patches.push(json!({
            "format": "rnpatch-v1", "url": address(&version, &name), "size": size, "sha256": own,
            "from_sha256": old, "from_version": from,
        }));
    }
    let order = order(&version).ok_or("the version is not three numbers")?;
    let target =
        json!({ "url": address(&version, &name), "size": size, "sha256": sum, "patches": patches });
    let manifest = json!({
        "schema": 1, "app": "arccode", "artifact": "desktop", "channel": "stable", "sequence": order,
        "release": { "version": version, "rollout_percent": 100, "targets": { "darwin-aarch64": target } },
    });
    write(&out.join("latest.json"), &manifest)?;
    write(&out.join("changelog.json"), &json!({ "releases": notes }))?;
    println!(
        "{version}: {} MB, {} earlier",
        size / 1_000_000,
        patches.len()
    );
    Ok(())
}

fn write(file: &Path, value: &Value) -> Result<(), Failed> {
    fs::write(file, format!("{value:#}\n")).map_err(said)
}

fn address(version: &str, name: &str) -> String {
    format!("https://github.com/Soflutionltd/opencode/releases/download/v{version}/{name}")
}

fn folders(earlier: Option<&Path>) -> Result<Vec<std::path::PathBuf>, Failed> {
    let Some(earlier) = earlier else {
        return Ok(Vec::new());
    };
    let found = fs::read_dir(earlier).map_err(said)?;
    let mut found = found
        .map(|own| own.map(|own| own.path()).map_err(said))
        .collect::<Result<Vec<_>, _>>()?;
    found.retain(|own| own.join("latest.json").is_file());
    found.sort();
    Ok(found)
}

fn weigh(file: &Path) -> Result<(u64, String), Failed> {
    rune_update::delta::format::sha256_file(file)
}

/// The place of a version among the others, which only grows.
fn order(version: &str) -> Option<u64> {
    let mut parts = version.split('.').map(|own| own.parse::<u64>().ok());
    let order = [parts.next()??, parts.next()??, parts.next()??];
    let fits = parts.next().is_none() && order[1] < 10_000 && order[2] < 10_000;
    fits.then_some(order[0] * 100_000_000 + order[1] * 10_000 + order[2])
}

fn version_of(app: &Path) -> Result<String, Failed> {
    let file = app.join("Contents/Info.plist");
    let text = fs::read_to_string(&file).map_err(|error| format!("{}: {error}", file.display()))?;
    let mut rest = text.split("<key>CFBundleShortVersionString</key>").skip(1);
    let found = rest
        .next()
        .and_then(|own| own.split("<string>").nth(1)?.split('<').next());
    found
        .map(str::to_owned)
        .ok_or_else(|| format!("no version in {}", file.display()))
}

/// The releases of the changelog, newest first, as `plugins/updater/whatsnew.js` reads them.
pub fn notes(changelog: &str) -> Vec<Value> {
    let releases = changelog
        .split("\n## Soflution Desktop ")
        .skip(1)
        .take(NOTES);
    let releases = releases.filter_map(|own| {
        let (head, body) = own.split_once('\n')?;
        let version = head.split_whitespace().next()?;
        let body = body.split("\n## ").next()?;
        let items: Vec<Value> = body
            .lines()
            .filter_map(|own| own.strip_prefix("- "))
            .map(|own| note(version, own))
            .collect();
        Some(json!({ "tag": version, "highlights": [{ "source": "desktop", "items": items }] }))
    });
    releases.collect()
}

/// "Name: what it does", or a first sentence short enough to be a name.
fn note(version: &str, line: &str) -> Value {
    let named = line
        .split_once(": ")
        .filter(|(name, _)| name.len() < 48 && !name.contains(". "));
    let short = || line.split_once(". ").filter(|(first, _)| first.len() < 70);
    let Some((title, text)) = named.or_else(short) else {
        return json!({ "title": format!("ArcCode {version}"), "description": line });
    };
    let mut letters = text.chars();
    let first = letters.next().map(|own| own.to_uppercase().to_string());
    let text = format!("{}{}", first.unwrap_or_default(), letters.as_str());
    json!({ "title": title, "description": text })
}

#[cfg(test)]
mod tests {
    use super::{notes, order};

    #[test]
    fn the_notes_name_what_changed() {
        let long =
            "- A sentence that goes on for far too long to be read as the name of anything. End.";
        let log = format!(
            "# Changelog\n\n## Soflution Desktop 0.0.3 (2026-12-28)\n\n- Voice calls: a button. Talk.\n\n## Soflution Desktop 0.0.2 (2026-12-27)\n\n- Short name. The rest.\n{long}\n\n## v2.0\n\n- Other\n"
        );
        let notes = notes(&log);
        assert_eq!(notes.len(), 2);
        let first = &notes[0]["highlights"][0]["items"][0];
        assert_eq!(
            (&notes[0]["tag"], &first["title"]),
            (&"0.0.3".into(), &"Voice calls".into())
        );
        assert_eq!(first["description"], "A button. Talk.");
        let items = &notes[1]["highlights"][0]["items"];
        assert_eq!(
            (&items[0]["title"], &items[1]["title"]),
            (&"Short name".into(), &"ArcCode 0.0.2".into())
        );
        assert_eq!(items[2], serde_json::Value::Null);
    }

    #[test]
    fn a_later_version_is_always_further() {
        assert!(order("0.0.170") < order("0.1.0") && order("0.9999.1") < order("1.0.0"));
        assert!(order("1.0").is_none() && order("1.0.0-beta").is_none());
    }
}
