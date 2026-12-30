//! The agents of the service, and the tool that starts one beside the conversation. Behaves as
//! `packages/core/src/plugin/agent.ts` and `packages/core/src/tool/plugin/subagent.ts` do.
use super::{
    Failure, Reply, Shared,
    access::{Access, Wanted},
    builtin::{Halt, approve},
    config::{Entry, Mode, Request, Selection},
    edits::{Effect, Rule},
    failure,
    interactive::{self, Call, StateMap, skipped},
    live,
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
use std::{num::NonZeroU32, sync::Arc};

pub const NAME: &str = "subagent";
pub const BUILD: &str = "build";
pub const PLAN: &str = "plan";
/// How a subagent is told what it is.
pub const SPAWNED: &str = "You are a subagent spawned by another session.";
const NO_TEXT: &str = "Subagent completed without a text response.";

/// Agents of the main server that sum up conversations for a list. This service does not.
const INTERNAL: [&str; 2] = ["summary", super::passing::AGENT];

pub struct Agent {
    pub id: String,
    name: String,
    about: Option<String>,
    /// Stands in for the main prompt.
    pub system: Option<String>,
    /// The only actions it is allowed. Rules decide about the others.
    pub only: Option<&'static [&'static str]>,
    /// What it is told while it is chosen, and once it is not.
    told: Option<[String; 2]>,
    /// Rules it starts with. The configuration can change them.
    pub base: Vec<Rule>,
    /// Rules of its own, after those of the configuration.
    pub rules: Vec<Rule>,
    pub mode: Mode,
    pub hidden: bool,
    color: Option<String>,
    pub model: Option<Selection>,
    /// The model calls a prompt can make. The last one cannot use tools.
    pub steps: Option<NonZeroU32>,
    /// What it adds to each request.
    pub request: Request,
}

impl Agent {
    fn new(id: &str) -> Self {
        Self {
            id: id.into(),
            name: id.into(),
            about: None,
            system: None,
            only: None,
            told: None,
            base: vec![],
            rules: vec![],
            mode: Mode::Primary,
            hidden: false,
            color: None,
            model: None,
            steps: None,
            request: Request::default(),
        }
    }

    /// One that answers beside a conversation and is not listed.
    pub fn beside(id: &str, system: &str) -> Self {
        Self {
            system: Some(system.into()),
            only: Some(&[]),
            hidden: true,
            ..Self::new(id)
        }
    }

    fn update(&mut self, entry: Entry) {
        self.model = entry.model.or(self.model.take());
        self.system = entry.system.or(self.system.take());
        self.about = entry.description.or(self.about.take());
        self.color = entry.color.or(self.color.take());
        self.steps = entry.steps.or(self.steps);
        self.mode = entry.mode.unwrap_or(self.mode);
        self.hidden = entry.hidden.unwrap_or(self.hidden);
        self.rules.extend(entry.permissions.into_iter().flatten());
        if let Some(request) = entry.request {
            self.request.headers.extend(request.headers);
            self.request.body.extend(request.body);
        }
    }

    /// What the model is told of it, kept with what to say once another agent takes over.
    pub fn guidance(&self) -> Option<Value> {
        let [active, inactive] = self.told.as_ref()?;
        Some(json!({"id":self.id,"active":active,"inactive":inactive,"changed":active}))
    }

    /// Whether the user can choose it for a conversation.
    pub fn selectable(&self) -> bool {
        self.mode != Mode::Subagent && !self.hidden
    }

    /// Whether it only works for another.
    pub fn subordinate(&self) -> bool {
        self.mode == Mode::Subagent
    }

    fn describe(&self) -> Value {
        let rule =
            |action: &str, effect: &str| json!({"action":action,"resource":"*","effect":effect});
        let mut rules = self.only.map_or(vec![], |only| {
            let allowed = only.iter().map(|action| rule(action, "allow"));
            std::iter::once(rule("*", "deny")).chain(allowed).collect()
        });
        let own = self.base.iter().chain(&self.rules);
        rules.extend(own.map(|rule| json!({"action":rule.action,"resource":rule.resource,"effect":rule.effect.name()})));
        let mut info = json!({"id":self.id,"name":self.name,"mode":self.mode.name(),"hidden":self.hidden,
            "request":{"settings":{},"headers":self.request.headers,"body":self.request.body},"permissions":rules});
        let texts = [
            ("system", &self.system),
            ("description", &self.about),
            ("color", &self.color),
        ];
        for (name, text) in texts {
            if let Some(text) = text {
                info[name] = json!(text);
            }
        }
        if let Some(steps) = self.steps {
            info["steps"] = json!(steps);
        }
        if let Some(model) = &self.model {
            info["model"] = json!({"providerID":model.provider,"id":model.model});
            if let Some(variant) = &model.variant {
                info["model"]["variant"] = json!(variant);
            }
        }
        info
    }
}

