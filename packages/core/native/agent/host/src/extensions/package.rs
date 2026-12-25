//! Snapshot an explicit, flat ES module package before entering the worker.
use super::{Bundle, Result};
use rustix::fs::{Mode, OFlags, open, openat};
use serde::Deserialize;
use std::{collections::BTreeMap, fs::File, io::Read, path::Path};

#[derive(Deserialize)]
struct Manifest {
    name: String,
    main: String,
    files: Vec<String>,
    #[serde(rename = "type")]
    kind: String,
}

fn filename(name: &str) -> Result<&str> {
    let name = name.strip_prefix("./").unwrap_or(name);
    if name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
        || !(name.ends_with(".js") || name.ends_with(".mjs"))
    {
        return Err("Invalid module name");
    }
    Ok(name)
}

pub(super) fn source(path: &Path) -> Result<Bundle> {
    if !path.is_absolute() {
        return Err("Expected absolute extension path");
    }
    let package = path.is_dir();
    let folder = if package {
        path
    } else {
        path.parent().ok_or("Missing directory")?
    };
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let dir = open(folder, flags | OFlags::DIRECTORY, Mode::empty())
        .map_err(|_| "Invalid extension directory")?;
    let mut budget = 1024 * 1024;
    let mut read = |name: &str| -> Result<String> {
        let file =
            File::from(openat(&dir, name, flags, Mode::empty()).map_err(|_| "Cannot open module")?);
        if !file.metadata().map_err(|_| "Missing module")?.is_file() {
            return Err("Expected regular file");
        }
        let mut text = String::new();
        let size = file
            .take(budget + 1)
            .read_to_string(&mut text)
            .map_err(|_| "Invalid module")?;
        budget = budget
            .checked_sub(size as u64)
            .ok_or("Extension too large")?;
        Ok(text)
    };
    let mut modules = BTreeMap::new();
    let (text, legacy_id) = if package {
        let manifest: Manifest = serde_json::from_str(&read("package.json")?)
            .map_err(|_| "Invalid extension manifest")?;
        if manifest.kind != "module"
            || manifest.files.len() > 65
            || manifest.name.trim().is_empty()
            || manifest.name.len() > 128
            || manifest.name.chars().any(char::is_control)
        {
            return Err("Unsupported extension package");
        }
        let main = filename(&manifest.main)?;
        for entry in manifest.files {
            let name = filename(&entry)?;
            if name == main {
                continue;
            }
            if modules.len() >= 64 || modules.insert(name.to_owned(), read(name)?).is_some() {
                return Err("Invalid module list");
            }
        }
        (read(main)?, manifest.name)
    } else {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("Invalid extension")?;
        let id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("Invalid identity")?;
        (read(filename(name)?)?, id.to_owned())
    };
    Ok(Bundle {
        text,
        legacy_id,
        modules,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn only_listed_sibling_modules_are_snapshotted() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        fs::write(dir.join("index.js"), "import './extra.js'").unwrap();
        let manifest = |file: &str| {
            fs::write(dir.join("package.json"),serde_json::json!({"type":"module","name":"letters","main":"./index.js","files":[file]}).to_string()).unwrap()
        };
        manifest("../extra.js");
        assert!(source(dir).is_err());
        manifest("extra.js");
        std::os::unix::fs::symlink(dir.join("index.js"), dir.join("extra.js")).unwrap();
        assert!(source(dir).is_err());
        fs::remove_file(dir.join("extra.js")).unwrap();
        fs::write(dir.join("extra.js"), "export const k=1").unwrap();
        fs::write(dir.join("hidden.js"), "export const k=2").unwrap();
        let snapshot = source(dir).unwrap();
        assert_eq!(snapshot.modules.len(), 1);
        assert_eq!(snapshot.modules["extra.js"], "export const k=1");
    }
}
