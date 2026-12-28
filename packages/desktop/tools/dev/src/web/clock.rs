//! The web build names no clock of the standard library: `std::time::Instant` and
//! `SystemTime::now` panic in a browser, where `rune::time`'s are the page's clocks (natively they
//! are the standard ones, so clippy can not say this). This walks every crate of the workspace that
//! the web build compiles through its `mod` declarations, without what is compiled out for wasm32.
use super::text;
use crate::{re, repo::Failed, scan};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

const TARGET: &str = "wasm32-unknown-unknown";

#[derive(Default)]
struct Walk {
    seen: BTreeSet<PathBuf>,
    files: usize,
    bad: BTreeSet<(PathBuf, usize)>,
}

pub fn run(entry: &str) -> Result<ExitCode, Failed> {
    let root = crate::root()?;
    let out = Command::new("cargo")
        .args([
            "metadata",
            "--format-version",
            "1",
            "--filter-platform",
            TARGET,
        ])
        .current_dir(&root)
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("cargo metadata: {error}"))?;
    if !out.status.success() {
        return Err("cargo metadata failed".into());
    }
    let about = serde_json::from_slice::<Value>(&out.stdout).map_err(|error| error.to_string())?;
    let list = |own: &Value| own.as_array().cloned().unwrap_or_default();
    let members = list(&about["workspace_members"]);
    let (packages, nodes) = (list(&about["packages"]), list(&about["resolve"]["nodes"]));
    let start = packages
        .iter()
        .find(|own| own["name"] == entry && members.contains(&own["id"]));
    let start = start.ok_or_else(|| format!("no workspace package {entry}"))?;

    // The entry, and what it needs outside its tests and build scripts.
    let (mut crates, mut queue) = (Vec::new(), vec![start["id"].clone()]);
    while let Some(id) = queue.pop() {
        if crates.contains(&id) || !members.contains(&id) {
            continue;
        }
        let node = nodes.iter().find(|own| own["id"] == id);
        let needs = node.map(|own| list(&own["deps"])).unwrap_or_default();
        let normal = needs.iter().filter(|own| {
            list(&own["dep_kinds"])
                .iter()
                .any(|kind| kind["kind"].is_null())
        });
        queue.extend(normal.map(|own| own["pkg"].clone()));
        crates.push(id);
    }
    let mut walk = Walk::default();
    for own in packages.iter().filter(|own| crates.contains(&own["id"])) {
        for target in list(&own["targets"]) {
            let library = |kind: &Value| {
                ["lib", "cdylib", "rlib", "staticlib"]
                    .iter()
                    .any(|own| kind == own)
            };
            if let Some(path) = target["src_path"]
                .as_str()
                .filter(|_| list(&target["kind"]).iter().any(library))
            {
                walk.file(path.as_ref(), true)?;
            }
        }
    }
    if walk.bad.is_empty() {
        println!(
            "web clock: {} files in {} crates, no std::time::Instant or SystemTime::now",
            walk.files,
            crates.len()
        );
        return Ok(ExitCode::SUCCESS);
    }
    eprintln!(
        "std's clock in the web build (Instant and SystemTime::now panic in a browser; use rune::time's, or web_time's where rune isn't a dependency):"
    );
    for (file, line) in &walk.bad {
        eprintln!(
            "  {}:{line}",
            file.strip_prefix(&root).unwrap_or(file).display()
        );
    }
    Ok(ExitCode::FAILURE)
}

impl Walk {
    /// `owner`: its child modules are beside it, and not in a folder of its name.
    fn file(&mut self, path: &Path, owner: bool) -> Result<(), Failed> {
        if !path.exists() || !self.seen.insert(path.to_path_buf()) {
            return Ok(());
        }
        self.files += 1;
        let code = compiled(scan::strip_rust(&text(path)?, false));
        let head = re!(r"^\s*((?:#!\[[^\]]*\]\s*)+)").find(&code);
        if head.is_some_and(|own| !kept(own.as_str())) {
            return Ok(());
        }
        let dir = path.parent().unwrap_or(path);
        let named = path.file_name().is_some_and(|own| own == "mod.rs");
        let own = path.with_extension("");
        self.modules(&code, dir, if owner || named { dir } else { &own })?;

        // `SystemTime` alone is a plain value, such as the time of a file: only its `now` panics.
        let now = re!(
            r"std::time::SystemTime::now|use\s+std::time::(?:SystemTime\b|\{[^}]*\bSystemTime\b[^}]*\})"
        );
        let mut clocks = vec![re!(
            r"((?:#\[[^\]]*\]\s*)*)[^\n;{}]*std::time::(?:Instant\b|\{[^}]*\bInstant\b[^}]*\})"
        )];
        if now.is_match(&code) {
            clocks.push(re!(r"((?:#\[[^\]]*\]\s*)*)[^\n;{}]*SystemTime::now\b"));
        }
        for own in clocks.iter().flat_map(|clock| clock.captures_iter(&code)) {
            let (Some(whole), Some(attrs)) = (own.get(0), own.get(1)) else {
                continue;
            };
            if kept(attrs.as_str()) {
                let line = code[..whole.start() + attrs.len()].matches('\n').count() + 1;
                self.bad.insert((path.to_path_buf(), line));
            }
        }
        Ok(())
    }