/// Where the agent that plans can write.
pub fn plans() -> String {
    let home = std::env::home_dir().unwrap_or_default();
    let folder = home.join(".opencode").join(PLAN);
    folder.to_string_lossy().into_owned()
}

/// Talks a change over without making it. Behaves as `packages/core/src/plugin/plan.ts` does.
fn planner() -> Agent {
    let (folder, tool) = (plans(), super::plans::NAME);
    let edit = |resource: String, effect| Rule {
        action: "edit".into(),
        resource,
        effect,
    };
    Agent {
        name: "Plan".into(),
        about: Some(
            "Read-only agent for exploring the codebase and planning work before implementation."
                .into(),
        ),
        // After what the configuration allows every agent: only what it says of this one goes further.
        rules: vec![
            edit("*".into(), Effect::Deny),
            edit(format!("{folder}/*"), Effect::Allow),
        ],
        told: Some([
            format!("You are in Plan mode. Read what you need first, and ask the user about what only they can decide. Then give the whole plan with the `{tool}` tool, and again each time it changes: the user reads it beside the conversation, can change it, and starts it there. Do not create or update plan files unless the user explicitly asks you to; when they do, write them only in:\n{folder}\n\nDo not modify any other files or ask a subagent to do so.\n\nYou remain in Plan mode until the user starts the plan or switches agents. If the user asks you to implement changes, do not do so. Tell them to press Start on the plan."),
            "You are no longer the Plan agent, so you are NO LONGER in Plan mode. The previous Plan restrictions no longer apply. Any Plan mode instructions from earlier in this conversation are no longer active.".into(),
        ]),
        ..Agent::new(PLAN)
    }
}

/// The agents of a project.
pub struct Agents {
    list: Vec<Arc<Agent>>,
    chosen: Option<String>,
    pub depth: usize,
}

impl Default for Agents {
    fn default() -> Self {
        Self::new(vec![], None, None)
    }
}

