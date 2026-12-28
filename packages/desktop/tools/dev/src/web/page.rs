//! Writes the page (index.html), its scripts (boot.js, warm.js) and its service worker (sw.js) into
//! a built web folder:
//! - the page gets the build's id and the English messages it shows before the module is in, with
//!   the languages there are, so that it picks the user's as the app does and fetches its messages
//!   (the module reads the same file a moment later);
//! - boot.js gets the reader of bounded responses (`crates/ureq-web/src/body.js`);
//! - the worker gets the build's id and the files the first frame needs.
use super::{i18n, json, markup::html, read, script::minify, sha256, text, walk, write};
use crate::{re, repo::Failed};
use serde_json::{Map, Value, json};
use std::path::Path;

const PAGE: &str = "<script id=\"page\" type=\"application/json\">{}</script>";
const PRELOAD: &str = "<!-- modulepreload -->";
const WASM_PRELOAD: &str = "<!-- wasm-preload -->";
const BOOT_PRELOAD: &str = "<link rel=\"modulepreload\" href=\"boot.js\">";
const APP_PRELOAD: &str = "<link rel=\"modulepreload\" href=\"app.js\">";
const BOOT: &str = "<script type=\"module\" blocking=\"render\" src=\"boot.js\"></script>";
const BODY: &str = "/* bounded-response-reader */";

/// The files beside the module that change what the page shows: a new one makes a new build.
const ASSETS: [&str; 19] = [
    "manifest.webmanifest",
    "themes.json",
    "highlights.wasm",
    "mermaid.wasm",
    "spell.wasm",
    "terminal.wasm",
    "math/ratex-math.wasm.deflate",
    "math/katex-fonts.pack.deflate",
    "icons/provider-icons.json",
    "icons/file-icons.json",
    "fonts/InterVariable.woff2",
    "fonts/OpenMono-Regular.woff2",
    "fonts/OpenMono-Bold.woff2",
    "fonts/OpenMono-Italic.woff2",
    "fonts/OpenMono-Icons.woff2",
    "fonts/CommitMono-400-Regular.woff2",
    "fonts/CommitMono-700-Regular.woff2",
    "fonts/CommitMono-400-Italic.woff2",
    "fonts/CommitMono-700-Italic.woff2",
];

/// The parts of the module that the page fetches later, and what lists and loads them.
struct Split {
    loader: String,
    manifest: String,
    chunks: Vec<String>,
}

fn split(out: &Path) -> Result<Option<Split>, Failed> {
    let (list, loader) = (out.join("split-manifest.json"), out.join("chunk-loader.js"));
    if !list.exists() || !loader.exists() {
        return Ok(None);
    }
    let manifest = json(&list)?;
    let chunks = manifest["chunks"].as_array().into_iter().flatten();
    let chunks = [&manifest["shared"]].into_iter().chain(chunks);
    let mut chunks = chunks
        .filter_map(|own| own["file"].as_str())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    chunks.sort();
    chunks.dedup();
    let safe = re!(r"^[a-z0-9][a-z0-9_-]*(?:\.[a-z0-9][a-z0-9_-]*)?\.[0-9a-f]{12}\.wasm$");
    for file in &chunks {
        if !safe.is_match(file) {
            return Err(format!(
                "unsafe split chunk filename in split-manifest.json: {file}"
            ));
        }
        if !out.join(file).exists() {
            return Err(format!(
                "missing split chunk listed in split-manifest.json: {file}"
            ));
        }
    }
    let loader = minify(&text(&loader)?);
    Ok(Some(Split {
        loader,
        manifest: manifest.to_string(),
        chunks,
    }))
}

/// The files of a folder that end so, from the built one.
fn within(out: &Path, dir: &str, end: &str) -> Result<Vec<String>, Failed> {
    let files = walk(&out.join(dir))?;
    let files = files.iter().filter_map(|file| file.strip_prefix(out).ok());
    let files = files.map(|file| file.to_string_lossy().replace('\\', "/"));
    let mut files = files.filter(|file| file.ends_with(end)).collect::<Vec<_>>();
    files.sort();
    Ok(files)
}

