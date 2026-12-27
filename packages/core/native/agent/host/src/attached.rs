//! What clients attach to the instructions of a session: entries under a name of their own, and the
//! skills the user pinned. The model has both from its next step on, whatever is summarized.
use super::{
    Failure, Reply, Shared, failure, guidance::Listing, invalid, plans, read, skills, unavailable,
};
use arccode_server::instructions::Seen;
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::borrow::Cow;

pub const ENTRIES: &str = "api/";
pub const SKILLS: &str = "arccode/skills";
/// The entry that names the pinned skills. Clients cannot give a name like it.
const PINS: &str = "arccode/skills";
/// What the thinking that goes on between the answers asks of the model.
const PERSISTENT: &str = "api/openai.persistent-mode";
const MAX_PINS: usize = 10;
const MAX_BYTES: usize = 256 * 1024;

pub const PINNED: Listing = Listing {
    key: "id",
    whole,
    entries,
    gone: "The user unpinned every skill. The pinned skills no longer apply.",
    replaced: "The pinned skills have changed. These replace the previous ones.",
    added: "The user pinned more skills. Follow them too for the rest of the conversation:",
    changed: "These pinned skills have changed. Each replaces the one with the same name:",
    removed: |ids| format!("The user unpinned these skills, which no longer apply: {ids}."),
};

fn entries(skills: &[&Value]) -> String {
    let texts = skills.iter().filter_map(|skill| skill["text"].as_str());
    texts.collect::<Vec<_>>().join("\n\n")
}

fn whole(skills: &[&Value]) -> String {
    format!(
        "The user pinned these skills to the conversation. Follow them in every reply, without loading them again:\n{}",
        entries(skills)
    )
}

pub fn render(name: &str, known: bool, after: Option<&Value>) -> String {
    let Some(value) = after else {
        return format!("The context under \"{name}\" no longer applies. Disregard it.");
    };
    let text = value.as_str().map_or_else(
        || serde_json::to_string_pretty(value).unwrap_or_default(),
        str::to_owned,
    );
    let block = format!("<context key=\"{name}\">\n{text}\n</context>");
    if known {
        return format!(
            "The context under \"{name}\" changed and supersedes the previous value:\n{block}"
        );
    }
    block
}

fn named(value: Option<&Value>) -> Vec<String> {
    let ids = value.and_then(Value::as_array).into_iter().flatten();
    ids.filter_map(|id| id.as_str().map(str::to_owned))
        .collect()
}

/// What the model is told of them now.
pub async fn told(host: &Shared, sid: &str) -> Result<Vec<(Cow<'static, str>, Seen)>, Failure> {
    let owner = sid.to_owned();
    let found = host.read(move |db| {
        let session = db.session(&owner).map_err(|_| unavailable())?;
        let entries = db.instruction_entries(&owner).map_err(|_| unavailable())?;
        let plan = db.plan(&owner).map_err(|_| unavailable())?;
        Ok((session, entries, plan))
    });
    let (session, entries, plan) = found.await?;
    let session = session.unwrap_or_default();
    let plan = plans::seen(session["agent"].as_str(), plan);
    // A session without its own model runs the one of its agent.
    let variant = if session["model"].is_null() {
        let agent = host
            .setup
            .agents
            .find(session["agent"].as_str().unwrap_or(super::agents::BUILD));
        agent.and_then(|agent| agent.model.as_ref()?.variant.clone())
    } else {
        session["model"]["variant"].as_str().map(str::to_owned)
    };
    let persistent = match variant.as_deref() {
        Some("persistent") => Seen::Value(
            include_str!("../../texts/prompts/persistent.txt")
                .trim_end()
                .into(),
        ),
        _ => Seen::Nothing,
    };
    let mut told = vec![
        (PERSISTENT.into(), persistent),
        (format!("{ENTRIES}{}", plans::CHANGED).into(), plan),
    ];
    for entry in entries {
        if entry.key != PINS {
            // Followed above, whatever another version left.
            if PERSISTENT.strip_prefix(ENTRIES) == Some(&*entry.key) || entry.key == plans::CHANGED
            {
                continue;
            }
            let seen = entry.value.map_or(Seen::Nothing, Seen::Value);
            told.push((format!("{ENTRIES}{}", entry.key).into(), seen));
            continue;
        }
        let mut texts = Vec::new();
        for id in named(entry.value.as_ref()) {
            // One that was deleted since no longer applies.
            if let Some(skill) = skills::find(host, &id).await? {
                texts.push(json!({"id":id,"text":skills::text(host, skill).await?}));
            }
        }
        let seen = if texts.is_empty() {
            Seen::Nothing
        } else {
            Seen::Value(texts.into())
        };
        told.push((SKILLS.into(), seen));
    }
    Ok(told)
}

