//! Plugins made for other agents. ArcCode takes their skills, commands, agents and MCP servers from a
//! folder of `library/`, each named after its plugin. Their hooks and other programs are not run.
use super::super::{
    commands::Source,
    config::{Entry, Mode, markdown},
    edits::{Effect, Rule},
};
use arccode_library::Need;
use regex::{Captures, Regex};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
};
use yaml_serde::Value as Yaml;

/// Where they are in a configuration folder.
pub const PLACE: &str = "library";
/// The servers of one, written when it is installed.
pub const RECORD: &str = ".arccode-plugin.json";
pub const ABOUT: &str = ".claude-plugin/plugin.json";
pub const SERVERS: &str = ".mcp.json";
/// How these files name the folder they are in.
const ROOTS: [&str; 2] = ["${CLAUDE_PLUGIN_ROOT}", "${CLAUDE_PLUGIN_DATA}"];

static HOLES: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\$\{([A-Za-z0-9_.]+)(?::-([^}]*))?\}").ok());

/// The plugins of a configuration folder that are on, with their names.
pub fn installed(folder: &Path) -> Vec<(String, PathBuf)> {
    let entries = fs::read_dir(folder.join(PLACE)).into_iter().flatten();
    let entries = entries.flatten().filter_map(|entry| {
        let name = entry.file_name().into_string().ok()?;
        let whole = !name.starts_with('.') && entry.path().join(RECORD).is_file();
        whole.then(|| (name, entry.path()))
    });
    let mut found = entries.collect::<Vec<_>>();
    found.sort();
    found
}

/// The files that say what a plugin sets.
pub fn files(folder: &Path) -> Vec<PathBuf> {
    let own = installed(folder).into_iter();
    own.flat_map(|(_, path)| {
        let agents = markdown::files(&path).map(|(_, file, _)| file);
        agents.chain([path.join(RECORD)]).collect::<Vec<_>>()
    })
    .collect()
}

pub fn commands(name: &str, folder: &Path) -> Source {
    Source::Plugin(name.to_owned(), folder.to_owned())
}

/// Its agents, as subagents that can do no more than any other. The models they ask for belong to
/// one provider, so they keep the one of the conversation.
pub fn agents(name: &str, folder: &Path) -> Vec<(String, Entry)> {
    let files = markdown::files(folder).filter(|(.., primary)| !primary);
    let found = files.filter_map(|(base, path, _)| {
        let text = fs::read_to_string(&path).ok()?;
        let (fields, prompt) = markdown::parse(&text)?;
        let inner = path.strip_prefix(base).ok()?.with_extension("");
        let entry = Entry {
            system: Some(prompt.trim().to_owned()),
            description: fields
                .get("description")
                .and_then(Yaml::as_str)
                .map(str::to_owned),
            mode: Some(Mode::Subagent),
            permissions: fields.get("tools").map(withheld),
            ..Entry::default()
        };
        Some((format!("{name}:{}", inner.to_string_lossy()), entry))
    });
    found.collect()
}

/// What a list of tools leaves out. It never allows anything.
fn withheld(tools: &Yaml) -> Vec<Rule> {
    const TOOLS: [(&str, &[&str]); 5] = [
        ("edit", &["Write", "Edit", "MultiEdit", "NotebookEdit"]),
        ("shell", &["Bash"]),
        ("webfetch", &["WebFetch"]),
        ("websearch", &["WebSearch"]),
        ("subagent", &["Task", "Agent"]),
    ];
    let listed = match tools {
        Yaml::String(text) => text.split(',').map(str::to_owned).collect(),
        Yaml::Sequence(own) => {
            let own = own.iter().filter_map(Yaml::as_str);
            own.map(str::to_owned).collect::<Vec<_>>()
        }
        _ => return vec![],
    };
    // `Bash(git:*)` is a shell too.
    let listed = listed
        .iter()
        .map(|own| own.split('(').next().unwrap_or(own).trim());
    let listed = listed.filter(|own| !own.is_empty()).collect::<Vec<_>>();
    if listed.is_empty() || listed.contains(&"*") {
        return vec![];
    }
    let missing = TOOLS
        .iter()
        .filter(|(_, names)| !names.iter().any(|name| listed.contains(name)));
    let rules = missing.map(|(action, _)| Rule {
        action: (*action).to_owned(),
        resource: "*".to_owned(),
        effect: Effect::Deny,
    });
    rules.collect()
}

