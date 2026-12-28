//! Shared authorization decisions for both the service and the local preview.
#![forbid(unsafe_code)]
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Component, Path};
use std::sync::LazyLock;

#[cfg(unix)]
pub mod store;

#[derive(Serialize, Deserialize)]
pub struct Rule {
    pub action: String,
    pub effect: String,
    #[serde(rename = "match")]
    pub pattern: String,
}

static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[/\\])(?:\.env(?:\.[^/\\]+)?|\.npmrc|\.netrc|id_(?:rsa|ed25519|ecdsa)|credentials(?:\.json)?|[^/\\]+\.(?:p12|pfx|key|pem))$").expect("protected filename pattern")
});
static SENSITIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[;&|\s])(?:sudo|rm|rmdir|mkfs|diskutil|git\s+(?:push|clean|reset)|curl|wget)(?:\s|$)").expect("sensitive command pattern")
});
/// What ordinary work rarely needs, so that approving for the user stops there.
static UNUSUAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?:^|[;&|\s(`"'/\\])(?:sudo|doas|su|rm|rmdir|unlink|shred|dd|mkfs\S*|diskutil|truncate|curl|wget|nc|ncat|ssh|scp|sftp|rsync|ftp|gh|glab|eval|osascript|launchctl|crontab|defaults|security|kill|killall|pkill|shutdown|reboot|chown|git\b[^;&|]*\s(?:push|clean|reset|restore|checkout|rebase|filter-branch|config|remote|branch\s+-\S*d\S*|stash\s+(?:drop|clear))|\S+\s+(?:publish|deploy))(?:[\s;&|)`"']|$)|\s-(?:delete|exec(?:dir)?)\b"#).expect("unusual command pattern")
});
/// Files that make Git run commands.
static GIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[/\\])\.git(?:[/\\]|$)").expect("git folder pattern"));
const DEFAULTS: [(&str, &str); 7] = [
    ("read", "allow"),
    ("edit", "ask"),
    ("shell", "ask"),
    ("external_directory", "ask"),
    ("mcp", "ask"),
    ("mcp.memorypilot.search_memory", "allow"),
    ("mcp.memorypilot.add_memory", "ask"),
];

pub fn standard() -> Vec<Value> {
    DEFAULTS
        .iter()
        .map(|(action, effect)| json!({"action":action,"effect":effect}))
        .collect()
}

pub struct Layer<'a> {
    pub rules: &'a [Rule],
    pub memory: bool,
}

pub struct DecisionInput<'a> {
    pub root: &'a Path,
    pub global: Layer<'a>,
    pub local: Layer<'a>,
    pub action: &'a str,
    pub resources: &'a [String],
    pub internal: bool,
}

fn protected(root: &Path, resource: &str) -> bool {
    if SECRET.is_match(resource) {
        return true;
    }
    let Ok(path) = std::path::absolute(resource) else {
        return false;
    };
    let mut resolved = std::path::PathBuf::new();
    for component in path.components() {
        if component == Component::ParentDir {
            resolved.pop();
        } else {
            resolved.push(component)
        }
    }
    resolved != root && resolved.starts_with(root)
}

pub fn decide(input: DecisionInput<'_>) -> Value {
    let key = input.action.to_lowercase();
    let layers = [("global", input.global), ("project", input.local)];
    let opaque = key == "mcp.opaque";
    if (!input.internal && (opaque || key.starts_with("mcp.mcphub.")))
        || (opaque
            && layers.iter().any(|(_, s)| {
                s.rules
                    .iter()
                    .any(|r| r.action.starts_with("mcp") && r.effect != "allow")
            }))
        || (key.starts_with("mcp.memorypilot.") && layers.iter().any(|(_, s)| !s.memory))
        || (matches!(key.as_str(), "read" | "edit")
            && input.resources.iter().any(|s| protected(input.root, s)))
    {
        return json!({"effect":"deny","origin":"protected"});
    }
    for effect in ["deny", "ask", "allow"] {
        if effect == "ask"
            && key == "shell"
            && input.resources.iter().any(|s| SENSITIVE.is_match(s))
        {
            return json!({"effect":"ask","origin":"sensitive"});
        }
        for (origin, layer) in &layers {
            if layer.rules.iter().any(|r| {
                r.effect == effect
                    && (r.action == key || (r.action == "mcp" && key.starts_with("mcp.")))
                    && (r.pattern.is_empty()
                        || input
                            .resources
                            .iter()
                            .any(|s| s.to_lowercase().contains(&r.pattern.to_lowercase())))
            }) {
                return json!({"effect":effect,"origin":origin});
            }
        }
    }
    if key == "mcp.discovery" {
        return json!({"effect":"allow","origin":"builtin"});
    }
    if input.internal && key.starts_with("mcp.") {
        return json!({"origin":"engine"});
    }
    match DEFAULTS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, e)| *e)
        .or_else(|| key.starts_with("mcp.").then_some("ask"))
    {
        Some(effect) => json!({"effect":effect,"origin":"builtin"}),
        None => json!({"origin":"builtin"}),
    }
}