impl Agents {
    /// The built-in agents, changed and completed by `entries` in order.
    pub fn new(
        entries: Vec<(String, Entry)>,
        chosen: Option<String>,
        depth: Option<usize>,
    ) -> Self {
        let own = |id: &str, name: &str, mode, about: &str| Agent {
            name: name.into(),
            about: Some(about.into()),
            mode,
            ..Agent::new(id)
        };
        let mut list = vec![
            own(
                BUILD,
                "Build",
                Mode::Primary,
                "The default agent. Executes tools based on configured permissions.",
            ),
            Agent {
                system: Some(include_str!("../../texts/prompts/explore.txt").into()),
                only: Some(&[
                    "shell",
                    "grep",
                    "glob",
                    "webfetch",
                    "websearch",
                    "read",
                    "external_directory",
                ]),
                ..own(
                    "explore",
                    "Explore",
                    Mode::Subagent,
                    "Read-only search agent for broad searches, when an answer means looking across many files, directories, or naming conventions and you only need the conclusion, not the file contents. It works from excerpts rather than whole files, so it finds code but doesn't review or audit it.",
                )
            },
            Agent {
                // It reports to the conversation that started it, not to the user.
                base: [super::question::NAME, super::points::NAME]
                    .map(|action| Rule {
                        action: action.into(),
                        resource: "*".into(),
                        effect: Effect::Deny,
                    })
                    .into(),
                ..own(
                    "general",
                    "General",
                    Mode::Subagent,
                    "General-purpose agent for researching complex questions and executing multi-step tasks. Use this agent to execute multiple units of work in parallel.",
                )
            },
            Agent {
                name: "Compaction".into(),
                hidden: true,
                ..Agent::new(super::compaction::AGENT)
            },
            Agent {
                name: "Title".into(),
                system: Some(super::titles::PROMPT.into()),
                only: Some(&[]),
                hidden: true,
                ..Agent::new(super::titles::AGENT)
            },
            planner(),
            Agent {
                name: "Coordinator".into(),
                about: Some(
                    "Splits a large request between subagents, follows them and checks their work."
                        .into(),
                ),
                rules: vec![Rule {
                    action: "edit".into(),
                    resource: "*".into(),
                    effect: Effect::Deny,
                }],
                told: Some([
                    super::tasks::prompt(),
                    "You are no longer the coordinator: do the work yourself, or as the current instructions say. The subagents you started go on until they are done.".into(),
                ]),
                ..Agent::new(super::tasks::AGENT)
            },
            Agent {
                name: "Reviewer".into(),
                system: Some(super::remarks::PROMPT.into()),
                only: Some(&["read", "grep", "glob", super::remarks::NAME]),
                mode: Mode::Subagent,
                hidden: true,
                ..Agent::new(super::remarks::AGENT)
            },
        ];
        list.push(Agent {
            name: "Comparison".into(),
            only: Some(&["read", "grep", "glob", "webfetch", "websearch"]),
            told: Some([super::compare::PROMPT.trim_end().into(), String::new()]),
            mode: Mode::Subagent,
            hidden: true,
            ..Agent::new(super::compare::AGENT)
        });
        list.push(Agent {
            name: "Passing chat".into(),
            only: Some(&["read", "webfetch", "websearch"]),
            told: Some([super::passing::PROMPT.into(), String::new()]),
            hidden: true,
            ..Agent::new(super::passing::AGENT)
        });
        for (id, entry) in entries {
            if INTERNAL.contains(&id.as_str()) {
                continue;
            }
            let place = list.iter().position(|agent| agent.id == id);
            if entry.disabled == Some(true) {
                place.map(|place| list.remove(place));
                continue;
            }
            let place = place.unwrap_or_else(|| {
                list.push(Agent::new(&id));
                list.len() - 1
            });
            list[place].update(entry);
        }
        Self {
            list: list.into_iter().map(Arc::new).collect(),
            chosen,
            depth: depth.unwrap_or(2),
        }
    }

    pub fn find(&self, id: &str) -> Option<Arc<Agent>> {
        self.list.iter().find(|agent| agent.id == id).cloned()
    }

    /// The agent of new conversations.
    pub fn usual(&self) -> Option<Arc<Agent>> {
        let named = |id: &str| self.find(id).filter(|agent| agent.selectable());
        let chosen = self.chosen.as_deref().and_then(named);
        let first = || self.list.iter().find(|agent| agent.selectable()).cloned();
        chosen.or_else(|| named(BUILD)).or_else(first)
    }
}

/// The tool, with the agents these rules leave open. `None` when there are none.
pub fn definition(agents: &Agents, access: &Access) -> Result<Option<Value>, Failure> {
    let mut lines = Vec::new();
    let open = |agent: &&Arc<Agent>| agent.mode != Mode::Primary && !agent.hidden;
    for agent in agents.list.iter().filter(open) {
        if access.effect(NAME, std::slice::from_ref(&agent.id))? != Effect::Deny {
            let about = agent.about.as_deref();
            let about =
                about.unwrap_or("This subagent should only be called when explicitly requested.");
            lines.push(format!("- {}: {about}", agent.id));
        }
    }
    lines.sort();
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
    let agents = &host.setup.agents;
    if standing.is_none_or(|standing| standing.ancestors.len() >= agents.depth) {
        return Err(refused(format!(
            "Subagent depth limit reached ({}). Increase \"experimental.subagent_depth\" to allow nested subagents.",
            agents.depth
        )));
    }
    let unknown = || refused(format!("Unknown agent: {}", input.agent));
    let agent = agents.find(&input.agent).ok_or_else(unknown)?;
    if agent.mode == Mode::Primary {
        return Err(refused(format!(
            "Agent {} cannot run as a subagent",
            agent.id
        )));
    }
    let names = [agent.id.clone()];
    let wanted = Wanted {
        action: NAME,
        resources: &names,
        save: &names,
        metadata: &json!({}),
    };
    approve(host, sid, mid, call, &wanted).await?;

    // Models fill in fields they do not use.
    let given = |text: Option<String>| text.filter(|text| !text.is_empty());
    let named = given(input.model);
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
    let full = super::tasks::full(host, sid, parent["agent"].as_str(), known.as_deref());
    if let Some(reason) = full.await? {
        return Err(refused(reason));
    }
    let title = input.description.chars().take(200).collect::<String>();
    let mut text = input.prompt;
    let child = match (known, child) {
        (Some(key), None) => {
            return Err(refused(format!("Subagent session not found: {key}")));
        }
        (Some(key), Some(child)) => {
            if child["parent_id"] != sid || child["project_id"] != parent["project_id"] {
                return Err(refused(format!(
                    "Session {key} is not a child of the current session"
                )));
            }
            if !child["time_archived"].is_null() {
                return Err(refused(
                    "The subagent must still be active in this project folder.".into(),
                ));
            }
            // Another agent brings its own model. The same one keeps the model it has.
            let own = agent.model.as_ref().filter(|_| child["agent"] != *agent.id);
            let model = choose(host, named, own).await?;
            switch(host, &key, Some(agent.id.clone()), model).await?;
            key
        }
        (None, _) => {
            text = format!("{SPAWNED}\n{text}");
            let model = choose(host, named, agent.model.as_ref()).await?;
            spawn(host, fresh()?, &parent, &agent, title, model).await?
        }
    };
    let about = json!({"sessionID":child,"status":"running"});
    live::progress(&host.feed, sid, call, &about);
    begin(host, child.clone(), json!({"text":text})).await?;
    Ok(child)
}

