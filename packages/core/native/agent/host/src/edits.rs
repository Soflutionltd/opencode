//! Desktop edits and view watermarks share the durable session writer.
use super::{Failure, Shared, interactive, invalid, read::require_session, unavailable};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub action: String,
    pub resource: String,
    pub effect: Effect,
}

impl Rule {
    /// Whether the rule is about this action. Publishing needs a rule that names it to be allowed.
    pub fn covers(&self, action: &str) -> Result<bool, Failure> {
        if self.effect == Effect::Allow && action == "artifact_publish" && self.action != action {
            return Ok(false);
        }
        Ok(self.action == action || glob(&self.action, cfg!(windows))?.is_match(action))
    }
}
#[derive(Clone, Copy, PartialEq, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    Ask,
    Deny,
    Allow,
}

impl Effect {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Deny => "deny",
            Self::Allow => "allow",
        }
    }
}

pub fn ignores_case(action: &str, path: &str) -> bool {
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

pub fn glob(pattern: &str, insensitive: bool) -> Result<regex::Regex, Failure> {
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

pub fn rules(value: &Value) -> Result<Vec<Rule>, Failure> {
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
    // Clearing the name asks for a new one.
    if input.title.as_deref() == Some("") {
        let host = host.owner(&sid).await?;
        interactive::rename(&host, &sid).await?;
    } else if let Some(title) = input.title {
        if title.len() > 8192 {
            return Err(invalid());
        }
        patch["title"] = json!(title);
    }
    if let Some(archived) = input.archived {
        patch["archived"] = json!(archived)
    }
    write(host, sid, patch).await
}
/// What a phone may change of a conversation. Its permissions are not among them.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tidy {
    title: Option<String>,
    archived: Option<bool>,
}

pub async fn tidy(
    host: State<Shared>,
    sid: Path<String>,
    Json(input): Json<Tidy>,
) -> Result<StatusCode, Failure> {
    let patch = Patch {
        title: input.title,
        archived: input.archived,
        metadata: None,
        permissions: None,
    };
    update(host, sid, Json(patch)).await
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

pub async fn write(host: Shared, sid: String, patch: Value) -> Result<StatusCode, Failure> {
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