#[derive(Deserialize)]
pub struct Review {
    pub mode: Option<String>,
    pub rules: Option<[String; 4]>,
    pub action: String,
    pub resources: Vec<String>,
    pub effect: Option<String>,
    pub origin: String,
    pub base: String,
    pub mandatory: bool,
}

pub fn review(input: Review) -> &'static str {
    let action = input.action.as_str();
    let category = if action.starts_with("mcp.") {
        "mcp"
    } else {
        action
    };
    let mode = input.mode.as_deref();
    let custom = input
        .rules
        .as_ref()
        .filter(|_| mode == Some("custom"))
        .and_then(|rules| {
            ["edit", "shell", "external_directory", "mcp"]
                .iter()
                .position(|k| *k == category)
                .map(|i| rules[i].as_str())
        });
    let effect = input.effect.as_deref();
    if input.base == "deny" || effect == Some("deny") {
        return "deny";
    }
    if custom == Some("deny") {
        return "reject";
    }
    if custom == Some("ask") {
        return "confirm";
    }
    if input.base != "ask" && effect != Some("ask") {
        return "allow";
    }
    // Full access answers every request. Only the denials above still block.
    if mode == Some("full") {
        return "delegate";
    }
    if input.mandatory || (effect == Some("ask") && input.origin != "builtin") {
        return "ask";
    }
    // Protected commands can change the files of the project, so its edits need no more.
    if custom == Some("allow") || (mode == Some("protected") && action == "edit") {
        return "delegate";
    }
    // What a rule of the user asks about stays with them.
    if mode == Some("review") && input.base == "allow" && !input.resources.is_empty() {
        let held = match action {
            "edit" => Some(&*GIT),
            "shell" => Some(&*UNUSUAL),
            _ => None,
        };
        if held.is_some_and(|held| !input.resources.iter().any(|s| held.is_match(s))) {
            return "delegate";
        }
    }
    static DOC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(README|LICENSE|CHANGELOG)(\.md|\.txt)?$").expect("document name")
    });
    if mode == Some("review")
        && (action == "mcp.discovery"
            || (action == "read"
                && !input.resources.is_empty()
                && input.resources.iter().all(|s| DOC.is_match(s))))
    {
        return "delegate";
    }
    "ask"
}

#[cfg(test)]
mod tests {
    use super::{DecisionInput, Layer, Review, Rule, decide, review};
    use std::path::Path;

    #[test]
    fn a_protected_resource_denies_the_whole_batch() {
        let allow = Rule {
            action: "edit".into(),
            pattern: String::new(),
            effect: "allow".into(),
        };
        let value = decide(DecisionInput {
            action: "edit",
            resources: &[
                "README.md".into(),
                "/project/../settings/settings.json".into(),
            ],
            global: Layer {
                rules: &[],
                memory: true,
            },
            local: Layer {
                rules: &[allow],
                memory: true,
            },
            root: Path::new("/settings"),
            internal: true,
        });
        assert_eq!(value["effect"], "deny");
        assert_eq!(value["origin"], "protected");
    }

    #[test]
    fn approving_for_the_user_covers_ordinary_work_only() {
        let choose = |action: &str, resource: &str, base: &str| {
            review(Review {
                action: action.into(),
                resources: vec![resource.into()],
                mode: Some("review".into()),
                rules: None,
                effect: Some("ask".into()),
                origin: "builtin".into(),
                base: base.into(),
                mandatory: false,
            })
        };
        for (action, resource) in [
            ("edit", "src/main.rs"),
            ("edit", ".gitignore"),
            ("shell", "cargo test --workspace"),
            ("shell", "git status"),
            ("shell", "git commit -m 'form'"),
            ("shell", "ls src/rm-old"),
        ] {
            assert_eq!(choose(action, resource, "allow"), "delegate", "{resource}");
            assert_eq!(choose(action, resource, "ask"), "ask", "{resource}");
        }
        for (action, resource) in [
            ("edit", ".git/hooks/pre-commit"),
            ("external_directory", "/tmp/*"),
            ("mcp.github.push", "*"),
            ("shell", "/bin/rm -r src"),
            ("shell", "echo $(rm a)"),
            ("shell", "sh -c 'rm a'"),
            ("shell", "find . -name a -delete"),
            ("shell", "git -C sub push origin"),
            ("shell", "git branch -D main"),
            ("shell", "npm publish"),
            ("shell", "ssh host ls"),
        ] {
            assert_eq!(choose(action, resource, "allow"), "ask", "{resource}");
        }
    }

    #[test]
    fn full_access_answers_every_request_but_never_a_denial() {
        let choose = |mode: &str, effect: &str, base: &str| {
            review(Review {
                action: "shell".into(),
                resources: vec!["git reset --hard".into()],
                mode: Some(mode.into()),
                rules: None,
                effect: Some(effect.into()),
                origin: "sensitive".into(),
                base: base.into(),
                mandatory: true,
            })
        };
        assert_eq!(choose("full", "ask", "ask"), "delegate");
        assert_eq!(choose("full", "deny", "ask"), "deny");
        assert_eq!(choose("full", "ask", "deny"), "deny");
        assert_eq!(choose("review", "ask", "ask"), "ask");
        assert_eq!(choose("protected", "ask", "ask"), "ask");
    }
}