/// A session that works for this one.
pub async fn spawn(
    host: &Shared,
    key: String,
    parent: &Value,
    agent: &Agent,
    title: String,
    model: Option<Value>,
) -> Result<String, Failure> {
    let mut attributes = json!({"agent":agent.id});
    inherit(&mut attributes, parent);
    let model = model.unwrap_or_else(|| parent["model"].clone());
    interactive::open(host, key.clone(), title, model, attributes).await?;
    Ok(key)
}

/// Makes a session the child of another one, whose own rules apply unless it has its own.
pub fn inherit(attributes: &mut Value, parent: &Value) {
    attributes["parentID"] = parent["id"].clone();
    // The family is treated the same way by whoever reads these.
    for (name, column) in [("metadata", "metadata"), ("permissions", "permission")] {
        if attributes[name].is_null() && !parent[column].is_null() {
            attributes[name] = parent[column].clone();
        }
    }
}

fn fresh() -> Result<String, Failure> {
    id("ses").map_err(|_| unavailable())
}

pub async fn begin(host: &Shared, child: String, payload: Value) -> Result<(), Failure> {
    let mut state = host.live()?.lock().await;
    let mid = id("msg").map_err(|_| unavailable())?;
    interactive::admit(&mut state, host, child, mid, payload, "steer".into()).await?;
    Ok(())
}

/// Starts a subagent for a command of the user, which needs no approval. Without a name it is the
/// agent of the conversation.
pub async fn delegate(
    host: &Shared,
    sid: &str,
    agent: Option<Arc<Agent>>,
    title: String,
    model: Option<Selection>,
    payload: Value,
) -> Result<(), Halt> {
    let owner = sid.to_owned();
    let parent = host.read(move |db| db.session(&owner).map_err(|_| unavailable()));
    let parent = parent.await?.ok_or_else(unavailable)?;
    let agents = &host.setup.agents;
    let same = || parent["agent"].as_str().and_then(|id| agents.find(id));
    let agent = agent.or_else(same).or_else(|| agents.usual());
    let agent = agent.ok_or_else(|| Halt::Refused("Agent not found".into()))?;
    let model = model.as_ref().or(agent.model.as_ref());
    let model = choose(host, None, model).await?;
    let title = title.chars().take(200).collect();
    let child = spawn(host, fresh()?, &parent, &agent, title, model).await?;
    Ok(begin(host, child, payload).await?)
}

/// The model the caller named, or the one of the agent.
pub async fn choose(
    host: &Shared,
    named: Option<String>,
    own: Option<&Selection>,
) -> Result<Option<Value>, Halt> {
    let own = own.map(|own| {
        let variant = own.variant.as_ref().map(|own| format!("#{own}"));
        format!(
            "{}/{}{}",
            own.provider,
            own.model,
            variant.unwrap_or_default()
        )
    });
    Ok(match named.or(own) {
        None => None,
        Some(name) => Some(model(host, &name).await?.map_err(Halt::Refused)?),
    })
}

