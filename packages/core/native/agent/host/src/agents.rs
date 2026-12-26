//! The agents of the service, and the tool that starts one beside the conversation. Behaves as
//! `packages/core/src/plugin/agent.ts` and `packages/core/src/tool/plugin/subagent.ts` do.
use super::{
    Failure, Reply, Shared,
    access::{Access, Wanted},
    builtin::{Halt, approve},
    edits::Effect,
    failure,
    interactive::{self, Call, StateMap, skipped},
    terminal::Scope,
    unavailable,
};
use arccode_server::{conversation::id, subagents::Report};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub const NAME: &str = "subagent";
/// How many subagents can work for one another, below the user's conversation.
const DEPTH: usize = 2;
const NO_TEXT: &str = "Subagent completed without a text response.";

pub struct Agent {
    pub id: &'static str,
    name: &'static str,
    about: &'static str,
    /// Stands in for the main prompt.
    pub system: Option<&'static str>,
    /// The only actions it is allowed. Rules decide about the others.
    pub only: Option<&'static [&'static str]>,
}

static AGENTS: [Agent; 3] = [
    Agent {
        id: "build",
        name: "Build",
        about: "The default agent. Executes tools based on configured permissions.",
        system: None,
        only: None,
    },
    Agent {
        id: "explore",
        name: "Explore",
        about: "Read-only search agent for broad searches, when an answer means looking across many files, directories, or naming conventions and you only need the conclusion, not the file contents. It works from excerpts rather than whole files, so it finds code but doesn't review or audit it.",
        system: Some(include_str!(
            "../../../../src/plugin/system-prompt/explore.txt"
        )),
        only: Some(&[
            "shell",
            "grep",
            "glob",
            "webfetch",
            "websearch",
            "read",
            "external_directory",
        ]),
    },
    Agent {
        id: "general",
        name: "General",
        about: "General-purpose agent for researching complex questions and executing multi-step tasks. Use this agent to execute multiple units of work in parallel.",
        system: None,
        only: None,
    },
];

impl Agent {
    fn primary(&self) -> bool {
        self.id == "build"
    }

    fn describe(&self) -> Value {
        let rule =
            |action: &str, effect: &str| json!({"action":action,"resource":"*","effect":effect});
        let rules = self.only.map_or(vec![], |only| {
            let allowed = only.iter().map(|action| rule(action, "allow"));
            std::iter::once(rule("*", "deny")).chain(allowed).collect()
        });
        let mut info = json!({"id":self.id,"name":self.name,"description":self.about,
            "mode":if self.primary() { "primary" } else { "subagent" },"hidden":false,
            "request":{"settings":{},"headers":{},"body":{}},"permissions":rules});
        if let Some(system) = self.system {
            info["system"] = json!(system);
        }
        info
    }
}

pub fn find(id: &str) -> Option<&'static Agent> {
    AGENTS.iter().find(|agent| agent.id == id)
}

