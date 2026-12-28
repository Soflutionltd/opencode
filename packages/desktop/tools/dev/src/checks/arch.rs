//! How the workspace is built: which crates may depend on which, and what each kind of source
//! must and must not hold.
use super::{Report, listed, sizes};
use crate::{
    re,
    repo::{Failed, Repo, Source},
    scan::{Field, blank_js, brace_structs, count_lines, fields, line_at},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    process::Command,
};

/// Fields of `struct App`, those of the clusters it holds included. Only goes down: new state goes
/// in `opencode_kernel::StateSlots` or a plugin.
const APP_FIELDS: usize = 94;
const APP: &str = "apps/desktop/src/app.rs";
const APP_STATE: &str = "apps/desktop/src/shell/app_state.rs";
const ROOT_FILES: usize = 10;
const EXCEPTIONS: &str = "scripts/arch-check-exceptions.txt";
const SAFE: [&str; 7] = [
    "opencode-kernel",
    "opencode-pickers",
    "opencode-platform",
    "opencode-plugin-spec",
    "opencode-runtime",
    "opencode-search",
    "opencode-ui",
];
const UNSAFE_FEATURES: [&str; 3] = ["egg", "office", "open-in"];
/// Workspaces of their own.
const APART: [&str; 3] = [
    "apps/browser-engine/Cargo.toml",
    "apps/office-engine/Cargo.toml",
    "crates/office-preview/Cargo.toml",
];
/// What a crate must not reach, directly or not.
const APART_FROM: [(&str, &[&str]); 8] = [
    (
        "opencode-kernel",
        &[
            "session-view",
            "terminal",
            "browser-pane",
            "office-preview",
            "opencode-storage",
        ],
    ),
    (
        "opencode-runtime",
        &[
            "session-view",
            "terminal",
            "browser-pane",
            "office-preview",
            "opencode-storage",
        ],
    ),
    (
        "opencode-ui",
        &[
            "session-view",
            "opencode-storage",
            "terminal",
            "browser-pane",
            "office-preview",
            "opencode-runtime",
        ],
    ),
    (
        "opencode-code-view",
        &[
            "session-view",
            "opencode-storage",
            "terminal",
            "browser-pane",
            "office-preview",
            "opencode-runtime",
        ],
    ),
    (
        "opencode-pickers",
        &[
            "session-view",
            "rune-parts",
            "opencode-storage",
            "terminal",
            "browser-pane",
            "office-preview",
            "opencode-runtime",
        ],
    ),
    ("session-view", &["opencode-pickers"]),
    (
        "opencode-search",
        &[
            "session-view",
            "opencode-ui",
            "opencode-code-view",
            "opencode-pickers",
            "opencode-storage",
            "terminal",
            "browser-pane",
            "office-preview",
            "opencode-runtime",
        ],
    ),
    (
        "opencode-plugin-runtime",
        &[
            "session-view",
            "opencode-storage",
            "terminal",
            "browser-pane",
            "office-preview",
        ],
    ),
];