    /// The files of the modules a text declares: `beside` is where its file is, and `dir` where its
    /// children are.
    fn modules(&mut self, code: &str, beside: &Path, dir: &Path) -> Result<(), Failed> {
        let mut code = code.to_owned();
        while let Some(own) =
            re!(r"(?:pub(?:\([^)]*\))?\s+)?mod\s+(?:r#)?(\w+)\s*\{").captures(&code)
        {
            let (whole, name) = (
                own.get(0).map_or(0..0, |own| own.range()),
                own[1].to_owned(),
            );
            let end = block_end(&code, whole.end - 1);
            self.modules(&code[whole.end..end], beside, &dir.join(name))?;
            let after = code.len().min(end + 1);
            code.replace_range(whole.start..after, "");
        }
        for own in re!(r"((?:#\[[^\]]*\]\s*)*)(?:pub(?:\([^)]*\))?\s+)?mod\s+(?:r#)?(\w+)\s*;")
            .captures_iter(&code)
        {
            let (attrs, name) = (&own[1], &own[2]);
            if !kept(attrs) {
                continue;
            }
            if let Some(path) = re!(r#"#\[path\s*=\s*"([^"]+)"\]"#).captures(attrs) {
                let path = beside.join(&path[1]);
                self.file(&path, path.ends_with("mod.rs"))?;
                continue;
            }
            let flat = dir.join(format!("{name}.rs"));
            if flat.exists() {
                self.file(&flat, false)?;
            } else {
                self.file(&dir.join(name).join("mod.rs"), true)?;
            }
        }
        Ok(())
    }
}

/// Where the block that opens at a place closes.
fn block_end(code: &str, open: usize) -> usize {
    let mut depth = 0;
    let own = code[open..].bytes().position(|byte| {
        match byte {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        depth == 0
    });
    own.map_or(code.len(), |by| open + by)
}

/// Whether every `cfg` of some attributes holds for the web build.
fn kept(attrs: &str) -> bool {
    re!(r"#!?\[cfg\(([\s\S]*?)\)\]")
        .captures_iter(attrs)
        .all(|own| holds(&own[1]))
}

/// The text without the blocks whose `cfg` leaves them out of the web build, their lines kept.
fn compiled(mut code: String) -> String {
    loop {
        let own = re!(r"#\[cfg\(([\s\S]*?)\)\]")
            .captures_iter(&code)
            .find_map(|own| {
                let whole = own.get(0)?.range();
                let open = code[whole.end..].find([';', '{'])? + whole.end;
                (code[open..].starts_with('{') && !holds(&own[1])).then_some((whole.start, open))
            });
        let Some((start, open)) = own else {
            return code;
        };
        let end = code.len().min(block_end(&code, open) + 1);
        let lines = "\n".repeat(code[start..end].matches('\n').count());
        code.replace_range(start..end, &lines);
    }
}

/// Whether a `cfg` holds for the web build. A feature counts as on, and a bare name other than
/// `debug_assertions` as off.
fn holds(predicate: &str) -> bool {
    one(&mut predicate.trim())
}

fn one(rest: &mut &str) -> bool {
    let more = |c: char| !(c.is_alphanumeric() || matches!(c, '_' | ':'));
    let (name, after) = rest.split_at(rest.find(more).unwrap_or(rest.len()));
    *rest = after.trim_start();
    if let Some(after) = rest.strip_prefix('(') {
        *rest = after.trim_start();
        let mut parts = Vec::new();
        while !rest.is_empty() && !rest.starts_with(')') {
            let before = rest.len();
            parts.push(one(rest));
            *rest = rest.trim_start();
            *rest = rest.strip_prefix(',').unwrap_or(rest).trim_start();
            if rest.len() == before {
                break;
            }
        }
        *rest = rest.strip_prefix(')').unwrap_or(rest);
        return match name {
            "not" => !parts.first().copied().unwrap_or_default(),
            "all" => parts.iter().all(|own| *own),
            "any" => parts.contains(&true),
            _ => true,
        };
    }
    if let Some(after) = rest.strip_prefix('=') {
        let after = after.trim_start().strip_prefix('"').unwrap_or_default();
        let (value, after) = after.split_once('"').unwrap_or_default();
        *rest = after;
        return match name {
            "target_arch" => value == "wasm32",
            "target_family" => value == "wasm",
            "target_os" => matches!(value, "unknown" | "none"),
            "target_vendor" => value == "unknown",
            _ => true,
        };
    }
    name == "debug_assertions"
}

#[cfg(test)]
mod tests {
    use super::{compiled, holds};

    #[test]
    fn what_the_web_does_not_compile_is_left_out() {
        assert!(holds("target_arch = \"wasm32\""));
        assert!(!holds("not(target_arch = \"wasm32\")"));
        assert!(holds(
            "all(any(windows, target_family = \"wasm\"), feature = \"a\")"
        ));
        assert!(!holds("all(unix, debug_assertions)"));
        assert!(!holds("test"));
        let code = "a;\n#[cfg(test)]\nmod b {\n{ c }\n}\n#[cfg(debug_assertions)]\nfn d() {}\n#[cfg(test)]\nuse e;";
        let left = "a;\n\n\n\n\n#[cfg(debug_assertions)]\nfn d() {}\n#[cfg(test)]\nuse e;";
        assert_eq!(compiled(code.into()), left);
    }
}
