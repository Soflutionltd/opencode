//! The access choices the settings page and the desktop window leave on disk, as the service reads them.
use super::{Layer, Rule};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// Size after which the history starts again in a new file.
const HISTORY: u64 = 262_144;

/// The part of `settings.json` that decides what is allowed.
#[derive(Deserialize)]
pub struct Rules {
    pub rules: Vec<Rule>,
    pub memory: bool,
}

impl Rules {
    pub fn layer(&self) -> Layer<'_> {
        Layer {
            rules: &self.rules,
            memory: self.memory,
        }
    }
}

/// The access the user chose for one conversation.
#[derive(Deserialize)]
pub struct Choice {
    pub revision: Option<u64>,
    pub mode: String,
    pub rules: [String; 4],
}

impl Choice {
    /// What applies until the user chooses: ArcCode approves ordinary work for them. The window
    /// knows it by the same revision.
    pub fn standard() -> Self {
        Self {
            revision: Some(1),
            mode: "review".into(),
            rules: ["ask"; 4].map(Into::into),
        }
    }
}

/// Where a project's own settings are.
pub fn folder(root: &Path, project: &Path) -> PathBuf {
    let key = Sha256::digest(project.as_os_str().as_encoded_bytes());
    root.join("folders").join(format!("{key:x}"))
}

/// A missing file is an empty choice. An unreadable one is an error, never an empty choice.
fn optional(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn effect(name: &str) -> bool {
    matches!(name, "ask" | "allow" | "deny")
}

pub fn rules(folder: &Path) -> io::Result<Rules> {
    let Some(text) = optional(&folder.join("settings.json"))? else {
        return Ok(Rules {
            rules: vec![],
            memory: true,
        });
    };
    let found: Rules = serde_json::from_str(&text)?;
    if !found.rules.iter().all(|rule| effect(&rule.effect)) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(found)
}

pub fn choice(root: &Path, session: &str) -> io::Result<Option<Choice>> {
    let named = session.strip_prefix("ses_").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    });
    if !named {
        return Ok(None);
    }
    let Some(text) = optional(&root.join("approvals").join(format!("{session}.json")))? else {
        return Ok(None);
    };
    let found: Choice = serde_json::from_str(&text)?;
    if !matches!(
        found.mode.as_str(),
        "ask" | "protected" | "review" | "full" | "custom"
    ) || !found.rules.iter().all(|rule| effect(rule))
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(found))
}

/// Adds a line to the history the settings page shows.
pub fn record(
    folder: &Path,
    time: &str,
    action: &str,
    effect: &str,
    origin: &str,
) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    let path = folder.join("history.jsonl");
    if fs::metadata(&path).is_ok_and(|info| info.len() > HISTORY) {
        fs::rename(&path, folder.join("history.jsonl.previous"))?;
    }
    let action = action.chars().take(120).collect::<String>();
    let line = json!({"time":time,"action":action,"effect":effect,"origin":origin});
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    // One write, so two services never mix their lines.
    file.write_all(format!("{line}\n").as_bytes())
}

/// The name rules know an action by: the real server and tool of an MCP call, also through McpHub.
pub fn target(action: &str, metadata: &Value) -> String {
    let lower = action.to_lowercase();
    if !lower.starts_with("mcphub_") {
        return match metadata["arcMcp"].as_str() {
            Some(name) => format!("mcp.{}", name.to_lowercase()),
            None => action.into(),
        };
    }
    if lower == "mcphub_mcphub_search" {
        return "mcp.discovery".into();
    }
    let part = |key: &str| {
        metadata["input"][key].as_str().filter(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        })
    };
    match (part("server"), part("tool")) {
        (Some(server), Some(tool)) if lower == "mcphub_mcphub_call" => {
            format!("mcp.{server}.{tool}").to_lowercase()
        }
        _ => "mcp.opaque".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_through_the_hub_is_named_by_its_real_destination() {
        let call = json!({"arcMcp":"McpHub.mcphub_call","input":{"server":"Github","tool":"push"}});
        assert_eq!(target("McpHub_mcphub_call", &call), "mcp.github.push");
        assert_eq!(
            target("Github_push", &json!({"arcMcp":"Github.push"})),
            "mcp.github.push"
        );
        assert_eq!(target("McpHub_mcphub_search", &call), "mcp.discovery");
        for (action, input) in [
            ("McpHub_mcphub_batch", json!({"server":"a","tool":"b"})),
            ("McpHub_mcphub_call", json!({"server":"a b","tool":"c"})),
            ("McpHub_mcphub_call", json!({"tool":"c"})),
        ] {
            assert_eq!(target(action, &json!({"input":input})), "mcp.opaque");
        }
        assert_eq!(target("shell", &json!({"command":"ls"})), "shell");
    }

    #[test]
    fn a_missing_choice_is_empty_and_a_damaged_one_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        assert!(rules(root).unwrap().rules.is_empty());
        assert!(choice(root, "ses_a").unwrap().is_none());
        fs::create_dir(root.join("approvals")).unwrap();
        let save = |text: &str| fs::write(root.join("approvals/ses_a.json"), text).unwrap();
        save(r#"{"revision":7,"mode":"full","rules":["ask","ask","ask","ask"]}"#);
        assert_eq!(choice(root, "ses_a").unwrap().unwrap().revision, Some(7));
        assert!(choice(root, "../approvals/ses_a").unwrap().is_none());
        save(r#"{"mode":"everything","rules":["ask","ask","ask","ask"]}"#);
        assert!(choice(root, "ses_a").is_err());
        let settings = r#"{"rules":[{"action":"edit","effect":"block","match":""}],"memory":true}"#;
        fs::write(root.join("settings.json"), settings).unwrap();
        assert!(rules(root).is_err());
    }
}
