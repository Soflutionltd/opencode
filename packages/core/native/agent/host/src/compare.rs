//! One question for several models at once. Each answers in a session of its own, which knows the
//! conversation and only reads. The answer the user keeps goes on in the conversation.
use super::{
    Failure, Reply, Shared,
    agents::{self, Agent},
    failure, interactive, invalid, live, message,
    read::require_session,
    unavailable,
};
use arccode_server::{
    compare::{Comparison, Rival},
    conversation::id,
    messages::Selection,
    operations::{Branch, Fork},
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub const AGENT: &str = "arccode-compare";
pub const PROMPT: &str = include_str!("../../texts/prompts/compare.txt");
/// How the sessions that answer are named. They report to nobody.
pub const CHILD: &str = "ses_cmp_";
const MODELS: std::ops::RangeInclusive<usize> = 2..=4;

fn conflict(text: &str) -> Failure {
    failure(StatusCode::CONFLICT, "ConflictError", text)
}

fn told(host: &Shared, sid: &str) {
    host.feed.send("compare.changed", &json!({"sessionID":sid}));
}

async fn known(host: &Shared, sid: &str) -> Result<Option<Comparison>, Failure> {
    let owner = sid.to_owned();
    host.read(move |db| {
        require_session(db, &owner)?;
        db.comparison(&owner).map_err(|_| unavailable())
    })
    .await
}

async fn keep(host: &Shared, sid: &str, found: Option<Comparison>) -> Result<(), Failure> {
    let owner = sid.to_owned();
    let kept = host.persist(move |db| {
        db.set_comparison(&owner, found.as_ref())
            .map_err(|_| unavailable())
    });
    kept.await?;
    told(host, sid);
    Ok(())
}

/// The last reply of a session to the question, as clients read messages.
async fn reply(host: &Shared, rival: &Rival) -> Result<Option<Value>, Failure> {
    let (sid, asked) = (rival.session.clone(), rival.asked.clone());
    host.persist(move |db| {
        let Some(id) = db.reply(&sid, &asked).map_err(|_| unavailable())? else {
            return Ok(None);
        };
        let row = message::rows(db, Selection::One { id })?.pop();
        row.map(|row| message::render(db, row)).transpose()
    })
    .await
}

/// The text of a reply, without its reasoning and tools.
pub fn words(reply: &Value) -> String {
    let parts = reply["content"].as_array().into_iter().flatten();
    let texts = parts.filter(|part| part["type"] == "text");
    let texts = texts.filter_map(|part| part["text"].as_str());
    texts.collect::<Vec<_>>().join("\n\n").trim().to_owned()
}

/// The tool a model uses right now.
fn doing(reply: &Value) -> Option<Value> {
    let last = reply["content"].as_array()?.last()?;
    (last["type"] == "tool").then(|| json!({"name":last["name"],"input":last["state"]["input"]}))
}

pub async fn state(State(host): State<Shared>, Path(sid): Path<String>) -> Reply {
    let host = host.owner(&sid).await?;
    let Some(found) = known(&host, &sid).await? else {
        return Ok(Json(json!({"data":null})));
    };
    let mut rivals = Vec::with_capacity(found.rivals.len());
    for rival in &found.rivals {
        let running = host.live()?.lock().await.runs(&rival.session);
        let child = rival.session.clone();
        let row = host.read(move |db| db.session(&child).map_err(|_| unavailable()));
        // The user can delete one alone.
        let Some(row) = row.await? else {
            continue;
        };
        // What it writes now is not stored yet.
        let live = running.then(|| live::message(&host.feed, &rival.session));
        let reply = match live.flatten() {
            Some(live) => live,
            None => reply(&host, rival).await?.unwrap_or_default(),
        };
        let mut shown = json!({"session":rival.session,"model":rival.model,"running":running,
            "text":words(&reply),"cost":row["cost"],"started":row["time_created"]});
        if running {
            shown["doing"] = doing(&reply).unwrap_or_default();
        } else {
            shown["outcome"] = row["idle_outcome"].clone();
            shown["ended"] = row["time_idle"].clone();
            // Stopping one is no error of the model.
            shown["stopped"] = json!(reply["error"]["type"] == "aborted");
            if shown["stopped"] == false {
                shown["error"] = reply["error"]["message"].clone();
            }
        }
        rivals.push(shown);
    }
    Ok(Json(
        json!({"data":{"text":found.text,"running":rivals.iter().any(|own| own["running"] == true),"rivals":rivals}}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wish {
    text: String,
    /// `provider/model`, with `#variant` when it has one.
    models: Vec<String>,
    #[serde(default)]
    files: Vec<super::attach::File>,
    #[serde(default)]
    skills: Vec<super::skills::Named>,
    /// What clients show in place of the text, as with any prompt.
    metadata: Option<serde_json::Map<String, Value>>,
}

/// Asks the models, in place of the comparison before.
pub async fn start(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Wish>,
) -> Reply {
    host.live()?;
    let host = host.owner(&sid).await?;
    let names = input.models;
    let given = names.len();
    let different = names.iter().collect::<std::collections::HashSet<_>>().len();
    if input.text.trim().is_empty() || input.text.len() > 128 * 1024 {
        return Err(invalid());
    }
    if different != given || !MODELS.contains(&given) {
        return Err(conflict("Choose two to four different models."));
    }
    if host.live()?.lock().await.runs(&sid) {
        return Err(interactive::busy(&sid));
    }
    if let Some(before) = known(&host, &sid).await? {
        silence(&host, &before).await?;
    }
    let agent = host.setup.agents.find(AGENT);
    let agent = agent.ok_or_else(|| conflict("The agent that compares is disabled."))?;
    let mut models = Vec::with_capacity(given);
    for name in names {
        let model = agents::choose(&host, Some(name), None).await;
        models.extend(model.map_err(|halt| conflict(&halt.reason()))?);
    }
    let shown = input
        .metadata
        .as_ref()
        .and_then(|own| own.get("displayText"));
    let shown = shown.and_then(Value::as_str).filter(|own| !own.is_empty());
    let text = shown.unwrap_or(&input.text).to_owned();
    let payload = interactive::compose(&host, input.text, input.files, vec![], input.skills);
    let mut payload = payload.await?;
    if let Some(mut metadata) = input.metadata {
        metadata
            .retain(|name, _| matches!(name.as_str(), "displayText" | "comments" | "attachments"));
        payload["metadata"] = metadata.into();
    }
    let mut rivals = Vec::with_capacity(given);
    for model in models {
        rivals.push(branch(&host, &sid, &agent, model).await?);
    }
    let found = Comparison {
        text,
        rivals: rivals.clone(),
    };
    keep(&host, &sid, Some(found)).await?;
    let mut state = host.live()?.lock().await;
    for rival in rivals {
        let (child, asked, payload) = (rival.session, rival.asked, payload.clone());
        interactive::admit(&mut state, &host, child, asked, payload, "steer".into()).await?;
    }
    drop(state);
    self::state(State(host), Path(sid)).await
}

/// A session with the history of this one, for one model.
async fn branch(host: &Shared, sid: &str, agent: &Agent, model: Value) -> Result<Rival, Failure> {
    let new = |prefix| id(prefix).map_err(|_| unavailable());
    let made = Branch {
        key: new("ses")?.replacen("ses_", CHILD, 1),
        title: "Comparison".into(),
        agent: agent.id.clone(),
        model: model.clone(),
    };
    let rival = Rival {
        session: made.key.clone(),
        model: model.clone(),
        asked: new("msg")?,
    };
    let (feed, owner) = (host.feed.clone(), sid.to_owned());
    let parent = host.persist(move |db| {
        let forked = db.fork_native(&owner, None, Some(&made));
        match forked.map_err(|_| unavailable())? {
            Fork::Made { recorded, body, .. } => {
                feed.committed(&made.key, recorded, body);
                Ok(None)
            }
            Fork::Unknown => Err(unavailable()),
            // Nothing was said yet.
            Fork::Empty => {
                let parent = db.session(&owner).map_err(|_| unavailable())?;
                parent.ok_or_else(unavailable).map(Some)
            }
        }
    });
    if let Some(parent) = parent.await? {
        let (key, title) = (rival.session.clone(), "Comparison".to_owned());
        agents::spawn(host, key, &parent, agent, title, Some(model)).await?;
    }
    Ok(rival)
}

async fn silence(host: &Shared, found: &Comparison) -> Result<(), Failure> {
    let mut state = host.live()?.lock().await;
    for rival in &found.rivals {
        state.cut(&rival.session, true);
    }
    Ok(())
}

/// Stops the models that still answer and forgets the comparison.
pub async fn clear(
    State(host): State<Shared>,
    Path(sid): Path<String>,
) -> Result<StatusCode, Failure> {
    host.live()?;
    let host = host.owner(&sid).await?;
    if let Some(found) = known(&host, &sid).await? {
        silence(&host, &found).await?;
        keep(&host, &sid, None).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    session: String,
}

/// Goes on with the model the user chose, as if it alone had been asked.
pub async fn choose(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Choice>,
) -> Reply {
    host.live()?;
    let host = host.owner(&sid).await?;
    let found = known(&host, &sid).await?;
    let found = found.ok_or_else(|| conflict("This conversation has no comparison."))?;
    let rival = found.rivals.iter().find(|own| own.session == input.session);
    let rival = rival.ok_or_else(|| conflict("This answer is no longer there."))?;
    let said = reply(&host, rival).await?.unwrap_or_default();
    let said = words(&said);
    if said.is_empty() || host.live()?.lock().await.runs(&rival.session) {
        return Err(conflict("This model has not answered."));
    }
    let asked = rival.asked.clone();
    let asked = host.persist(move |db| {
        let row = message::rows(db, Selection::One { id: asked })?.pop();
        message::render(db, row.ok_or_else(unavailable)?)
    });
    let asked = asked.await?;
    let fields = ["text", "files", "agents", "skills", "metadata"].into_iter();
    let fields = fields.filter(|name| !asked[name].is_null());
    let payload = fields
        .map(|name| (name.to_owned(), asked[name].clone()))
        .collect::<serde_json::Map<_, _>>();
    let model = rival.model.clone();
    let (place, owner) = (host.clone(), sid.clone());
    // Once it starts, losing the client must not leave half of it.
    let work = async move {
        let (host, sid) = (place, owner);
        let mut state = host.live()?.lock().await;
        if state.runs(&sid) {
            return Err(interactive::busy(&sid));
        }
        agents::switch(&host, &sid, None, Some(model)).await?;
        state.answer(&sid, Some(said));
        let mid = id("msg").map_err(|_| unavailable())?;
        let item = interactive::admit(
            &mut state,
            &host,
            sid.clone(),
            mid,
            payload.into(),
            "steer".into(),
        )
        .await;
        if item.is_err() {
            state.answer(&sid, None);
        }
        item
    };
    let item = tokio::spawn(work).await.map_err(|_| unavailable())??;
    silence(&host, &found).await?;
    keep(&host, &sid, None).await?;
    Ok(Json(json!({"data":item})))
}

/// Tells clients that a model is done.
pub async fn ended(host: &Shared, sid: &str) -> Result<(), Failure> {
    let owner = sid.to_owned();
    let row = host.persist(move |db| db.session(&owner).map_err(|_| unavailable()));
    let row = row.await?.unwrap_or_default();
    if let Some(parent) = row["parent_id"].as_str() {
        told(host, parent);
    }
    Ok(())
}
