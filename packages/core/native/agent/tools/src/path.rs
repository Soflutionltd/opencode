//! Where a typed path points. The check is lexical, as in the main server: a symlink inside the
//! project is followed without asking for the directory it leads to.
use crate::Ask;
use serde_json::json;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Root {
    pub directory: PathBuf,
    /// What a leading `~` means.
    pub home: Option<PathBuf>,
    /// Where commands save their output, which the model may read without asking.
    pub outputs: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    File,
    Directory,
    /// Looked up when the path is outside the project.
    Unknown,
}

#[derive(Clone, Debug)]
pub struct Target {
    pub absolute: PathBuf,
    /// Relative to the project inside it, absolute outside.
    pub resource: String,
    /// The glob to approve for a path outside the project.
    pub external: Option<String>,
}

pub fn show(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            part => clean.push(part),
        }
    }
    clean
}

impl Root {
    pub fn resolve(&self, typed: &str, kind: Kind) -> Target {
        let home = self.home.as_deref().and_then(|home| {
            if typed == "~" {
                return Some(home.to_owned());
            }
            typed.strip_prefix("~/").map(|rest| home.join(rest))
        });
        let absolute = normalize(&home.unwrap_or_else(|| self.directory.join(typed)));
        if let Ok(inside) = absolute.strip_prefix(&self.directory) {
            let resource = match show(inside) {
                empty if empty.is_empty() => ".".into(),
                relative => relative,
            };
            return Target {
                absolute,
                resource,
                external: None,
            };
        }
        if self
            .outputs
            .as_ref()
            .is_some_and(|outputs| absolute.starts_with(outputs))
        {
            return Target {
                resource: show(&absolute),
                external: None,
                absolute,
            };
        }
        let directory = kind == Kind::Directory || (kind == Kind::Unknown && absolute.is_dir());
        let boundary = if directory {
            Some(absolute.as_path())
        } else {
            absolute.parent()
        };
        let glob = boundary.unwrap_or(&absolute).join("*");
        Target {
            resource: show(&absolute),
            external: Some(show(&glob)),
            absolute,
        }
    }
}

/// One request for every directory outside the project, in the order they were named.
pub fn external(targets: &[&Target]) -> Option<Ask> {
    let mut resources = Vec::new();
    for glob in targets.iter().filter_map(|target| target.external.as_ref()) {
        if !resources.contains(glob) {
            resources.push(glob.clone());
        }
    }
    (!resources.is_empty()).then(|| Ask {
        action: "external_directory",
        resources,
        metadata: json!({}),
    })
}