/// What Cargo says of the crates of a workspace, from their manifests alone.
pub fn packages(repo: &Repo, manifest: &str) -> Result<Vec<Value>, Failed> {
    let args = [
        "metadata",
        "--format-version",
        "1",
        "--no-deps",
        "--offline",
        "--manifest-path",
        manifest,
    ];
    let out = Command::new("cargo")
        .args(args)
        .current_dir(&repo.root)
        .output();
    let out = out.map_err(|error| format!("cargo metadata: {error}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let found = serde_json::from_slice::<Value>(&out.stdout)
        .map_err(|error| format!("cargo metadata: {error}"))?;
    Ok(found["packages"].as_array().cloned().unwrap_or_default())
}

/// The path of a manifest or source, from the root.
pub fn place(repo: &Repo, path: &Value) -> Option<String> {
    let path = std::path::Path::new(path.as_str()?)
        .strip_prefix(&repo.root)
        .ok()?;
    Some(path.to_str()?.replace('\\', "/"))
}

#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Tier {
    Other,
    Crate,
    Feature,
    App,
}

struct Member {
    manifest: String,
    folder: String,
    tier: Tier,
    /// The crates it needs, and whether only to build.
    needs: BTreeMap<String, bool>,
}

fn members(repo: &Repo) -> Result<BTreeMap<String, Member>, Failed> {
    let found = packages(repo, "Cargo.toml")?.into_iter().filter_map(|own| {
        let manifest = place(repo, &own["manifest_path"])?;
        let folder = manifest.strip_suffix("/Cargo.toml")?.to_owned();
        let tier = match folder.split('/').next()? {
            "crates" => Tier::Crate,
            "features" => Tier::Feature,
            "apps" => Tier::App,
            _ => Tier::Other,
        };
        let mut needs = BTreeMap::new();
        for need in own["dependencies"]
            .as_array()?
            .iter()
            .filter(|need| need["kind"] != "dev")
        {
            let built = need["kind"] == "build";
            *needs
                .entry(need["name"].as_str()?.to_owned())
                .or_insert(built) &= built;
        }
        let member = Member {
            manifest,
            folder,
            tier,
            needs,
        };
        Some((own["name"].as_str()?.to_owned(), member))
    });
    Ok(found.collect())
}

/// The names each package of `Cargo.lock` needs, and whether it comes from elsewhere.
fn locked(repo: &Repo) -> Result<BTreeMap<String, (bool, BTreeSet<String>)>, Failed> {
    let text = repo.read("Cargo.lock")?.replace("\r\n", "\n");
    let mut found = BTreeMap::<String, (bool, BTreeSet<String>)>::new();
    for block in text.split("[[package]]\n").skip(1) {
        let name = block
            .lines()
            .find_map(|line| line.strip_prefix("name = \"")?.strip_suffix('"'));
        let name = name.ok_or("Cargo.lock: a package without a name")?;
        let own = found.entry(name.to_owned()).or_default();
        own.0 |= block.contains("\nsource = ");
        let needs = block
            .lines()
            .filter_map(|line| line.strip_prefix(" \"")?.split(['"', ' ']).next());
        own.1.extend(needs.map(str::to_owned));
    }
    Ok(found)
}

fn is_rune(name: &str) -> bool {
    name == "rune" || name.starts_with("rune-")
}

/// Exceptions that stand for now, and those that were needed.
struct Exceptions {
    known: BTreeMap<String, bool>,
    errors: Vec<String>,
    notes: Vec<String>,
}

impl Exceptions {
    fn read(repo: &Repo) -> Result<Self, Failed> {
        let known = listed(repo, EXCEPTIONS)?.into_iter().map(|line| {
            let shape = re!(r"^[a-z0-9_-]+\s+[a-z0-9_-]+\s*->\s*[a-z0-9_-]+$");
            if !shape.is_match(&line) {
                return Err(format!("{EXCEPTIONS}: cannot read `{line}`"));
            }
            Ok((
                line.replace("->", " -> ")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
                false,
            ))
        });
        Ok(Self {
            known: known.collect::<Result<_, _>>()?,
            errors: vec![],
            notes: vec![],
        })
    }

    fn against(&mut self, rule: &str, from: &str, to: &str, text: String) {
        match self.known.get_mut(&format!("{rule} {from} -> {to}")) {
            Some(used) => {
                *used = true;
                self.notes.push(format!(
                    "  NOTE   temporary exception ({EXCEPTIONS}): {text}"
                ));
            }
            None => self.errors.push(text),
        }
    }
}

/// Rules 1 and 2: crates only depend on layers below, features not on each other, core crates
/// stay apart from what they must not know, and nothing goes in circles.
fn graph(
    repo: &Repo,
    members: &BTreeMap<String, Member>,
    found: &mut Exceptions,
) -> Result<(), Failed> {
    let locked = locked(repo)?;
    for (name, (_, needs)) in locked
        .iter()
        .filter(|(name, (elsewhere, _))| *elsewhere && !members.contains_key(*name))
    {
        for own in needs
            .iter()
            .filter(|need| members.contains_key(*need) && !locked[*need].0)
        {
            found.errors.push(format!(
                "Cargo.lock: {name}, from elsewhere, depends on the workspace crate {own}"
            ));
        }
    }
    for (name, from) in members {
        // Shortest ways to all it reaches.
        let mut ways = BTreeMap::<&str, String>::new();
        let mut todo = VecDeque::from([(name.as_str(), name.clone())]);
        while let Some((at, way)) = todo.pop_front() {
            let needs: Vec<(&str, bool)> = match (members.get(at), locked.get(at)) {
                (Some(own), _) => own
                    .needs
                    .iter()
                    .map(|(need, built)| (need.as_str(), *built))
                    .collect(),
                // Only the search crate looks at what comes from elsewhere.
                (None, Some((_, needs))) if name == "opencode-search" && !is_rune(at) => {
                    needs.iter().map(|need| (need.as_str(), false)).collect()
                }
                _ => vec![],
            };
            for (need, built) in needs {
                if need == name {
                    found.errors.push(format!(
                        "circular workspace crate dependency: {way} -> {name}"
                    ));
                } else if !ways.contains_key(need) {
                    let way = format!("{way} -> {}{need}", if built { "[build] " } else { "" });
                    ways.insert(need, way.clone());
                    todo.push_back((need, way));
                }
            }
        }
        let manifest = &from.manifest;
        for (to, way) in ways {
            if name == "opencode-search" && is_rune(to) {
                let text = format!(
                    "{manifest}: opencode-search must stay free of rune/UI dependencies (found {to} via {way})"
                );
                found.against("isolation", name, to, text);
            }
            let Some(own) = members.get(to) else { continue };
            if own.tier > from.tier {
                found.against(
                    "layer",
                    name,
                    to,
                    format!("{manifest}: upward dependency {name} -> {to} via {way}"),
                );
            }
            if own.tier == Tier::Feature && from.tier == Tier::Feature {
                let text = format!(
                    "{manifest}: cross-feature dependency {name} -> {to} via {way}; decouple via opencode-kernel"
                );
                found.against("cross-feature", name, to, text);
            }
            if APART_FROM
                .iter()
                .any(|(own, apart)| own == name && apart.contains(&to))
            {
                found.against(
                    "isolation",
                    name,
                    to,
                    format!("{manifest}: {name} must not depend on {to} (resolved via {way})"),
                );
            }
        }
    }
    Ok(())
}

/// Rule 5: how many fields `App` has, with those of the clusters it holds.
fn app_fields(repo: &Repo) -> Result<usize, Failed> {
    let app = repo.source(APP).ok_or_else(|| format!("{APP}: missing"))?;
    let mut clusters = BTreeMap::new();
    for own in repo
        .under("apps/desktop/src/")
        .filter(|own| own.path != APP)
    {
        let cells = own.text.contains("Tracked<");
        for (name, body) in brace_structs(own.clean())
            .into_iter()
            .filter(|_| cells || own.path == APP_STATE)
        {
            let fields = fields(body);
            if own.path == APP_STATE
                || fields
                    .iter()
                    .any(|field| re!(r"\bTracked<").is_match(&field.ty))
            {
                clusters.insert(name, fields);
            }
        }
    }
    fn count(fields: &[Field], clusters: &BTreeMap<String, Vec<Field>>, within: &[&str]) -> usize {
        let count = fields.iter().map(|field| {
            // A tracked field is one cell, whatever it holds.
            if re!(r"\bTracked<").is_match(&field.ty) {
                return 1;
            }
            let mut ty = field.ty.as_str();
            while let Some(inner) =
                re!(r"^(?:(?:std::boxed::)?Box|(?:std::option::)?Option)\s*<([\s\S]+)>$")
                    .captures(ty)
            {
                ty = inner.get(1).map_or("", |own| own.as_str()).trim();
            }
            let name = ty
                .split('<')
                .next()
                .unwrap_or_default()
                .trim()
                .rsplit("::")
                .next()
                .unwrap_or_default();
            match clusters.get(name) {
                Some(own) if !within.contains(&name) => {
                    count(own, clusters, &[within, &[name]].concat())
                }
                _ => 1,
            }
        });
        count.sum()
    }
    let bodies = brace_structs(app.clean());
    let body = bodies
        .get("App")
        .ok_or_else(|| format!("{APP}: cannot read `pub struct App`"))?;
    Ok(count(&fields(body), &clusters, &[]))
}

fn forbids_unsafe(own: &Source) -> bool {
    re!(r"(?m)^\s*#!\[forbid\(unsafe_code\)\]").is_match(own.clean())
}

/// Rules 7, 8 and 10, and colors written by hand: what sources must not hold.
fn sources(repo: &Repo, errors: &mut Vec<String>) {
    for own in &repo.sources {
        let path = &own.path;
        if re!(r"(?:^|/)(?:tests\.rs|[^/]+_tests?\.rs|tests/)").is_match(path) {
            errors.push(format!(
                "{path}: test file path forbidden by AGENTS.md (no automated tests)"
            ));
        }
        let test = re!(r"#\[\s*(?:test\b|cfg\s*\([^)]*\btest\b)");
        if own.text.contains("test") && test.is_match(own.clean()) {
            errors.push(format!(
                "{path}: contains #[test] or #[cfg(...test...)] (forbidden by AGENTS.md)"
            ));
        }
        let free = [
            "crates/opencode-plugin-spec/src/generated/",
            "crates/browser-pane/",
        ];
        let limited = ["apps/desktop/", "features/", "crates/"]
            .iter()
            .any(|dir| path.starts_with(dir));
        let lines = count_lines(&own.text);
        if limited && lines > sizes::SOFT && !free.iter().any(|dir| path.starts_with(dir)) {
            errors.push(format!(
                "{path}: {lines} lines exceeds hard ceiling of {}",
                sizes::SOFT
            ));
        }
        let wildcard = re!(r"(?:^|[;\n{}])\s*(?:pub(?:\([^)]*\))?\s+)?use\s+crate\s*::\s*\*\s*;");
        if path.starts_with("apps/desktop/src/")
            && own.text.contains("crate")
            && wildcard.is_match(own.clean())
        {
            errors.push(format!(
                "{path}: contains `use crate::*;` wildcard import; use explicit imports instead"
            ));
        }
        if own.text.contains("#{:02") {
            let hex = re!(
                r##"format!\(\s*"#\{:02[xX]\}\{:02[xX]\}\{:02[xX]\}(?:\{:02[xX]\})?"[^;\n]*\.[rgb]\b"##
            );
            for found in hex
                .find_iter(own.code())
                .filter(|found| !found.as_str().contains("srgb_encode"))
            {
                let line = line_at(own.code(), found.start());
                errors.push(format!(
                    "{path}:{line}: do not format rune::Color linear channels directly into #hex; call Color::hex() instead"
                ));
            }
        }
    }
}

pub fn check(repo: &Repo, _: &[String]) -> Result<Report, Failed> {
    let mut report = Report::default();
    // One revision of Rune, or each build fetches several.
    let manifest = repo.read("Cargo.toml")?;
    let lines = manifest
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default());
    let pins = lines.filter(|line| line.contains("github.com/anomalyco/rune\""));
    let pins =
        pins.filter_map(|line| Some(re!(r#"\brev\s*=\s*"([^"]+)""#).captures(line)?[1].to_owned()));
    let pins = pins.collect::<BTreeSet<_>>();
    if pins.len() > 1 {
        let pins = pins.into_iter().collect::<Vec<_>>().join(", ");
        report.error(format!(
            "Cargo.toml: mismatched anomalyco/rune revs across workspace deps/patches: {pins}"
        ));
        return Ok(report);
    }

    let members = members(repo)?;
    let mut found = Exceptions::read(repo)?;
    graph(repo, &members, &mut found)?;
    let Exceptions {
        known,
        mut errors,
        notes,
    } = found;
    report.lines = notes;
    for (line, _) in known.iter().filter(|(_, used)| !**used) {
        report.say(format!("  WARN   {EXCEPTIONS}: stale exception \"{line}\" (edge no longer exists; delete this entry)"));
    }
    for name in SAFE {
        let path = format!("crates/{name}/src/lib.rs");
        match repo.source(&path) {
            None => errors.push(format!("{path}: missing core crate")),
            Some(own) if !forbids_unsafe(own) => {
                errors.push(format!("{path}: must declare #![forbid(unsafe_code)]"))
            }
            Some(_) => {}
        }
    }
    let root = repo
        .under("apps/desktop/src/")
        .filter(|own| own.path.matches('/').count() == 3)
        .count();
    if root > ROOT_FILES {
        errors.push(format!("apps/desktop/src/: {root} root .rs files (max {ROOT_FILES}); group into domain folders (shell, session, workspace, surfaces, dialogs, plugin_host, stories)"));
    }
    let app = app_fields(repo)?;
    if app > APP_FIELDS {
        errors.push(format!("{APP}: struct App has {app} effective fields (ceiling {APP_FIELDS}); store new feature state in opencode_kernel::StateSlots or build a JS plugin"));
    }
    // Rule 6: the web app is the desktop app, and takes the features through it.
    match members.get("opencode-web") {
        None => {
            errors.push("apps/web/Cargo.toml: opencode-web missing from workspace members".into())
        }
        Some(web) => {
            if web.needs.get("opencode-desktop") != Some(&false) {
                errors.push(format!(
                    "{}: must have a normal dependency on opencode-desktop",
                    web.manifest
                ));
            }
            let twice = web.needs.keys().filter(|need| {
                members
                    .get(*need)
                    .is_some_and(|own| own.tier == Tier::Feature)
            });
            let twice = twice.map(String::as_str).collect::<Vec<_>>().join(", ");
            if !twice.is_empty() {
                errors.push(format!("{}: duplicates features/* dependencies ({twice}); depend on opencode-desktop instead", web.manifest));
            }
        }
    }
    sources(repo, &mut errors);
    // Rules 9 and 11: the crates of features.
    let mut free = BTreeSet::from(UNSAFE_FEATURES);
    for own in repo.under("features/") {
        let Some(name) = own
            .path
            .strip_prefix("features/")
            .and_then(|path| path.strip_suffix("/src/lib.rs"))
        else {
            continue;
        };
        match (free.remove(name), forbids_unsafe(own)) {
            (true, true) => report.say(format!("  WARN   {}: may use unsafe code but already declares #![forbid(unsafe_code)]; remove it from the list", own.path)),
            (false, false) => errors.push(format!("{}: pure feature crate must declare #![forbid(unsafe_code)]", own.path)),
            _ => {}
        }
    }
    errors.extend(
        free.iter().map(|name| {
            format!("the feature \"{name}\", which may use unsafe code, does not exist")
        }),
    );
    for (name, own) in members.iter().filter(|(_, own)| own.tier == Tier::Feature) {
        let expected = format!(
            "opencode-feature-{}",
            own.folder.trim_start_matches("features/")
        );
        if *name != expected {
            errors.push(format!(
                "{}: feature crate name \"{name}\" must match \"{expected}\"",
                own.manifest
            ));
        }
    }
    let known = members
        .values()
        .map(|own| own.manifest.as_str())
        .chain(APART)
        .collect::<BTreeSet<_>>();
    let manifests = repo
        .files
        .iter()
        .filter(|path| re!(r"^(?:apps|crates|features)/[^/]+/Cargo\.toml$").is_match(path));
    for path in manifests.filter(|path| !known.contains(path.as_str())) {
        errors.push(format!(
            "{path}: crate manifest is missing from root Cargo.toml [workspace.members]"
        ));
    }
    // The plugins that come with the app are CommonJS.
    for path in repo
        .files
        .iter()
        .filter(|path| path.starts_with("plugins/") && path.ends_with(".js"))
    {
        let plugin = path.split('/').nth(1).unwrap_or_default();
        if path.matches('/').count() < 2
            || !repo
                .files
                .contains(&format!("plugins/{plugin}/plugin.toml"))
        {
            continue;
        }
        let code = blank_js(&repo.find(path)?.unwrap_or_default());
        let module = re!(
            r#"(?:^|[;\n])[ \t]*(export\s+(?:default\b|const\b|let\b|var\b|function\b|async\b|class\b|\{|\*)|import\s+(?:[A-Za-z_$*{]|["']))"#
        );
        if let Some(own) = module.captures(&code).and_then(|found| found.get(1)) {
            errors.push(format!(
                "{path}:{}: Psychoscript JS plugins must use CommonJS (`require` / `module.exports`), not ESM `{}`",
                line_at(&code, own.start()),
                own.as_str()
            ));
        }
    }

    if errors.is_empty() {
        let tier = |tier| members.values().filter(|own| own.tier == tier).count();
        report.say(format!(
            "arch check: ok ({} features, {} crates, {root} apps/desktop/src root files, {app}/{APP_FIELDS} effective App fields)",
            tier(Tier::Feature),
            tier(Tier::Crate)
        ));
        return Ok(report);
    }
    errors.iter().for_each(|error| report.error(error));
    report.say(format!("arch check: {} error(s)", errors.len()));
    Ok(report)
}