/// The tool, with the agents these rules leave open. `None` when there are none.
pub fn definition(access: &Access) -> Result<Option<Value>, Failure> {
    let mut lines = Vec::new();
    for agent in AGENTS.iter().filter(|agent| !agent.primary()) {
        if access.effect(NAME, &[agent.id.to_owned()])? != Effect::Deny {
            lines.push(format!("- {}: {}", agent.id, agent.about));
        }
    }
    if lines.is_empty() {
        return Ok(None);
    }
    let text = |about: &str| json!({"type":"string","description":about});
    let about = format!(
        "Spawns an agent in a child session to work on the specified task.\nSubagents always run in the background: the call returns immediately with a sessionID, and you receive a `<background-result kind=\"subagent\">` message each time the child goes idle, including after later work.\nKeep working on non-overlapping tasks, or briefly tell the user what you launched and end your response. Do not sleep, poll, or proactively check on the child's progress.\nNew child sessions start with fresh context, so include all relevant context and instructions when you don't pass a sessionID.\nPass the returned sessionID to continue that specific child conversation. A follow-up to a running child joins its current run.\n\nAvailable subagents:\n{}",
        lines.join("\n")
    );
    Ok(Some(
        json!({"type":"function","function":{"name":NAME,"description":about,"parameters":{
        "type":"object","required":["agent","description","prompt"],"additionalProperties":false,"properties":{
            "agent":text("The type of specialized agent to use for this task."),
            "description":text("A short 3-5 word label for the task, displayed to the user"),
            "prompt":text("The task for the subagent to perform"),
            "model":text("NEVER set this unless the user explicitly asks for a particular model. The value is written as \"providerID/modelID\"."),
            "sessionID":text("Send a follow-up to an existing subagent, running or finished. Omit to start a new one.")
        }}}}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    agent: String,
    description: String,
    prompt: String,
    model: Option<String>,
    #[serde(rename = "sessionID")]
    session: Option<String>,
}

/// The recorded state of a call that starts or continues a subagent.
pub async fn execute(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Value, Failure> {
    match start(host, sid, mid, call).await {
        Ok(child) => Ok(json!({"status":"completed","input":call.input,
            "metadata":{"sessionID":child,"status":"running"},
            "content":[{"type":"text","text":format!("The subagent is working in the background (sessionID: {child}). You will receive a <background-result kind=\"subagent\"> message when it goes idle, and again after each later round of work.\nDO NOT sleep, poll, proactively check on its progress, or duplicate this subagent's work.\nWork on non-overlapping tasks, or briefly tell the user what you launched and end your response.\nTo send it follow-ups or change its instructions while it runs, call subagent again with this sessionID.")}]})),
        Err(Halt::Refused(reason)) => Ok(skipped(&call.input, &reason)),
        Err(Halt::Ended(failure)) => Err(failure),
    }
}

async fn start(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<String, Halt> {
    let refused = |reason: String| Halt::Refused(reason);
    let input = Input::deserialize(&call.input)
        .map_err(|error| refused(format!("Invalid tool input: {error}")))?;
    if input.prompt.trim().is_empty() || input.prompt.len() > 128 * 1024 {
        return Err(refused("The prompt is empty or too long.".into()));
    }
    let owner = sid.to_owned();
    let standing = host
        .read(move |db| db.standing(&owner).map_err(|_| unavailable()))
        .await?;
    if standing.is_none_or(|standing| standing.ancestors.len() >= DEPTH) {
        return Err(refused(format!("Subagent depth limit reached ({DEPTH}).")));
    }
    let agent =
        find(&input.agent).ok_or_else(|| refused(format!("Unknown agent: {}", input.agent)))?;
    if agent.primary() {
        return Err(refused(format!(
            "Agent {} cannot run as a subagent",
            agent.id
        )));
    }
    let names = [agent.id.to_owned()];
    let wanted = Wanted {
        action: NAME,
        resources: &names,
        save: &names,
        metadata: &json!({}),
    };
    approve(host, sid, mid, call, &wanted).await?;

    // Models fill in fields they do not use.
    let given = |text: Option<String>| text.filter(|text| !text.is_empty());
    let model = match given(input.model) {
        None => None,
        Some(name) => Some(model(host, &name).await?.map_err(Halt::Refused)?),
    };
    let known = given(input.session);
    let (owner, wanted) = (sid.to_owned(), known.clone());
    let (parent, child) = host
        .read(move |db| {
            let session = |sid: &str| db.session(sid).map_err(|_| unavailable());
            let parent = session(&owner)?.ok_or_else(unavailable)?;
            Ok((
                parent,
                wanted.map(|sid| session(&sid)).transpose()?.flatten(),
            ))
        })
        .await?;
    let title = input.description.chars().take(200).collect::<String>();
    let mut text = input.prompt;
    let child = match (known, child) {
        (Some(key), None) => {
            return Err(refused(format!("Subagent session not found: {key}")));
        }
        (Some(key), Some(child)) => {
            if child["parent_id"] != sid || child["project_id"] != host.project.as_str() {
                return Err(refused(format!(
                    "Session {key} is not a child of the current session"
                )));
            }
            if !child["time_archived"].is_null() {
                return Err(refused(
                    "The subagent must still be active in this project folder.".into(),
                ));
            }
            let (owner, name) = (key.clone(), agent.id);
            let changes = host
                .persist(move |db| {
                    db.switch_native(&owner, Some(name), model.as_ref())
                        .map_err(|_| unavailable())
                })
                .await?;
            for (record, body) in changes {
                host.feed.committed(&key, record, body);
            }
            key
        }
        (None, _) => {
            text = format!("You are a subagent spawned by another session.\n{text}");
            let mut attributes = json!({"parentID":sid,"agent":agent.id});
            // The family is treated the same way by whoever reads these.
            for (name, column) in [("metadata", "metadata"), ("permissions", "permission")] {
                if !parent[column].is_null() {
                    attributes[name] = parent[column].clone();
                }
            }
            let model = model.unwrap_or_else(|| parent["model"].clone());
            let key = id("ses").map_err(|_| unavailable())?;
            interactive::open(host, key.clone(), title, model, attributes).await?;
            key
        }
    };
    let mut state = host.live()?.lock().await;
    let mid = id("msg").map_err(|_| unavailable())?;
    interactive::admit(
        &mut state,
        host,
        child.clone(),
        mid,
        text,
        "steer".into(),
        None,
    )
    .await?;
    Ok(child)
}

/// A model the caller named, checked to be one the user can use.
async fn model(host: &Shared, name: &str) -> Result<Result<Value, String>, Failure> {
    let (path, variant) = match name.split_once('#') {
        Some((path, variant)) => (path, Some(variant)),
        None => (name, None),
    };
    let Some((provider, key)) = path
        .split_once('/')
        .filter(|(provider, key)| !provider.is_empty() && !key.is_empty())
    else {
        return Ok(Err(format!(
            "Invalid model \"{name}\". Use \"providerID/modelID\"."
        )));
    };
    let ready = super::connect::ready(host).await?;
    if !ready
        .iter()
        .any(|entry| entry.provider == provider && entry.id == key)
    {
        return Ok(Err(format!("Model \"{path}\" is not available.")));
    }
    if variant.is_some_and(|variant| variant != "default") {
        return Ok(Err(format!(
            "Model \"{path}\" has no variants. Omit the variant."
        )));
    }
    Ok(Ok(
        json!({"providerID":provider,"id":key,"variant":"default"}),
    ))
}

/// What the end of an execution tells the session it worked for. Called with the sessions locked, so
/// nothing starts or ends meanwhile.
pub async fn report(
    host: &Shared,
    state: &StateMap,
    sid: &str,
    outcome: &str,
    text: &str,
) -> Result<Option<Report>, Failure> {
    let owner = sid.to_owned();
    let family = host
        .persist(move |db| db.family(&owner).map_err(|_| unavailable()))
        .await?;
    if family.first().is_none_or(|child| child.parent.is_none()) {
        return Ok(None);
    }
    if state.stopping() {
        return Ok(Some(Report::stopped()));
    }
    let line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut running = Vec::new();
    for (owner, key, command) in host.shells.detached() {
        if family.iter().any(|kin| kin.id == owner) {
            let place = if owner == sid {
                String::new()
            } else {
                format!(", in {owner}")
            };
            running.push(format!("- shell ({key}{place}): {}", line(&command)));
        }
    }
    for kin in family.iter().skip(1).filter(|kin| state.runs(&kin.id)) {
        running.push(format!(
            "- subagent ({}, sessionID: {}): {}",
            kin.agent,
            kin.id,
            line(&kin.title)
        ));
    }
    let (name, body) = match outcome {
        "succeeded" if text.is_empty() => ("completed", NO_TEXT),
        "succeeded" => ("completed", text),
        "failed" => ("error", text),
        _ => ("cancelled", "Subagent cancelled"),
    };
    Ok(Some(Report {
        state: name,
        body: body.to_owned(),
        running,
        resume: true,
    }))
}

pub async fn list(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host)?;
    let known = AGENTS.iter().map(Agent::describe).collect::<Vec<_>>();
    Ok(Json(
        json!({"location":{"directory":host.feed.directory},"data":known}),
    ))
}

pub async fn one(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Query(scope): Query<Scope>,
) -> Reply {
    let host = scope.select(&host)?;
    let agent = find(&key)
        .ok_or_else(|| failure(StatusCode::NOT_FOUND, "AgentNotFoundError", "Unknown agent"))?;
    Ok(Json(
        json!({"location":{"directory":host.feed.directory},"data":agent.describe()}),
    ))
}
