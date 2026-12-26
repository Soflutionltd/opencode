//! Desktop edits and view watermarks share the durable session writer.
use super::{Failure, Shared, invalid, read::require_session, unavailable};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    action: String,
    resource: String,
    effect: Effect,
}
#[derive(Clone, Copy, PartialEq, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    Ask,
    Deny,
    Allow,
}

fn ignores_case(action: &str, path: &str) -> bool {
    if !matches!(action, "read" | "edit" | "external_directory") {
        return cfg!(windows);
    }
    let windows = |value: &str| {
        value.starts_with("//")
            || matches!(value.as_bytes(), [drive, b':', b'/', ..] if drive.is_ascii_alphabetic())
    };
    if windows(path) {
        return true;
    }
    if let Some((prefix, rest)) = path.split_once(':') {
        let workspace = prefix.strip_prefix("wrk_").is_some_and(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        });
        let machine = (2..=63).contains(&prefix.len())
            && prefix.as_bytes()[0].is_ascii_lowercase()
            && prefix
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
        if (machine || workspace) && windows(rest) {
            return true;
        }
        if workspace {
            return false;
        }
    }
    cfg!(any(target_os = "macos", windows))
}

fn glob(pattern: &str, insensitive: bool) -> Result<regex::Regex, Failure> {
    if pattern.len() > 512 {
        return Err(invalid());
    }
    let normalized = pattern.replace('\\', "/");
    let (main, suffix) = match normalized.strip_suffix(" *") {
        Some(prefix) => (prefix, "( .*)?"),
        None => (normalized.as_str(), ""),
    };
    let escaped = regex::escape(main).replace(r"\*", ".*").replace(r"\?", ".");
    regex::RegexBuilder::new(&format!(r"(?s)\A{escaped}{suffix}\z"))
        .case_insensitive(insensitive)
        .build()
        .map_err(|_| invalid())
}

fn rules(value: &Value) -> Result<Vec<Rule>, Failure> {
    if value.as_array().is_none_or(|entries| entries.len() > 64) {
        return Err(invalid());
    }
    serde_json::from_value(value.clone()).map_err(|_| invalid())
}
pub fn attributes(metadata: Option<Value>, permissions: Option<Value>) -> Result<Value, Failure> {
    let mut fields = json!({});
    if let Some(value) = metadata {
        if !value.is_object()
            || value.get("$opencode_experimental_cwd").is_some()
            || value.to_string().len() > 65536
        {
            return Err(invalid());
        }
        fields["metadata"] = value;
    }
    if let Some(value) = permissions {
        for rule in rules(&value)? {
            glob(&rule.action, cfg!(windows))?;
            glob(&rule.resource, false)?;
        }
        fields["permissions"] = value;
    }
    Ok(fields)
}

/// A session's rules, read once for a call that checks several resources.
pub struct Policy(Vec<Rule>);

pub async fn policy(host: &Shared, sid: &str) -> Result<Policy, Failure> {
    let owner = sid.to_owned();
    let policy = host
        .read(move |db| {
            db.session_permissions(&owner)
                .map_err(|_| unavailable())?
                .ok_or_else(|| super::read::missing(&owner))
        })
        .await?;
    Ok(Policy(if policy.is_null() {
        vec![]
    } else {
        rules(&policy)?
    }))
}

pub async fn effect(
    host: &Shared,
    sid: &str,
    action: &str,
    resources: &[String],
) -> Result<&'static str, Failure> {
    let effect = policy(host, sid)
        .await?
        .effect(action, resources, |_| Effect::Ask)?;
    Ok(match effect {
        Effect::Deny => "deny",
        Effect::Ask => "ask",
        Effect::Allow => "allow",
    })
}

impl Policy {
    /// Whether a rule may still deny this action for some resource.
    pub fn denies(&self, action: &str) -> Result<bool, Failure> {
        let mut denies = false;
        for rule in &self.0 {
            if glob(&rule.action, cfg!(windows))?.is_match(action) {
                denies = rule.effect == Effect::Deny || (denies && rule.resource != "*");
            }
        }
        Ok(denies)
    }

    // Last matching rule per resource. Deny wins across resources. No extension
    // rule can remove the mandatory one-shot confirmation for executing a tool.
    pub fn effect(
        &self,
        action: &str,
        resources: &[String],
        fallback: impl Fn(&str) -> Effect,
    ) -> Result<Effect, Failure> {
        let action = action.replace('\\', "/");
        let normalized = resources
            .iter()
            .map(|value| value.replace('\\', "/"))
            .collect::<Vec<_>>();
        let mut effects = normalized
            .iter()
            .map(|resource| fallback(resource))
            .collect::<Vec<_>>();
        for rule in &self.0 {
            if rule.effect == Effect::Allow && action == "artifact_publish" && rule.action != action
            {
                continue;
            }
            if !glob(&rule.action, cfg!(windows))?.is_match(&action) {
                continue;
            }
            let mut matchers = [None, None];
            for (resource, effect) in normalized.iter().zip(&mut effects) {
                let insensitive = ignores_case(&action, resource);
                let slot = &mut matchers[usize::from(insensitive)];
                let matcher = match slot {
                    Some(matcher) => matcher,
                    None => slot.insert(glob(&rule.resource, insensitive)?),
                };
                if matcher.is_match(resource) {
                    *effect = rule.effect
                }
            }
        }
        Ok(if effects.contains(&Effect::Deny) {
            Effect::Deny
        } else if action.starts_with("extension.") || effects.contains(&Effect::Ask) {
            Effect::Ask
        } else {
            Effect::Allow
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    title: Option<String>,
    metadata: Option<Value>,
    permissions: Option<Value>,
    archived: Option<bool>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct View {
    idle: i64,
}

pub async fn update(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Patch>,
) -> Result<StatusCode, Failure> {
    let mut patch = attributes(input.metadata, input.permissions)?;
    if let Some(title) = input.title {
        if title.is_empty() || title.len() > 8192 {
            return Err(invalid());
        }
        patch["title"] = json!(title);
    }
    if let Some(archived) = input.archived {
        patch["archived"] = json!(archived)
    }
    write(host, sid, patch).await
}
pub async fn view(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<View>,
) -> Result<StatusCode, Failure> {
    if input.idle < 0 {
        return Err(invalid());
    }
    write(host, sid, json!({"idle":input.idle})).await
}

async fn write(host: Shared, sid: String, patch: Value) -> Result<StatusCode, Failure> {
    let owner = host.owner(&sid).await?;
    let feed = owner.feed.clone();
    let _guard = if patch.get("permissions").is_some() {
        let state = host.live()?.lock().await;
        if state.permissions.pending(&sid) {
            return Err(super::failure(
                StatusCode::CONFLICT,
                "ConflictError",
                "Resolve pending permissions first",
            ));
        }
        Some(state)
    } else {
        None
    };
    owner
        .persist(move |db| {
            require_session(db, &sid)?;
            for (record, mut body) in db.edit_native(&sid, &patch).map_err(|_| unavailable())? {
                body["sessionID"] = json!(sid);
                feed.committed(&sid, record, body);
            }
            Ok(StatusCode::NO_CONTENT)
        })
        .await
}