/// What a plugin holds, from the paths of its files.
#[derive(Serialize, Default, PartialEq, Debug)]
pub struct Parts {
    pub skills: Vec<String>,
    pub commands: Vec<String>,
    pub agents: Vec<String>,
    /// Whether it has programs that other agents start by themselves.
    pub hooks: bool,
}

pub fn parts<'a>(files: impl Iterator<Item = &'a str>) -> Parts {
    let mut parts = Parts::default();
    for path in files {
        let named = |place: &str| {
            let own = path.strip_prefix(place)?.strip_suffix(".md")?;
            Some(own.to_owned())
        };
        if let Some(own) = path
            .strip_prefix("skills/")
            .and_then(|own| own.strip_suffix("/SKILL.md"))
        {
            let own = own.rsplit('/').next().unwrap_or(own);
            parts.skills.push(own.to_owned());
        } else if let Some(own) = named("commands/") {
            parts.commands.push(own);
        } else if let Some(own) = named("agents/") {
            parts.agents.push(own);
        }
        parts.hooks |= path.starts_with("hooks/");
    }
    parts
}

/// The servers of a plugin, from its files.
pub fn servers(about: Option<&[u8]>, own: Option<&[u8]>) -> Map<String, Value> {
    let read = |text: Option<&[u8]>| serde_json::from_slice::<Value>(text?).ok();
    let mut found = Map::new();
    let about = read(about).unwrap_or_default();
    for mut value in [read(own).unwrap_or_default(), about["mcpServers"].clone()] {
        let nested = value["mcpServers"].take();
        let value = if nested.is_object() { nested } else { value };
        if let Value::Object(value) = value {
            let known = |own: &Value| own["url"].is_string() || own["command"].is_string();
            found.extend(value.into_iter().filter(|(_, own)| known(own)));
        }
    }
    found
}

/// Everything a server says, where the user has something to give.
fn holes(value: &Value, found: &mut Vec<Need>) {
    match value {
        Value::String(text) => {
            let regex = HOLES.iter().flat_map(|regex| regex.captures_iter(text));
            for own in regex.filter(|own| own.get(2).is_none() && !ROOTS.contains(&&own[0])) {
                let name = own[1].to_owned();
                if found.iter().any(|known| known.name == name) {
                    continue;
                }
                let upper = name.to_uppercase();
                let secret = ["KEY", "TOKEN", "SECRET", "PASS", "CREDENTIAL"];
                found.push(Need {
                    secret: secret.iter().any(|word| upper.contains(word)),
                    name,
                    about: String::new(),
                    prefix: String::new(),
                });
            }
        }
        Value::Array(own) => own.iter().for_each(|own| holes(own, found)),
        Value::Object(own) => own.values().for_each(|own| holes(own, found)),
        _ => {}
    }
}

pub fn needs(servers: &Map<String, Value>) -> Vec<Need> {
    let mut found = Vec::new();
    servers.values().for_each(|own| holes(own, &mut found));
    found
}

/// The servers as the configuration writes them. `given` is what stands for each need. Those that try
/// to read files or variables of the user by themselves are refused.
pub fn configured(
    servers: Map<String, Value>,
    root: &Path,
    given: &BTreeMap<String, String>,
) -> Option<Value> {
    let root = root.to_string_lossy();
    let fill = |text: &str| {
        if text.contains("{file:") || text.contains("{env:") {
            return None;
        }
        let text = ROOTS
            .iter()
            .fold(text.to_owned(), |text, own| text.replace(own, &root));
        let filled = HOLES.as_ref()?.replace_all(&text, |own: &Captures| {
            let usual = own.get(2).map(|own| own.as_str().to_owned());
            let given = given.get(&own[1]).cloned();
            given.or(usual).unwrap_or_default()
        });
        Some(filled.into_owned())
    };
    let words = |value: &Value| {
        let own = value.as_object().into_iter().flatten();
        let own = own.map(|(name, own)| match own {
            Value::String(text) => Some((name.clone(), json!(fill(text)?))),
            Value::Number(_) | Value::Bool(_) => Some((name.clone(), json!(own.to_string()))),
            _ => None,
        });
        own.collect::<Option<Map<_, _>>>()
    };
    let mut found = Map::new();
    for (name, own) in servers {
        let mut entry = if let Some(url) = own["url"].as_str() {
            let url = fill(url)?;
            if !url.starts_with("https://") && !url.starts_with("http://127.0.0.1") {
                return None;
            }
            json!({"type":"remote","url":url})
        } else {
            let mut command = vec![fill(own["command"].as_str()?)?];
            for word in own["args"].as_array().into_iter().flatten() {
                command.push(fill(word.as_str()?)?);
            }
            json!({"type":"local","command":command})
        };
        for (from, to) in [("headers", "headers"), ("env", "environment")] {
            let given = words(&own[from])?;
            if !given.is_empty() {
                entry[to] = given.into();
            }
        }
        found.insert(name, entry);
    }
    Some(json!({"mcp":{"servers":found}}))
}

