//! The files of a skill that is installed, so that the user can read what their agents do.
use super::super::{Failure, Reply, Shared, skills, unavailable};
use super::{MANIFEST, installed, missing};
use axum::{
    Json,
    extract::{Query, State},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// A folder can hold more than a skill. What is past this is left out.
const MOST: usize = 400;
const ENTRIES: usize = 4_000;
const TEXT: u64 = 256 * 1024;
/// Made by programs when they run, or kept by tools.
const LEFT: [&str; 4] = [".git", "__pycache__", "node_modules", ".DS_Store"];
const PROGRAMS: [&str; 24] = [
    "applescript",
    "bash",
    "bat",
    "cjs",
    "cmd",
    "command",
    "exe",
    "fish",
    "go",
    "jar",
    "js",
    "lua",
    "mjs",
    "php",
    "pl",
    "ps1",
    "py",
    "rb",
    "rs",
    "scpt",
    "sh",
    "swift",
    "ts",
    "zsh",
];
/// Some copies make every file executable.
const WORDS: [&str; 12] = [
    "csv", "gif", "html", "jpeg", "jpg", "json", "md", "mdx", "png", "svg", "txt", "yaml",
];

#[derive(Deserialize)]
pub struct Asked {
    #[serde(rename = "location[directory]")]
    directory: Option<PathBuf>,
    key: String,
    /// Where it is installed, when it is the user's own.
    scope: Option<String>,
    /// One of its files, to read it.
    file: Option<String>,
}

/// Its files, and whether some were left out.
fn list(folder: &Path) -> (Vec<Value>, bool) {
    let mut more = false;
    let (mut found, mut folders, mut seen) = (Vec::new(), vec![folder.to_owned()], 0);
    while let Some(own) = folders.pop() {
        for entry in fs::read_dir(own).into_iter().flatten().flatten() {
            seen += 1;
            if found.len() == MOST || seen > ENTRIES {
                return (found, true);
            }
            let (path, Ok(kind)) = (entry.path(), entry.file_type()) else {
                continue;
            };
            if LEFT.iter().any(|name| entry.file_name() == *name) {
                more |= entry.file_name() == "node_modules";
                continue;
            }
            if kind.is_dir() {
                folders.push(path);
                continue;
            }
            let (Ok(name), Ok(info)) = (path.strip_prefix(folder), fs::metadata(&path)) else {
                continue;
            };
            let end = path.extension().unwrap_or_default().to_string_lossy();
            let end = end.to_ascii_lowercase();
            let program = PROGRAMS.contains(&&*end)
                || (info.permissions().mode() & 0o111 != 0 && !WORDS.contains(&&*end));
            found.push(json!({"name":name.to_string_lossy(),"bytes":info.len(),"program":program}));
        }
    }
    (found, more)
}

/// A file as text, or nothing when it is not one or is too long to be shown.
fn text(folder: &Path, name: &str) -> Result<Option<String>, Failure> {
    let folder = folder.canonicalize().map_err(|_| missing())?;
    let path = folder.join(name).canonicalize().map_err(|_| missing())?;
    let info = fs::metadata(&path).map_err(|_| missing())?;
    // Nor through a link that leads elsewhere.
    if !path.starts_with(&folder) || !info.is_file() {
        return Err(missing());
    }
    if info.len() > TEXT {
        return Ok(None);
    }
    let bytes = fs::read(&path).map_err(|_| missing())?;
    Ok(String::from_utf8(bytes).ok())
}

pub async fn show(State(main): State<Shared>, Query(asked): Query<Asked>) -> Reply {
    let host = main.at(asked.directory.as_deref()).await?;
    let known = installed::everything(&host).await?;
    let mut rows = known["skills"].as_array().into_iter().flatten();
    // The path comes from what is installed, never from who asks.
    let row = rows
        .find(|own| own["key"] == *asked.key && own["scope"].as_str() == asked.scope.as_deref());
    let path = row.ok_or_else(missing)?["path"].as_str();
    let path = path.map(PathBuf::from).filter(|own| own.is_absolute());
    let Some(path) = path else {
        // One of the app itself, or of a server, is not in a folder.
        let skill = skills::find(&host, &asked.key).await?.ok_or_else(missing)?;
        return Ok(Json(match asked.file {
            Some(_) => json!({"text":skill.body}),
            None => json!({"files":[{"name":MANIFEST,"bytes":skill.body.len(),"program":false}]}),
        }));
    };
    let work = move || {
        let folder = path.parent().ok_or_else(missing)?;
        let whole = path.ends_with(MANIFEST);
        let alone = path.file_name().unwrap_or_default().to_string_lossy();
        match asked.file {
            Some(name) if whole || name == *alone => Ok(json!({"text":text(folder, &name)?})),
            Some(_) => Err(missing()),
            // A file among others is a skill by itself.
            None if !whole => {
                let bytes = fs::metadata(&path).map_err(|_| missing())?.len();
                Ok(json!({"files":[{"name":alone,"bytes":bytes,"program":false}]}))
            }
            None => {
                let (mut files, more) = list(folder);
                files.sort_by_cached_key(|own| {
                    let name = own["name"].as_str().unwrap_or_default().to_owned();
                    (name != MANIFEST, name.contains('/'), name.to_lowercase())
                });
                Ok(json!({"files":files,"more":more}))
            }
        }
    };
    let shown = tokio::task::spawn_blocking(work).await;
    shown.map_err(|_| unavailable())?.map(Json)
}