/// Continues a session as another agent or with another model.
pub async fn switch(
    host: &Shared,
    sid: &str,
    agent: Option<String>,
    model: Option<Value>,
) -> Result<(), Failure> {
    let owner = sid.to_owned();
    let changes = host
        .persist(move |db| {
            super::read::require_session(db, &owner)?;
            db.switch_native(&owner, agent.as_deref(), model.as_ref())
                .map_err(|_| unavailable())
        })
        .await?;
    for (record, body) in changes {
        host.feed.committed(sid, record, body);
    }
    Ok(())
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
            "Invalid model \"{name}\". Use \"providerID/modelID\" or \"providerID/modelID#variant\"."
        )));
    };
    let ready = super::connect::ready(host).await?;
    let mut ready = ready.iter();
    let Some(entry) = ready.find(|entry| entry.provider == provider && entry.id == key) else {
        return Ok(Err(format!(
            "Model \"{path}\" is not available. Use the models tool to see what is available."
        )));
    };
    if let Some(variant) = variant.filter(|variant| !entry.has(variant)) {
        return Ok(Err(if entry.variants.is_empty() {
            format!("Model \"{path}\" has no variants. Omit the variant.")
        } else {
            let known = entry.variants.iter().map(|own| own.id.as_str());
            let known = known.collect::<Vec<_>>().join(", ");
            format!("Variant \"{variant}\" is not available for \"{path}\". Available: {known}.")
        }));
    }
    Ok(Ok(entry.named(variant)))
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
    if sid.starts_with(super::automations::CHILD) {
        return Ok(None);
    }
    if sid.starts_with(super::remarks::CHILD) {
        super::remarks::ended(host, sid).await?;
        return Ok(None);
    }
    if sid.starts_with(super::compare::CHILD) {
        super::compare::ended(host, sid).await?;
        return Ok(None);
    }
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
    for job in host.works.jobs() {
        let field = |key: &str| job[key].as_str().unwrap_or_default();
        let owner = field("sessionID");
        if family.iter().any(|kin| kin.id == owner) {
            let place = if owner == sid {
                String::new()
            } else {
                format!(", in {owner}")
            };
            running.push(match field("kind") {
                "image" => format!("- image ({}{place}): {}", field("model"), field("path")),
                _ => format!("- video ({}{place})", field("path")),
            });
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
    let host = scope.select(&host).await?;
    let agents = &host.setup.agents;
    // The one new conversations get comes first.
    let first = agents.usual();
    let same = |agent: &&Arc<Agent>| first.as_ref().is_some_and(|first| first.id == agent.id);
    let rest = agents.list.iter().filter(|agent| !same(agent));
    let known = first
        .iter()
        .chain(rest)
        .filter(|agent| agent.id != super::passing::AGENT);
    let known = known.map(|agent| agent.describe()).collect::<Vec<_>>();
    Ok(Json(json!({"location":host.location(),"data":known})))
}

fn missing() -> Failure {
    failure(StatusCode::NOT_FOUND, "AgentNotFoundError", "Unknown agent")
}

pub async fn one(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Query(scope): Query<Scope>,
) -> Reply {
    let host = scope.select(&host).await?;
    if key == super::passing::AGENT {
        return Err(missing());
    }
    let agent = host.setup.agents.find(&key).ok_or_else(missing)?;
    Ok(Json(
        json!({"location":host.location(),"data":agent.describe()}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Named {
    agent: String,
}

/// The agent a conversation uses from its next prompt on.
pub async fn change(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Named>,
) -> Result<StatusCode, Failure> {
    let host = host.owner(&sid).await?;
    let agent = host.setup.agents.find(&input.agent).ok_or_else(missing)?;
    switch(&host, &sid, Some(agent.id.clone()), None).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chosen {
    model: super::generate::Model,
}

/// The model a conversation uses from its next prompt on.
pub async fn change_model(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Chosen>,
) -> Result<StatusCode, Failure> {
    let host = host.owner(&sid).await?;
    let variant = input.model.variant.clone();
    let entry = super::generate::select(&host, Some(input.model))?;
    let model = entry.named(variant.as_deref());
    switch(&host, &sid, None, Some(model)).await?;
    Ok(StatusCode::NO_CONTENT)
}