pub fn run(out: &Path, playground: bool) -> Result<(), Failed> {
    let root = crate::home();
    let web = root.join("apps/web");
    let locales = root.join("crates/opencode-i18n/locales");
    // A step that runs again finds the stamp of the last build: without it, it gives the same id.
    let imports = re!(
        r#"((?:\bfrom\s*|\bimport\s*\(\s*|\bimport\s*)['"]\./snippets/[^'"?]+\.js)(?:\?v=[0-9a-f]{12})?(['"])"#
    );
    let app = minify(&text(&out.join("app.js"))?);
    let app = imports.replace_all(&app, "$1$2").into_owned();
    if playground != re!(r"\bexport\s+function\s+playground_mode\s*\(").is_match(&app) {
        return Err(format!(
            "the built module {} the `playground` feature; build again {} -Playground (without -SkipCargo)",
            if playground {
                "does not include"
            } else {
                "includes"
            },
            if playground { "with" } else { "without" }
        ));
    }
    let snippets = within(out, "snippets", ".js")?.into_iter().map(|file| {
        let code = minify(&text(&out.join(&file))?);
        Ok::<_, Failed>((file, code))
    });
    let snippets = snippets.collect::<Result<Vec<_>, _>>()?;
    let packs = within(out, "plugins", ".psbcpack")?;
    let module = read(&out.join("app_bg.wasm"))?;
    let split = split(out)?;

    let page = text(&web.join("index.html"))?;
    let marks = [PAGE, PRELOAD, WASM_PRELOAD, BOOT_PRELOAD, APP_PRELOAD, BOOT];
    if let Some(mark) = marks.iter().find(|mark| !page.contains(**mark)) {
        return Err(format!("apps/web/index.html is missing {mark}"));
    }
    let warm = minify(&text(&web.join("warm.js"))?);
    let worker = minify(&text(&web.join("sw.js"))?);
    let boot = text(&web.join("boot.js"))?;
    if !boot.contains(BODY) {
        return Err("apps/web/boot.js is missing the place of the reader of responses".into());
    }
    let body = text(&root.join("crates/ureq-web/src/body.js"))?;
    let body = re!(r"\bexport\s+((?:async\s+)?function\b)").replace_all(&body, "$1");
    let boot = minify(&boot.replacen(BODY, &body, 1));

    for asset in ["themes.json", "manifest.webmanifest"] {
        let file = out.join(asset);
        if file.exists() {
            write(&file, json(&file)?.to_string())?;
        }
    }
    // The id covers everything a visit gets, so that a worker never mixes two builds.
    let shell = page
        .replacen(PRELOAD, "<link>", 1)
        .replacen(WASM_PRELOAD, "<meta>", 1);
    let shell = html(&shell)?;
    let mut parts = vec![
        ("app.js", app.clone().into_bytes()),
        ("index.html", shell.into_bytes()),
        ("boot.js", boot.clone().into_bytes()),
        ("warm.js", warm.clone().into_bytes()),
        ("sw.js", worker.clone().into_bytes()),
    ];
    parts.extend(
        snippets
            .iter()
            .map(|(file, code)| (file.as_str(), code.clone().into_bytes())),
    );
    for pack in &packs {
        parts.push((pack, read(&out.join(pack))?));
    }
    if let Some(split) = &split {
        parts.push(("chunk-loader.js", split.loader.clone().into_bytes()));
        parts.push(("split-manifest.json", split.manifest.clone().into_bytes()));
        for chunk in &split.chunks {
            parts.push((chunk, read(&out.join(chunk))?));
        }
    }
    for asset in ASSETS {
        let file = out.join(asset);
        if file.exists() {
            parts.push((asset, read(&file)?));
        }
    }
    let mut whole = module.clone();
    for (name, bytes) in &parts {
        whole.extend([b"\0", name.as_bytes(), b"\0", bytes].concat());
    }
    let build = sha256(whole)[..12].to_owned();

    let manifest = json(&locales.join("locales.json"))?;
    let mut english = Map::new();
    for layer in manifest["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let file = locales.join(layer).join("en.json");
        if let Some(own) = file.exists().then(|| json(&file)).transpose()? {
            let own = own.as_object().into_iter().flatten();
            let own = own.filter(|(key, _)| i18n::of_page(key));
            english.extend(own.map(|(key, value)| (key.clone(), value.clone())));
        }
    }
    let count = english.len();
    let languages = manifest["locales"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|own| {
            let mut language = vec![own["id"].clone(), own["tag"].clone()];
            language.extend((own["rtl"] == true).then(|| json!(1)));
            Value::from(language)
        });
    let mut about = json!({ "build": build });
    if playground {
        about["playground"] = true.into();
    }
    if split.is_some() {
        about["split"] = true.into();
    }
    about["shared"] = json!(i18n::SHARED);
    about["locales"] = languages.collect();
    about["en"] = english.into();
    // `</` would end the element, and JSON never needs it as it is.
    let about = about.to_string().replace("</", "<\\/");

    // A page that updates in place never gets a script of another build from the browser's memory.
    let app = imports
        .replace_all(&app, format!("$1?v={build}$2"))
        .into_owned();
    let preloads = snippets.iter().map(|(file, _)| {
        let file = file.replace('&', "&amp;").replace('"', "&quot;");
        format!("<link rel=\"modulepreload\" href=\"{file}?v={build}\">")
    });
    let preloads = preloads.collect::<Vec<_>>().join("\n");
    let page = if preloads.is_empty() {
        re!(r"\r?\n<!-- modulepreload -->")
            .replace(&page, "")
            .into_owned()
    } else {
        page.replacen(PRELOAD, &preloads, 1)
    };
    let stamped = |mark: &str, file: &str| mark.replace(file, &format!("{file}?v={build}"));
    let page = page
        .replacen(BOOT_PRELOAD, &stamped(BOOT_PRELOAD, "boot.js"), 1)
        .replacen(APP_PRELOAD, &stamped(APP_PRELOAD, "app.js"), 1)
        .replacen(BOOT, &stamped(BOOT, "boot.js"), 1)
        .replacen(WASM_PRELOAD, &format!("<link rel=\"preload\" href=\"app_bg.wasm?v={build}\" as=\"fetch\" type=\"application/wasm\" crossorigin>"), 1)
        .replacen(PAGE, &PAGE.replace("{}", &about), 1);
    write(&out.join("app.js"), &app)?;
    write(&out.join("index.html"), html(&page)?)?;
    write(&out.join("boot.js"), &boot)?;
    write(&out.join("warm.js"), &warm)?;
    for (file, code) in &snippets {
        write(&out.join(file), code)?;
    }

    // The worker checks each script and module before it keeps it. The page itself is known by its
    // stamp, since a proxy may change it.
    let mut digests = Map::new();
    let mut digest = |name: &str, bytes: &[u8]| digests.insert(name.into(), sha256(bytes).into());
    digest("boot.js", boot.as_bytes());
    digest("warm.js", warm.as_bytes());
    digest("app.js", app.as_bytes());
    digest("app_bg.wasm", &module);
    let terminal = out.join("terminal.wasm");
    if terminal.exists() {
        digest("terminal.wasm", &read(&terminal)?);
    }
    for (file, code) in &snippets {
        digest(file, code.as_bytes());
    }
    for pack in &packs {
        digest(pack, &read(&out.join(pack))?);
    }
    let mut shell = vec!["", "boot.js", "warm.js", "app.js", "manifest.webmanifest"];
    if let Some(split) = &split {
        write(&out.join("chunk-loader.js"), &split.loader)?;
        write(&out.join("split-manifest.json"), &split.manifest)?;
        digest("chunk-loader.js", split.loader.as_bytes());
        digest("split-manifest.json", split.manifest.as_bytes());
        for chunk in &split.chunks {
            digest(chunk, &read(&out.join(chunk))?);
        }
        shell.extend(["chunk-loader.js", "split-manifest.json"]);
    }
    // The heavy files that come later are kept as they are asked for.
    shell.extend(snippets.iter().map(|(file, _)| file.as_str()));
    let worker = worker
        .replacen("'__BUILD__'", &json!(build).to_string(), 1)
        .replacen("__SHELL__", &json!(shell).to_string(), 1)
        .replacen("__DIGESTS__", &json!(digests).to_string(), 1);
    write(&out.join("sw.js"), worker)?;
    println!(
        "web page: build {build}, {count} messages, {} preloaded snippets, {} files in the shell",
        snippets.len(),
        shell.len()
    );
    Ok(())
}