async fn set(
    host: &Shared,
    sid: String,
    key: String,
    value: Option<Value>,
) -> Result<StatusCode, Failure> {
    host.live()?;
    let host = host.owner(&sid).await?;
    host.persist(move |db| {
        read::require_session(db, &sid)?;
        db.set_instruction_entry(&sid, &key, value.as_ref())
            .map_err(|_| unavailable())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn allowed(key: &str) -> Result<(), Failure> {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let valid = key.starts_with(plain) && key.chars().all(|c| plain(c) || "._-".contains(c));
    if valid { Ok(()) } else { Err(invalid()) }
}

pub async fn list(State(host): State<Shared>, Path(sid): Path<String>) -> Reply {
    let found = host.read(move |db| {
        read::require_session(db, &sid)?;
        db.instruction_entries(&sid).map_err(|_| unavailable())
    });
    let found = found.await?;
    let shown = found.iter().filter(|entry| entry.key != PINS);
    let shown =
        shown.filter_map(|entry| Some(json!({"key":entry.key,"value":entry.value.as_ref()?})));
    Ok(Json(json!({"data":shown.collect::<Vec<_>>()})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Given {
    value: Value,
}

pub async fn put(
    State(host): State<Shared>,
    Path((sid, key)): Path<(String, String)>,
    Json(given): Json<Given>,
) -> Result<StatusCode, Failure> {
    allowed(&key)?;
    let size = given.value.to_string().len();
    if size > MAX_BYTES {
        let message =
            format!("Instruction entry value is {size} bytes; the limit is {MAX_BYTES} bytes");
        return Err(Failure(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"_tag":"InstructionEntryValueTooLargeError","actualBytes":size,"maxBytes":MAX_BYTES,"message":message}),
        ));
    }
    set(&host, sid, key, Some(given.value)).await
}

pub async fn remove(
    State(host): State<Shared>,
    Path((sid, key)): Path<(String, String)>,
) -> Result<StatusCode, Failure> {
    allowed(&key)?;
    set(&host, sid, key, None).await
}

pub async fn pinned(State(host): State<Shared>, Path(sid): Path<String>) -> Reply {
    let host = host.owner(&sid).await?;
    let found = host.read(move |db| {
        read::require_session(db, &sid)?;
        db.instruction_entries(&sid).map_err(|_| unavailable())
    });
    let found = found.await?;
    let pins = found.iter().find(|entry| entry.key == PINS);
    let mut shown = Vec::new();
    for id in named(pins.and_then(|entry| entry.value.as_ref())) {
        let skill = skills::find(&host, &id).await?;
        let name = skill.as_ref().map_or(&id, |skill| &skill.name);
        shown.push(json!({"id":id,"name":name,"missing":skill.is_none()}));
    }
    Ok(Json(json!({"data":shown})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pins {
    skills: Vec<String>,
}

pub async fn pin(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(mut pins): Json<Pins>,
) -> Result<StatusCode, Failure> {
    let mut seen = std::collections::BTreeSet::new();
    pins.skills.retain(|id| seen.insert(id.clone()));
    if pins.skills.len() > MAX_PINS {
        return Err(failure(
            StatusCode::BAD_REQUEST,
            "InvalidRequestError",
            "A conversation can have 10 pinned skills at most",
        ));
    }
    let owner = host.owner(&sid).await?;
    let own = sid.clone();
    let before = owner.read(move |db| {
        read::require_session(db, &own)?;
        db.instruction_entries(&own).map_err(|_| unavailable())
    });
    let before = before.await?;
    let before = before.iter().find(|entry| entry.key == PINS);
    let before = named(before.and_then(|entry| entry.value.as_ref()));
    // One that was deleted since can stay until the user unpins it.
    for id in pins.skills.iter().filter(|id| !before.contains(id)) {
        if skills::find(&owner, id).await?.is_none() {
            return Err(skills::missing(id));
        }
    }
    let value = (!pins.skills.is_empty()).then(|| json!(pins.skills));
    let done = set(&host, sid.clone(), PINS.into(), value).await?;
    owner.feed.send("skills.pinned", &json!({"sessionID":sid}));
    Ok(done)
}
