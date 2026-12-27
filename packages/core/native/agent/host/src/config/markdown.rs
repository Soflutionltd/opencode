//! Agents described by a Markdown file: settings between two `---` lines, then the prompt.
use super::{
    document::{Document, Entry, Mode, joined, legacy_agent},
    scan,
};
use std::{
    fs,
    path::{Path, PathBuf},
};
use yaml_serde::{Mapping, Value};

/// What an agent can say today. A file with other fields, and none of `NATIVE`, is an older one.
const KNOWN: [&str; 12] = [
    "name",
    "variant",
    "model",
    "request",
    "system",
    "description",
    "mode",
    "hidden",
    "color",
    "steps",
    "disabled",
    "permissions",
];
const NATIVE: [&str; 4] = ["permissions", "request", "system", "disabled"];

pub fn agents(folder: &Path) -> Vec<Document> {
    let mut found = Vec::new();
    for (base, path, primary) in files(folder) {
        match describe(&base, &path, primary) {
            Some(agent) => found.push(Document {
                agents: vec![agent],
                ..Document::default()
            }),
            None => eprintln!("ArcCode configuration: ignored {}", path.display()),
        }
    }
    found
}

/// The files that describe agents, with the folder they are named from and whether they are modes.
pub fn files(folder: &Path) -> impl Iterator<Item = (PathBuf, PathBuf, bool)> {
    let places = [
        ("agent", "**/*.md", false),
        ("agents", "**/*.md", false),
        ("mode", "*.md", true),
        ("modes", "*.md", true),
    ];
    places
        .into_iter()
        .flat_map(move |(name, pattern, primary)| {
            let base = folder.join(name);
            let found = scan::files(&base, pattern).into_iter();
            found.map(move |path| (base.clone(), path, primary))
        })
}

fn describe(base: &Path, path: &PathBuf, primary: bool) -> Option<(String, Entry)> {
    let text = fs::read_to_string(path).ok()?;
    let (mut fields, prompt) = parse(&text)?;
    let own = fields.get("name").and_then(Value::as_str);
    let name = match own {
        Some(name) => name.to_owned(),
        None => {
            let inner = path.strip_prefix(base).ok()?.with_extension("");
            inner.to_string_lossy().into_owned()
        }
    };
    let has = |names: &[&str]| {
        let mut keys = fields.keys().filter_map(Value::as_str);
        keys.any(|key| names.contains(&key))
    };
    let older = !has(&NATIVE)
        && fields
            .keys()
            .any(|key| key.as_str().is_none_or(|key| !KNOWN.contains(&key)));
    let place = if older { "prompt" } else { "system" };
    fields.insert(place.into(), prompt.trim().into());
    // Through text, which keeps the order rules are written in.
    let mut entry = if older {
        legacy_agent(&serde_json::to_string(&fields).ok()?)?
    } else {
        let model = fields.get("model").and_then(Value::as_str);
        let variant = fields.get("variant").and_then(Value::as_str);
        if let Some(model) = joined(model, variant) {
            fields.insert("model".into(), model.into());
        }
        serde_json::from_str(&serde_json::to_string(&fields).ok()?).ok()?
    };
    if primary {
        entry.mode = Some(Mode::Primary);
    }
    Some((name, entry))
}

pub fn parse(text: &str) -> Option<(Mapping, &str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text
        .strip_prefix("---")
        .filter(|rest| rest.starts_with(['\n', '\r']))
    else {
        return Some((Mapping::new(), text));
    };
    let (head, body) = match rest.split_once("\n---") {
        Some((head, body)) => (head, body.split_once('\n').map_or("", |(_, body)| body)),
        None => (rest, ""),
    };
    let fields = |text: &str| match yaml_serde::from_str(text).ok()? {
        Value::Null => Some(Mapping::new()),
        Value::Mapping(fields) => Some(fields),
        _ => None,
    };
    let fields = fields(head).or_else(|| fields(&quoted(head)))?;
    Some((fields, body))
}

/// Other agents accept `description: Use when: always` or `[Tag] text`. Such values become text.
fn quoted(head: &str) -> String {
    let lines = head.lines().map(|line| {
        let Some((name, value)) = line.split_once(':') else {
            return line.to_owned();
        };
        let value = value.trim();
        let plain = !name.is_empty()
            && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            && !value.is_empty()
            && !value.starts_with(['"', '\'']);
        // A list can go on below.
        let open = (value.starts_with('[') && !value.contains(']'))
            || (value.starts_with('{') && !value.contains('}'));
        if !plain || open || yaml_serde::from_str::<Mapping>(line).is_ok() {
            return line.to_owned();
        }
        format!("{name}: |-\n  {value}")
    });
    lines.collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_other_agents_accept_become_text() {
        let text = "---\ndescription: Use when: always\ntag: [One] two\nlist: [a, b]\n---\n\nBody\n---\nmore";
        let (fields, body) = parse(text).unwrap();
        assert_eq!(fields["description"], Value::from("Use when: always"));
        assert_eq!(fields["tag"], Value::from("[One] two"));
        assert!(fields["list"].is_sequence());
        assert_eq!(body.trim(), "Body\n---\nmore");
        assert_eq!(parse("Only a prompt").unwrap().1, "Only a prompt");
    }

    #[test]
    fn older_files_are_translated_and_nested_names_kept() {
        let root = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = root.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write(
            "agents/team/review.md",
            "---\nmode: subagent\ntools:\n  write: false\n  bash: true\npermission:\n  bash:\n    '*': ask\n    git status: allow\ntemperature: 0.2\n---\nReview.",
        );
        write(
            "modes/plan.md",
            "---\nmodel: a/b\nvariant: high\n---\nPlan.",
        );
        write("agent/bad.md", "---\nsteps: none\n---\nBad.");
        let found = agents(root.path());
        assert_eq!(found.len(), 2);
        let (name, review) = &found[0].agents[0];
        assert_eq!(name, "team/review");
        assert_eq!(review.system.as_deref(), Some("Review."));
        let rules = review.permissions.as_ref().unwrap().iter();
        let rules = rules
            .map(|rule| format!("{} {} {}", rule.action, rule.resource, rule.effect.name()))
            .collect::<Vec<_>>();
        assert_eq!(
            rules,
            ["edit * deny", "shell * ask", "shell git status allow"]
        );
        let request = review.request.as_ref().unwrap();
        assert_eq!(request.body["temperature"], 0.2);
        let (name, plan) = &found[1].agents[0];
        assert_eq!((name.as_str(), plan.mode), ("plan", Some(Mode::Primary)));
        assert_eq!(plan.model.as_ref().unwrap().model, "b");
    }
}
