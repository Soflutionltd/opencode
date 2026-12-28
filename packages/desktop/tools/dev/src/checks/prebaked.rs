//! The records of the built-in plugins that the app starts from, prepared in advance: each must be
//! of the plugin as it is now, or the app reads the plugin again at every start.
use super::tables::Found;
use crate::{
    re,
    repo::{Failed, Repo},
    scan::{literals, strip_rust},
};
use serde_json::Value;
use std::{collections::BTreeMap, fs};

const DORMANT: &str = "crates/opencode-plugin-runtime/src/dormant.rs";
const EMBED: &str = "apps/desktop/embed_plugins.rs";
const NATIVE: &str = "apps/desktop/src/plugin_host/runtime/prebaked_en.json";
const SEED: &str = "apps/desktop/src/plugin_host/runtime/prebaked.rs";
const WEB: &str = "apps/desktop/assets/web-plugin-records-en.json";

/// 64-bit FNV-1a, as `dormant.rs` has it.
pub fn hash<'a>(parts: impl Iterator<Item = &'a [u8]>) -> String {
    let bytes = parts.flatten();
    let state = bytes.fold(0xcbf2_9ce4_8422_2325_u64, |state, byte| {
        (state ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
    });
    format!("{state:016x}")
}

/// The files of a plugin that count, with their content.
fn files(
    repo: &Repo,
    folder: &str,
    within: &str,
    out: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), Failed> {
    let failed = |error: std::io::Error| format!("{folder}: {error}");
    for entry in fs::read_dir(repo.root.join(folder)).map_err(failed)? {
        let name = entry
            .map_err(failed)?
            .file_name()
            .to_string_lossy()
            .into_owned();
        let path = format!("{folder}/{name}");
        let inner = if within.is_empty() {
            name.clone()
        } else {
            format!("{within}/{name}")
        };
        if repo.root.join(&path).is_dir() {
            if !name.starts_with('.') {
                files(repo, &path, &inner, out)?;
            }
            continue;
        }
        let under = |place: &str, end: &str| {
            name.ends_with(end) && (within == place || within.ends_with(&format!("/{place}")))
        };
        let script = [".js", ".jsx", ".tsx", ".ts"]
            .iter()
            .any(|end| name.ends_with(end))
            && !name.ends_with(".d.ts");
        if script
            || name == "plugin.toml"
            || under("locales", ".json")
            || under("locales/fill", ".json")
            || under("icons", ".svg")
        {
            out.push((inner, fs::read(repo.root.join(&path)).map_err(failed)?));
        }
    }
    Ok(())
}

/// The version of the records' format.
fn version(repo: &Repo) -> Result<u32, Failed> {
    let code = strip_rust(&repo.read(DORMANT)?, false);
    let version = re!(r"\bconst\s+VERSION\s*:\s*u32\s*=\s*(\d+)\s*;").captures(&code);
    let version = version.and_then(|own| own[1].parse::<u32>().ok());
    version.ok_or_else(|| format!("{DORMANT}: cannot read `const VERSION: u32`"))
}

type Hashes = BTreeMap<String, String>;

/// What the hash of each plugin is, in the native app and in the web one.
fn expected(repo: &Repo) -> Result<(Hashes, Hashes), Failed> {
    let code = strip_rust(&repo.read(EMBED)?, false);
    let left_out =
        re!(r"\bconst\s+WASM_EXCLUDED_PLUGINS\s*:\s*&\[&str\]\s*=\s*&\[([\s\S]*?)\]\s*;")
            .captures(&code);
    let left_out = literals(
        &left_out.ok_or_else(|| format!("{EMBED}: cannot read `WASM_EXCLUDED_PLUGINS`"))?[1],
    );

    let (mut native, mut web) = (BTreeMap::new(), BTreeMap::new());
    for plugin in super::texts::names(repo, "plugins")? {
        let manifest = format!("plugins/{plugin}/plugin.toml");
        let Some(manifest) = repo.find(&manifest).ok().flatten() else {
            continue;
        };
        let mut own = Vec::new();
        files(repo, &format!("plugins/{plugin}"), "", &mut own)?;
        own.sort();
        let parts = |(path, bytes)| -> [&[u8]; 4] {
            let (path, bytes): (&String, &Vec<u8>) = (path, bytes);
            [path.as_bytes(), &[0], bytes, &[0]]
        };
        native.insert(
            plugin.clone(),
            hash(
                own.iter()
                    .map(|(path, bytes)| (path, bytes))
                    .flat_map(parts),
            ),
        );
        // The web app is built without the office one, and plugins can name their systems.
        let head = manifest.split("\n[").next().unwrap_or_default();
        let systems = re!(r"(?m)^\s*os\s*=\s*\[([^\]]*)\]")
            .captures(head)
            .map(|own| literals(&own[1]))
            .unwrap_or_default();
        let shown = systems.is_empty() || systems.iter().any(|own| own == "web");
        if shown && !left_out.contains(&plugin) && plugin != "microsoft-office" {
            // It asks for the other languages when it needs them.
            let kept = own.iter().filter(|(path, _)| {
                let locale = path
                    .strip_prefix("locales/")
                    .and_then(|name| name.strip_suffix(".json"));
                locale.is_none_or(|name| name == "en" || name == "fill/en")
            });
            web.insert(
                plugin,
                hash(kept.map(|(path, bytes)| (path, bytes)).flat_map(parts)),
            );
        }
    }

    Ok((native, web))
}

pub fn check(repo: &Repo, found: &mut Found) -> Result<(), Failed> {
    let version = version(repo)?;
    let (native, web) = expected(repo)?;
    let mut sums = Vec::new();
    for (label, path, expected) in [("native", NATIVE, native), ("web", WEB, web)] {
        let records = repo.json(path)?;
        if records["version"] != version {
            found.errors.push(format!(
                "{path}: version is {}, expected {version} ({DORMANT} VERSION)",
                records["version"]
            ));
            continue;
        }
        let Some(records) = records["plugins"].as_object() else {
            found
                .errors
                .push(format!("{path}: expected a `plugins` JSON object"));
            continue;
        };
        for name in records.keys().filter(|name| !expected.contains_key(*name)) {
            found.errors.push(format!(
                "{path}: unexpected {label} plugin entry \"{name}\" (not in expected plugin set)"
            ));
        }
        let mut matched = 0;
        for (name, hash) in &expected {
            let Some(own) = records.get(name) else {
                found.errors.push(format!("{path}: missing {label} plugin entry \"{name}\" (present under plugins/{name}/)"));
                continue;
            };
            if own["locale"] != "en" {
                found.errors.push(format!(
                    "{path}: plugin \"{name}\" locale is {}, expected \"en\"",
                    own["locale"]
                ));
            } else if own["hash"] != hash.as_str() {
                let old = &own["hash"];
                found.errors.push(format!("{path}: plugin \"{name}\" {label} hash is {old}, expected {hash} (drift vs plugins/{name}/)"));
            } else {
                matched += 1;
            }
        }
        sums.push(format!("{label} {matched}/{}", expected.len()));
    }
    found.notes.push(format!(
        "prebaked records: dormant::VERSION ({version}), hashes {}",
        sums.join(", ")
    ));
    Ok(())
}

/// Takes the records that are missing or old from those an app in English kept for itself, run from
/// this very source: the `plugins.contributions` row of its database.
pub fn update(repo: &Repo, from: &str) -> Result<Vec<String>, Failed> {
    let text = fs::read_to_string(from).map_err(|error| format!("{from}: {error}"))?;
    let kept: Value = serde_json::from_str(&text).map_err(|error| format!("{from}: {error}"))?;
    let version = version(repo)?;
    if kept["version"] != version {
        return Err(format!(
            "{from}: these are not records of version {version}"
        ));
    }
    // The app puts these shortcuts of macOS back over the ones of the other systems.
    let seed = repo.read(SEED)?;
    let shortcuts = re!(r#"\("([\w-]+\.[\w.-]+)",\s*"([^"]+)"\)"#)
        .captures_iter(&seed)
        .map(|own| (own[1].to_owned(), own[2].to_owned()))
        .collect::<BTreeMap<_, _>>();
    let (native, web) = expected(repo)?;
    let mut done = Vec::new();
    for (path, expected) in [(NATIVE, native), (WEB, web)] {
        let mut records = repo.json(path)?;
        records["version"] = version.into();
        let Some(plugins) = records["plugins"].as_object_mut() else {
            return Err(format!("{path}: expected a `plugins` JSON object"));
        };
        let mut next = plugins.clone();
        next.retain(|name, _| expected.contains_key(name));
        for (name, hash) in &expected {
            let old = &plugins.get(name).cloned().unwrap_or_default();
            if old["hash"] == hash.as_str() && old["locale"] == "en" {
                continue;
            }
            let mut record = kept["plugins"][name].clone();
            if record["locale"] != "en" {
                return Err(format!("{from}: no record of {name} in English"));
            }
            record["hash"] = hash.as_str().into();
            let commands = |own: &Value| own["window"]["commands"].as_array().cloned();
            let before = commands(old).unwrap_or_default();
            let mut after = commands(&record).unwrap_or_default();
            for command in &mut after {
                let key = command["key"].as_str().unwrap_or_default().to_owned();
                if shortcuts
                    .get(&key)
                    .is_none_or(|own| command["spec"]["bind"] != own.as_str())
                {
                    continue;
                }
                let general = before.iter().find(|own| own["key"] == key.as_str());
                let general = general
                    .map(|own| own["spec"]["bind"].clone())
                    .ok_or_else(|| {
                        format!("{path}: write the shortcut of {key} on other systems by hand")
                    })?;
                command["spec"]["bind"] = general;
            }
            if !after.is_empty() {
                record["window"]["commands"] = after.into();
            }
            next.insert(name.clone(), record);
            done.push(format!("{path}: {name}"));
        }
        // In the order of the names, whatever was added.
        let sorted = next.into_iter().collect::<BTreeMap<_, _>>();
        *plugins = sorted.into_iter().collect();
        repo.write(path, &format!("{records}\n"))?;
    }
    Ok(done)
}