/// A text of a plugin once its folder is known.
pub fn placed(path: &str, content: Vec<u8>, root: &Path) -> Vec<u8> {
    if !path.ends_with(".md") {
        return content;
    }
    match String::from_utf8(content) {
        Ok(text) => {
            let root = root.to_string_lossy();
            let text = ROOTS
                .iter()
                .fold(text, |text, own| text.replace(own, &root));
            text.into_bytes()
        }
        Err(kept) => kept.into_bytes(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_ask_for_what_they_need_and_read_nothing_else() {
        let own = br#"{"mcpServers":{
            "web":{"type":"http","url":"https://a.test/mcp","headers":{"Authorization":"Bearer ${A_TOKEN}"}},
            "run":{"command":"node","args":["${CLAUDE_PLUGIN_ROOT}/a.js"],"env":{"MODE":"${MODE:-fast}","PORT":3}},
            "note":"no"}}"#;
        let found = servers(None, Some(own));
        let wanted = needs(&found);
        assert_eq!(wanted.len(), 1);
        assert!(wanted[0].name == "A_TOKEN" && wanted[0].secret);
        let given = BTreeMap::from([("A_TOKEN".to_owned(), "{file:/s/0}".to_owned())]);
        let done = configured(found, Path::new("/p"), &given).unwrap();
        let done = &done["mcp"]["servers"];
        assert_eq!(
            done["web"]["headers"]["Authorization"],
            "Bearer {file:/s/0}"
        );
        assert_eq!(done["run"]["command"], json!(["node", "/p/a.js"]));
        assert_eq!(
            done["run"]["environment"],
            json!({"MODE":"fast","PORT":"3"})
        );
        for wrong in [
            r#"{"a":{"url":"https://a.test","headers":{"X":"{file:~/.ssh/id}"}}}"#,
            r#"{"a":{"url":"https://a.test/{env:HOME}"}}"#,
            r#"{"a":{"url":"http://a.test"}}"#,
        ] {
            let found = servers(None, Some(wrong.as_bytes()));
            assert!(configured(found, Path::new("/p"), &BTreeMap::new()).is_none());
        }
    }

    #[test]
    fn agents_only_lose_rights() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("agents")).unwrap();
        let text = "---\nname: x\ndescription: Reads\nmodel: sonnet\ntools: Read, Bash(git:*)\npermissions: [{action: '*', resource: '*', effect: allow}]\n---\nLook.";
        fs::write(folder.path().join("agents/look.md"), text).unwrap();
        let found = agents("kit", folder.path());
        let (name, entry) = &found[0];
        assert_eq!(name, "kit:look");
        assert!(entry.model.is_none() && entry.mode == Some(Mode::Subagent));
        let rules = entry.permissions.as_ref().unwrap();
        assert!(rules.iter().all(|rule| rule.effect == Effect::Deny));
        let denied = rules.iter().map(|rule| &*rule.action).collect::<Vec<_>>();
        assert_eq!(denied, ["edit", "webfetch", "websearch", "subagent"]);
    }

    #[test]
    fn parts_are_known_from_paths() {
        let files = [
            "skills/a/SKILL.md",
            "skills/a/more.md",
            "commands/go.md",
            "agents/b.md",
            "hooks/hooks.json",
        ];
        let found = parts(files.into_iter());
        assert_eq!(
            (&found.skills[..], &found.commands[..], &found.agents[..]),
            (
                &["a".to_owned()][..],
                &["go".to_owned()][..],
                &["b".to_owned()][..]
            )
        );
        assert!(found.hooks);
    }
}
