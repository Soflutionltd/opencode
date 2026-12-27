//! An agent that splits a large request between subagents, and the list of tasks it keeps, which
//! the user follows beside the conversation.
use super::{
    Failure, Reply, Shared,
    builtin::Halt,
    interactive::{Call, StateMap, skipped},
    read::require_session,
    unavailable,
};
use arccode_server::{subagents::Kin, tasks::Task};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub const AGENT: &str = "coordinator";
pub const NAME: &str = "tasks";
/// How many subagents it can have at work at once. Each one spends the quota of the user.
const MOST: usize = 3;
const TASKS: usize = 40;

/// What it is told of its work.
pub fn prompt() -> String {
    let text = include_str!("../../texts/prompts/coordinator.txt");
    text.trim_end().replace("{most}", &MOST.to_string())
}

pub fn definition() -> Value {
    let text = |about: &str| json!({"type":"string","description":about});
    let task = json!({"type":"object","required":["title","status"],"additionalProperties":false,"properties":{
        "title":text("What it gives, in a few words, in the language of the user"),
        "status":{"type":"string","enum":["todo","doing","checking","done","blocked"]},
        "sessionID":text("The subagent that does it, once it started"),
        "files":{"type":"array","items":{"type":"string"},"description":"The files or folders it may change"},
        "note":text("What came out of it, or what blocks it, in a sentence")}});
    json!({"type":"function","function":{"name":NAME,
        "description":"Keeps the list of tasks the user follows beside the conversation. Each call replaces the whole list. Without `tasks`, it gives the list as it is, with the subagents at work.",
        "parameters":{"type":"object","additionalProperties":false,"properties":{
            "tasks":{"type":"array","maxItems":TASKS,"items":task}}}}})
}

/// The subagents of a session that are at work.
async fn working(host: &Shared, sid: &str) -> Result<Vec<Kin>, Failure> {
    let owner = sid.to_owned();
    let kin = host.read(move |db| db.family(&owner).map_err(|_| unavailable()));
    let mut kin = kin.await?;
    kin.retain(|own| own.parent.as_deref() == Some(sid));
    let state = host.live()?.lock().await;
    kin.retain(|own| state.runs(&own.id));
    Ok(kin)
}

/// Why this session cannot have one more subagent at work, `known` being the one it writes to.
pub async fn full(
    host: &Shared,
    sid: &str,
    agent: Option<&str>,
    known: Option<&str>,
) -> Result<Option<String>, Failure> {
    if agent != Some(AGENT) {
        return Ok(None);
    }
    let mut now = working(host, sid).await?;
    now.retain(|own| known != Some(&own.id));
    Ok((now.len() >= MOST).then(|| {
        format!("{MOST} subagents are already at work, which is the most at once. You will be told when one stops: start this one then.")
    }))
}

async fn shown(host: &Shared, sid: &str) -> Result<Vec<Value>, Failure> {
    let owner = sid.to_owned();
    let tasks = host.read(move |db| {
        require_session(db, &owner)?;
        db.tasks(&owner).map_err(|_| unavailable())
    });
    let tasks = tasks.await?;
    let state = host.live()?.lock().await;
    Ok(tasks.iter().map(|task| described(task, &state)).collect())
}

fn described(task: &Task, state: &StateMap) -> Value {
    let mut shown = json!(task);
    let session = task.session.as_deref();
    shown["running"] = json!(session.is_some_and(|sid| state.runs(sid)));
    shown
}

pub async fn state(State(host): State<Shared>, Path(sid): Path<String>) -> Reply {
    let host = host.owner(&sid).await?;
    Ok(Json(json!({"data":shown(&host, &sid).await?})))
}

/// Takes the list away. The subagents go on.
pub async fn clear(
    State(host): State<Shared>,
    Path(sid): Path<String>,
) -> Result<StatusCode, Failure> {
    let host = host.owner(&sid).await?;
    keep(&host, &sid, vec![]).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn keep(host: &Shared, sid: &str, tasks: Vec<Task>) -> Result<(), Failure> {
    let owner = sid.to_owned();
    let kept = host.persist(move |db| {
        require_session(db, &owner)?;
        db.set_tasks(&owner, &tasks).map_err(|_| unavailable())
    });
    kept.await?;
    host.feed.send("tasks.changed", &json!({"sessionID":sid}));
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    tasks: Option<Vec<Task>>,
}

/// The recorded state of a call. An error ends the execution.
pub async fn execute(host: &Shared, sid: &str, call: &Call) -> Result<Value, Failure> {
    match run(host, sid, call).await {
        Ok(text) => Ok(
            json!({"status":"completed","input":call.input,"content":[{"type":"text","text":text}]}),
        ),
        Err(Halt::Refused(reason)) => Ok(skipped(&call.input, &reason)),
        Err(Halt::Ended(failure)) => Err(failure),
    }
}

async fn run(host: &Shared, sid: &str, call: &Call) -> Result<String, Halt> {
    let refused = |reason: String| Err(Halt::Refused(reason));
    let input = match Input::deserialize(&call.input) {
        Ok(input) => input,
        Err(error) => return refused(format!("Invalid tool input: {error}")),
    };
    let Some(mut tasks) = input.tasks else {
        return Ok(json!(shown(host, sid).await?).to_string());
    };
    if tasks.len() > TASKS {
        return refused(format!("Keep at most {TASKS} tasks."));
    }
    let owner = sid.to_owned();
    let kin = host.read(move |db| db.family(&owner).map_err(|_| unavailable()));
    let kin = kin.await?;
    let ours = |id: &str| {
        let mut kin = kin.iter();
        kin.any(|own| own.id == id && own.parent.as_deref() == Some(sid))
    };
    let cut = |text: &str, most| text.trim().chars().take(most).collect::<String>();
    for task in &mut tasks {
        task.title = cut(&task.title, 200);
        if task.title.is_empty() {
            return refused("Give each task a title.".into());
        }
        task.note = task.note.take().map(|note| cut(&note, 1_000));
        task.note = task.note.take().filter(|note| !note.is_empty());
        task.files.truncate(50);
        // Models fill in fields they do not use.
        task.session = task.session.take().filter(|own| !own.is_empty());
        if let Some(own) = task.session.as_deref().filter(|own| !ours(own)) {
            return refused(format!("{own} is not a subagent of this conversation."));
        }
    }
    keep(host, sid, tasks).await?;
    Ok("Noted. The user sees the list.".into())
}
