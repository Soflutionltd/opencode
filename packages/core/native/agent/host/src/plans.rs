//! The plan of a conversation, beside it: the agent that plans writes it with a tool of its own,
//! the user reads and changes it, then has it carried out.
use super::{
    Failure, Reply, Shared, agents,
    agents::PLAN,
    builtin::Halt,
    failure, interactive,
    interactive::{Call, skipped},
    invalid,
    read::require_session,
    unavailable,
};
use arccode_server::{instructions::Seen, plans::Plan};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub const NAME: &str = "plan";
/// What the model is told once the user changed the plan.
pub const CHANGED: &str = "arccode.plan";
const LONGEST: usize = 100_000;

pub fn definition() -> Value {
    json!({"type":"function","function":{"name":NAME,
        "description":"Shows the user the plan in a panel beside the conversation, where they read it, change it and start it. Each call replaces the whole plan.",
        "parameters":{"type":"object","required":["plan"],"additionalProperties":false,"properties":{
            "plan":{"type":"string","description":"The whole plan in Markdown, in the language of the user: a title, the goal in a sentence or two, the steps in order as a list with the files each one touches, what could go wrong, and how to check the result"}}}}})
}

fn told(host: &Shared, sid: &str, by: &str) {
    let body = json!({"sessionID":sid,"by":by});
    host.feed.send("plan.changed", &body);
}

fn conflict(text: &str) -> Failure {
    failure(StatusCode::CONFLICT, "ConflictError", text)
}

async fn plan(host: &Shared, sid: &str) -> Result<Option<Plan>, Failure> {
    let owner = sid.to_owned();
    host.read(move |db| {
        require_session(db, &owner)?;
        db.plan(&owner).map_err(|_| unavailable())
    })
    .await
}

pub async fn state(State(host): State<Shared>, Path(sid): Path<String>) -> Reply {
    let host = host.owner(&sid).await?;
    Ok(Json(json!({"data":plan(&host, &sid).await?})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    text: String,
    version: u64,
}

/// Keeps what the user made of the plan.
pub async fn change(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Change>,
) -> Reply {
    host.live()?;
    let host = host.owner(&sid).await?;
    if input.text.trim().is_empty() || input.text.len() > LONGEST {
        return Err(invalid());
    }
    if plan(&host, &sid).await?.is_none() {
        return Err(conflict("This conversation has no plan."));
    }
    let owner = sid.clone();
    let kept = host.persist(move |db| {
        db.write_plan(&owner, input.text, Some(input.version))
            .map_err(|_| unavailable())
    });
    let kept = kept.await?;
    let kept = kept.ok_or_else(|| conflict("The plan changed since."))?;
    told(&host, &sid, "user");
    Ok(Json(json!({"data":kept})))
}

pub async fn discard(
    State(host): State<Shared>,
    Path(sid): Path<String>,
) -> Result<StatusCode, Failure> {
    host.live()?;
    let host = host.owner(&sid).await?;
    if plan(&host, &sid).await?.is_some() {
        let owner = sid.clone();
        let gone = host.persist(move |db| db.drop_plan(&owner).map_err(|_| unavailable()));
        gone.await?;
        told(&host, &sid, "user");
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    /// The plan the user saw.
    version: u64,
}

/// Leaves the agent that plans, and asks the conversation to carry the plan out.
pub async fn start(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Start>,
) -> Reply {
    host.live()?;
    let host = host.owner(&sid).await?;
    let known = plan(&host, &sid).await?;
    let known = known.ok_or_else(|| conflict("This conversation has no plan."))?;
    if known.version != input.version {
        return Err(conflict("The plan changed since."));
    }
    let owner = sid.clone();
    let row = host.read(move |db| db.session(&owner).map_err(|_| unavailable()));
    let agent = row.await?.unwrap_or_default()["agent"].take();
    // The user may already have chosen another one.
    if agent.as_str() == Some(PLAN) {
        let agents = &host.setup.agents;
        let usual = agents.usual().filter(|agent| agent.id != PLAN);
        let next = usual.or_else(|| agents.find(agents::BUILD));
        let next = next.ok_or_else(|| conflict("There is no agent to carry the plan out."))?;
        agents::switch(&host, &sid, Some(next.id.clone()), None).await?;
    }
    let title = known.text.lines().map(|line| line.trim_start_matches('#'));
    let title = title.map(str::trim).find(|line| !line.is_empty());
    let title = title.unwrap_or("Plan").chars().take(120);
    let said = "Carry out the plan.";
    let text = format!(
        "{said} The user approved it as it is here. Follow it step by step, check the result, and say so when something in it turns out wrong.\n\n<plan>\n{}\n</plan>",
        known.text.trim()
    );
    let note = json!({"type":"note","origin":NAME,"label":title.collect::<String>(),"icon":"checklist","subject":"the plan","comment":""});
    let payload = json!({"text":text,"metadata":{"displayText":said,"comments":[note]}});
    let item = interactive::say(host.clone(), sid.clone(), payload).await?;
    let owner = sid.clone();
    let noted = host.persist(move |db| {
        db.start_plan(&owner, input.version)
            .map_err(|_| unavailable())
    });
    noted.await?;
    told(&host, &sid, "user");
    Ok(Json(json!({"data":item})))
}

/// The plan as the user left it, while the agent that plans is chosen.
pub fn seen(agent: Option<&str>, plan: Option<Plan>) -> Seen {
    let plan = plan.filter(|plan| agent == Some(PLAN) && plan.edited && plan.started.is_none());
    plan.map_or(Seen::Nothing, |plan| {
        let text = format!(
            "The user changed the plan. Keep their changes unless they ask otherwise. This is the plan now:\n{}",
            plan.text
        );
        Seen::Value(text.into())
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    plan: String,
}

/// The recorded state of a call. An error ends the execution.
pub async fn execute(host: &Shared, sid: &str, call: &Call) -> Result<Value, Failure> {
    match write(host, sid, call).await {
        Ok(()) => Ok(
            json!({"status":"completed","input":call.input,"content":[{"type":"text",
            "text":"The user sees the plan beside the conversation, and can change and start it there. Do not repeat it: finish with a sentence or two on what they should decide."}]}),
        ),
        Err(Halt::Refused(reason)) => Ok(skipped(&call.input, &reason)),
        Err(Halt::Ended(failure)) => Err(failure),
    }
}

async fn write(host: &Shared, sid: &str, call: &Call) -> Result<(), Halt> {
    let refused = |reason: String| Err(Halt::Refused(reason));
    let input = match Input::deserialize(&call.input) {
        Ok(input) => input,
        Err(error) => return refused(format!("Invalid tool input: {error}")),
    };
    let text = input.plan.trim().to_owned();
    if text.is_empty() || text.len() > LONGEST {
        return refused(format!("Give a plan of 1 to {LONGEST} bytes."));
    }
    let owner = sid.to_owned();
    let kept = host.persist(move |db| {
        let kept = db.write_plan(&owner, text, None);
        kept.map_err(|_| unavailable())
    });
    kept.await?;
    told(host, sid, "agent");
    Ok(())
}
