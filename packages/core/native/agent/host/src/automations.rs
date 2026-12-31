//! Work that starts by itself, at a time, at an interval or on a cron: a prompt or a command. Behaves
//! as `packages/core/src/automation.ts`.
mod condition;

use super::{
    Failure, Reply, Shared,
    access::{Wanted, access},
    agents::{self, Agent},
    builtin::{self, Halt},
    codemode::{Item, alone},
    config::Mode,
    failure,
    interactive::{self, Call, skipped},
    locked, shell, unavailable,
};
use arccode_server::{
    automations::{Action, Automation, LATE, Note, Run, Status, Target, Trigger},
    conversation::id,
    schedule::{self, Cron},
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path as Folder, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{Notify, Semaphore},
    task::{AbortHandle, JoinHandle},
};

const MINUTE: i64 = 60_000;
/// The shortest interval of a program, which costs no model.
const BRIEF: i64 = 15_000;
/// How many programs run at once.
const PROGRAMS: usize = 4;
/// How often the times are read again while there is something to wait for, as clocks can jump.
const LOOK: i64 = 30_000;
/// How long one waits in a folder whose configuration turns automations off, and after a failure.
const OFF: i64 = 60 * MINUTE;
const AGAIN: i64 = 5 * MINUTE;
const OUTPUT: usize = 32 * 1024;
/// How the names of its tools start.
const PREFIX: &str = "automation_";
/// How the conversations its runs start are named. They report to nobody.
pub const CHILD: &str = "ses_aut_";

/// Shared by every folder of the service.
pub struct Timers {
    /// Rings when something was created or changed.
    bell: Notify,
    /// One run starts at a time.
    turn: tokio::sync::Mutex<()>,
    /// The commands under way.
    running: Mutex<BTreeMap<String, usize>>,
    /// The programs under way. One that has not ended is not started again.
    programs: Mutex<BTreeMap<String, AbortHandle>>,
    places: Semaphore,
}

impl Default for Timers {
    fn default() -> Self {
        Self {
            bell: Notify::default(),
            turn: tokio::sync::Mutex::default(),
            running: Mutex::default(),
            programs: Mutex::default(),
            places: Semaphore::new(PROGRAMS),
        }
    }
}

impl Timers {
    /// Stops the programs with the service. What they did not finish is not recorded.
    pub fn stop(&self) {
        for program in std::mem::take(&mut *locked(&self.programs)).into_values() {
            program.abort();
        }
    }
}

enum Stop {
    Invalid(String),
    Disabled,
    Missing(String),
    Refused(String),
    Ended(Failure),
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Self {
        Self::Ended(failure)
    }
}

impl From<Halt> for Stop {
    fn from(halt: Halt) -> Self {
        match halt {
            Halt::Refused(reason) => Self::Refused(reason),
            Halt::Ended(failure) => Self::Ended(failure),
        }
    }
}

fn wrong(reason: impl Into<String>) -> Stop {
    Stop::Invalid(reason.into())
}

impl Stop {
    fn reason(&self) -> String {
        match self {
            Self::Invalid(reason) | Self::Refused(reason) => reason.clone(),
            Self::Disabled => {
                "Automations are disabled. Set automations to true in config to enable them.".into()
            }
            Self::Missing(id) => format!("Automation not found: {id}"),
            Self::Ended(failure) => {
                let message = failure.1["message"].as_str();
                message.unwrap_or("Unavailable").to_owned()
            }
        }
    }

    fn answer(self) -> Failure {
        let reason = self.reason();
        match self {
            Self::Ended(failure) => failure,
            Self::Invalid(_) => {
                let mut wrong = failure(StatusCode::BAD_REQUEST, "InvalidRequestError", &reason);
                wrong.1["kind"] = json!("automation");
                wrong
            }
            Self::Disabled | Self::Refused(_) => {
                failure(StatusCode::FORBIDDEN, "ForbiddenError", &reason)
            }
            Self::Missing(id) => {
                let mut missing =
                    failure(StatusCode::NOT_FOUND, "AutomationNotFoundError", &reason);
                missing.1["automationID"] = json!(id);
                missing
            }
        }
    }
}

fn given<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(input).map(Some)
}

/// What is set, or `false` to remove it.
#[derive(Deserialize)]
#[serde(untagged)]
enum Limit {
    Set(String),
    Off(bool),
}

/// What a caller says about an automation. What an update leaves out stays.
#[derive(Deserialize, Default)]
pub struct Changes {
    name: Option<String>,
    trigger: Option<Trigger>,
    action: Option<Action>,
    expires: Option<Limit>,
    timeout: Option<Limit>,
    #[serde(default, deserialize_with = "given")]
    state: Option<Value>,
}

#[derive(Deserialize)]
pub struct Creation {
    #[serde(rename = "sessionID")]
    session: Option<String>,
    directory: Option<PathBuf>,
    #[serde(flatten)]
    changes: Changes,
}

/// A conversation, where it is.
struct Owner {
    sid: String,
    row: Value,
    host: Shared,
}

/// The tool call that asks, for approvals.
type Caller<'a> = Option<(&'a str, &'a Call)>;

fn now() -> i64 {
    i64::try_from(shell::now()).unwrap_or(i64::MAX)
}

/// The first host, which finds the others.
pub async fn main(host: &Shared) -> Result<Shared, Failure> {
    let main = host.live()?.lock().await.main.upgrade();
    main.ok_or_else(unavailable)
}

/// Whether the configuration of a folder leaves automations on. One of a folder that is gone can
/// still be read and deleted.
async fn enabled(main: &Shared, directory: &Folder) -> bool {
    if !directory.is_dir() {
        return true;
    }
    let host = main.at(Some(directory)).await;
    host.map_or(true, |host| host.setup.automations)
}

async fn session(main: &Shared, sid: &str) -> Result<Option<Value>, Failure> {
    let sid = sid.to_owned();
    main.read(move |db| db.session(&sid).map_err(|_| unavailable()))
        .await
}

fn gone(row: &Value) -> Option<String> {
    let directory = row["directory"].as_str().unwrap_or_default();
    let gone = !Folder::new(directory).is_dir();
    gone.then(|| format!("Directory no longer exists: {directory}"))
}

/// `None` when the conversation does not exist any more.
async fn owner(main: &Shared, sid: Option<&str>) -> Result<Option<Owner>, Stop> {
    let Some(sid) = sid else { return Ok(None) };
    let Some(row) = session(main, sid).await? else {
        return Ok(None);
    };
    if let Some(gone) = gone(&row) {
        return Err(wrong(gone));
    }
    let host = main.owner(sid).await?;
    let sid = sid.to_owned();
    Ok(Some(Owner { sid, row, host }))
}

async fn find(main: &Shared, key: &str) -> Result<Automation, Stop> {
    let id = key.to_owned();
    let found = main.read(move |db| db.automation(&id).map_err(|_| unavailable()));
    found.await?.ok_or_else(|| Stop::Missing(key.to_owned()))
}

/// One a caller may manage.
async fn visible(main: &Shared, key: &str) -> Result<Automation, Stop> {
    let own = find(main, key).await?;
    if !enabled(main, Folder::new(&own.directory)).await {
        return Err(Stop::Disabled);
    }
    Ok(own)
}

/// Changes one as it is now, whatever happened since the caller read it.
async fn change(
    main: &Shared,
    key: &str,
    work: impl FnOnce(Automation) -> Option<Automation> + Send + 'static,
) -> Result<Automation, Stop> {
    let id = key.to_owned();
    let changed =
        main.persist(move |db| db.change_automation(&id, work).map_err(|_| unavailable()));
    changed.await?.ok_or_else(|| Stop::Missing(key.to_owned()))
}

/// The agent the conversations of its runs start with, if the one that creates it could start it.
async fn subagent(
    owner: &Owner,
    name: &str,
    model: Option<&String>,
) -> Result<(Arc<Agent>, Option<Value>), Stop> {
    let host = &owner.host;
    let agents = &host.setup.agents;
    let sid = owner.sid.clone();
    let standing = host
        .read(move |db| db.standing(&sid).map_err(|_| unavailable()))
        .await?;
    if standing.is_none_or(|standing| standing.ancestors.len() >= agents.depth) {
        let depth = agents.depth;
        return Err(wrong(format!("Subagent depth limit reached ({depth})")));
    }
    let agent = agents.find(name);
    let agent = agent.ok_or_else(|| wrong(format!("Unknown subagent: {name}")))?;
    if agent.hidden {
        return Err(wrong(format!("Subagent {name} is hidden")));
    }
    if agent.mode == Mode::Primary {
        return Err(wrong(format!("Agent {name} is primary-only")));
    }
    let wanted = Wanted {
        action: agents::NAME,
        resources: std::slice::from_ref(&agent.id),
        save: &[],
        metadata: &json!({}),
    };
    // Nobody is there to approve it when it runs.
    if !access(host, &owner.sid).await?.allows(&wanted)? {
        return Err(wrong(format!(
            "Cannot start subagent {name}: it is not allowed without approval"
        )));
    }
    let chosen = agents::choose(host, model.cloned(), agent.model.as_ref()).await;
    let chosen = chosen.map_err(|halt| match halt {
        Halt::Refused(reason) => wrong(reason),
        Halt::Ended(failure) => failure.into(),
    })?;
    Ok((agent, chosen))
}

fn first(trigger: &Trigger, zone: &jiff::tz::TimeZone, now: i64, code: bool) -> Result<i64, Stop> {
    match trigger {
        Trigger::At { at, .. } => {
            let time = schedule::time(at, zone, now);
            let time = time.ok_or_else(|| wrong(format!("Invalid time: {at}")))?;
            if time <= now {
                return Err(wrong(format!("Time is in the past: {at}")));
            }
            Ok(time)
        }
        Trigger::Every { every, .. } => {
            let length = schedule::duration(every);
            let length = length.ok_or_else(|| wrong(format!("Invalid duration: {every}")))?;
            if code && length < BRIEF {
                return Err(wrong("every must be at least 15 seconds"));
            }
            if !code && length < MINUTE {
                return Err(wrong("every must be at least 1 minute"));
            }
            Ok(now + length)
        }
        Trigger::Cron { cron, .. } => {
            let next = Cron::parse(cron).map_err(wrong)?.next(zone, now);
            next.ok_or_else(|| wrong(format!("cron never runs: {cron}")))
        }
        Trigger::Event { .. } => Err(wrong(
            "Automations started by MCP events are not available in this service yet",
        )),
    }
}

/// Checks what is asked, and has it approved unless that is what was approved before.
async fn resolve(
    main: &Shared,
    owner: Option<&Owner>,
    (host, name, project, trigger): (&Shared, &str, &str, &Trigger),
    action: Action,
    approved: bool,
    caller: Caller<'_>,
) -> Result<Action, Stop> {
    match action {
        Action::Prompt { prompt, to, when } => {
            if prompt.is_empty() {
                return Err(wrong("The prompt is empty"));
            }
            let own = || {
                let session = owner?.sid.clone();
                Some(Target::Session { session })
            };
            let to = to
                .or_else(own)
                .ok_or_else(|| wrong("A prompt action needs `to` when there is no session"))?;
            match &to {
                Target::Session { session: sid } => {
                    let target = session(main, sid).await?;
                    let target = target.ok_or_else(|| super::read::missing(sid))?;
                    if target["project_id"] != project {
                        return Err(wrong(format!("Session {sid} is in another project")));
                    }
                }
                Target::Subagent {
                    subagent: name,
                    model,
                } => {
                    let owner = owner.ok_or_else(|| {
                        wrong("A prompt to a subagent needs a session to be its parent")
                    })?;
                    subagent(owner, name, model.as_ref()).await?;
                }
            }
            if let Some(when) = when.as_ref().filter(|_| !approved) {
                let about = json!({"automation":name,"trigger":trigger,"unattended":true});
                condition::check(host, owner, when, caller, about).await?;
            }
            let to = Some(to);
            Ok(Action::Prompt { prompt, to, when })
        }
        Action::Shell { command } => {
            let owner = owner.ok_or_else(|| wrong("A shell action needs a session"))?;
            if !approved {
                let about = json!({"automation":name,"trigger":trigger,"unattended":true,
                    "command":command});
                builtin::unattended(&owner.host, &owner.sid, caller, &command, Some(&about))
                    .await?;
            }
            Ok(Action::Shell { command })
        }
        Action::Code { code, args } => {
            let owner = owner.ok_or_else(|| wrong("A code action needs a session"))?;
            if !approved {
                let plan = alone::plan(host, &owner.sid, &code).await;
                let plan = plan.map_err(|unready| match unready {
                    alone::Unready::Wrong(reason) => wrong(reason),
                    alone::Unready::Missing(path) => {
                        wrong(format!("Unknown Code Mode tool: {path}"))
                    }
                    alone::Unready::Ended(failure) => failure.into(),
                })?;
                let about = json!({"automation":name,"trigger":trigger,"unattended":true});
                plan.authorize(host, &owner.sid, caller, &about).await?;
            }
            Ok(Action::Code { code, args })
        }
    }
}

/// What an update changes, applied to the automation as it is once approved.
struct Edit {
    session: Option<String>,
    name: String,
    trigger: Trigger,
    tz: String,
    /// The first time of the trigger, unless it stays and has only one.
    first: Option<i64>,
    action: Action,
    expires: Option<i64>,
    timeout: Option<String>,
    state: Option<Value>,
    /// Whether another end was given, which starts a finished one again.
    ending: Option<bool>,
    at: i64,
}

impl Edit {
    fn apply(&self, mut own: Automation) -> Automation {
        if own.trigger != self.trigger {
            own.due = self.first;
            if own.status == Status::Done {
                own.status = Status::Active;
            }
        } else if own.status == Status::Done && self.ending.is_some() && self.first.is_some() {
            own.status = Status::Active;
            own.due = self.first;
        }
        own.retry = None;
        own.session = self.session.clone();
        own.name = self.name.clone();
        own.trigger = self.trigger.clone();
        own.tz = self.tz.clone();
        if own.action.condition() != self.action.condition() {
            own.state = condition::start(&self.action, self.at);
        }
        own.action = self.action.clone();
        own.expires = self.expires;
        own.timeout = self.timeout.clone();
        own.state = self.state.clone().unwrap_or(own.state);
        own.updated = self.at;
        own
    }

    /// Whether this would end it before it runs.
    fn vain(&self, before: Option<&Automation>, after: &Automation) -> bool {
        let same = before.is_some_and(|before| before.trigger == self.trigger);
        if same && self.ending != Some(true) {
            return false;
        }
        let next = after.due.unwrap_or(self.at);
        self.expires.is_some_and(|end| next > end)
    }
}

async fn prepare(
    main: &Shared,
    owner: Option<&Owner>,
    place: Option<PathBuf>,
    changes: Changes,
    previous: Option<&Automation>,
    caller: Caller<'_>,
) -> Result<(Edit, Shared), Stop> {
    let known = previous.map(|own| PathBuf::from(&own.directory));
    let directory = known
        .or_else(|| owner.map(|owner| owner.host.feed.directory.clone()))
        .or(place)
        .or_else(std::env::home_dir)
        .ok_or_else(unavailable)?;
    let shown = directory.display();
    if !directory.is_absolute() {
        return Err(wrong(format!(
            "Directory must be an absolute path: {shown}"
        )));
    }
    if !directory.is_dir() {
        return Err(wrong(format!("Directory does not exist: {shown}")));
    }
    let host = main.at(Some(&directory)).await?;
    if !host.setup.automations {
        return Err(Stop::Disabled);
    }
    let name = changes.name.or_else(|| Some(previous?.name.clone()));
    let name = name.filter(|name| !name.is_empty());
    let name = name.ok_or_else(|| wrong("An automation needs a name"))?;
    let trigger = changes.trigger.or_else(|| Some(previous?.trigger.clone()));
    let mut trigger = trigger.ok_or_else(|| wrong("An automation needs a trigger"))?;
    let kept = previous.filter(|own| own.trigger == trigger);
    let zone = match kept {
        Some(own) => Some(own.tz.as_str()),
        None => trigger.tz().or(host.setup.timezone.as_deref()),
    };
    let (tz, zone) = schedule::zone(zone).map_err(wrong)?;
    let at = now();
    let action = changes.action.or_else(|| Some(previous?.action.clone()));
    let action = action.ok_or_else(|| wrong("An automation needs an action"))?;
    let code = matches!(action, Action::Code { .. });
    let first = match (&mut trigger, kept) {
        (Trigger::At { .. } | Trigger::Event { .. }, Some(_)) => None,
        (Trigger::At { at: text, tz }, None) => {
            let given = Trigger::At {
                at: text.clone(),
                tz: tz.clone(),
            };
            let first = first(&given, &zone, at, code)?;
            if schedule::relative(text).is_some() {
                *text = schedule::iso(first);
            }
            Some(first)
        }
        (trigger, _) => Some(first(trigger, &zone, at, code)?),
    };
    let (expires, ending) = match changes.expires {
        None => (previous.and_then(|own| own.expires), None),
        Some(Limit::Off(false)) if previous.is_some() => (None, Some(false)),
        Some(Limit::Set(text)) => {
            let end = schedule::time(&text, &zone, at);
            let end = end.ok_or_else(|| wrong(format!("Invalid time: {text}")))?;
            (Some(end), Some(true))
        }
        Some(Limit::Off(_)) => return Err(wrong("Invalid time")),
    };
    let timeout = match changes.timeout {
        None => previous.and_then(|own| own.timeout.clone()),
        Some(Limit::Off(false)) if previous.is_some() => None,
        Some(Limit::Set(text)) => Some(text),
        Some(Limit::Off(_)) => return Err(wrong("Invalid timeout")),
    };
    if let Some(timeout) = &timeout {
        if matches!(action, Action::Prompt { .. }) {
            return Err(wrong(
                "timeout is only allowed for code and shell actions; pass timeout: false when switching to prompt",
            ));
        }
        if schedule::duration(timeout).is_none() {
            return Err(wrong(format!(
                "Invalid timeout: {timeout}. Use a positive duration like \"10 minutes\", or omit for no limit."
            )));
        }
    }
    let project = previous
        .map(|own| own.project.as_str())
        .or_else(|| owner?.row["project_id"].as_str())
        .unwrap_or(&host.project);
    let approved = kept.is_some_and(|own| own.action == action);
    let about = (&host, name.as_str(), project, &trigger);
    let action = resolve(main, owner, about, action, approved, caller).await?;
    let session = owner.map(|owner| owner.sid.clone());
    let edit = Edit {
        session: session.or_else(|| previous?.session.clone()),
        name,
        trigger,
        tz,
        first,
        action,
        expires,
        timeout,
        state: changes.state,
        ending,
        at,
    };
    Ok((edit, host))
}

async fn create(main: &Shared, input: Creation, caller: Caller<'_>) -> Result<Automation, Stop> {
    let owner = owner(main, input.session.as_deref()).await?;
    if let (None, Some(sid)) = (&owner, &input.session) {
        return Err(super::read::missing(sid).into());
    }
    let prepared = prepare(
        main,
        owner.as_ref(),
        input.directory,
        input.changes,
        None,
        caller,
    );
    let (edit, host) = prepared.await?;
    let project = owner.as_ref();
    let project = project.and_then(|owner| owner.row["project_id"].as_str());
    let blank = Automation {
        id: id("aut").map_err(|_| unavailable())?,
        project: project.unwrap_or(&host.project).to_owned(),
        session: None,
        directory: host.feed.directory.to_string_lossy().into_owned(),
        name: String::new(),
        trigger: edit.trigger.clone(),
        tz: String::new(),
        action: edit.action.clone(),
        status: Status::Active,
        due: edit.first,
        retry: None,
        expires: None,
        timeout: None,
        state: condition::start(&edit.action, edit.at),
        runs: 0,
        ran: None,
        message: None,
        outcome: None,
        output: None,
        created: edit.at,
        updated: edit.at,
    };
    let own = edit.apply(blank);
    if edit.vain(None, &own) {
        return Err(wrong("The automation expires before it first runs"));
    }
    let saved = own.clone();
    main.persist(move |db| db.save_automation(&saved).map_err(|_| unavailable()))
        .await?;
    main.timers.bell.notify_one();
    Ok(own)
}

async fn update(
    main: &Shared,
    own: Automation,
    changes: Changes,
    caller: Option<(&str, &str, &Call)>,
) -> Result<Automation, Stop> {
    let owner = owner(main, own.session.as_deref()).await?;
    if let (Some(owner), Some((sid, ..))) = (&owner, caller)
        && owner.sid != sid
    {
        let action = changes.action.as_ref().unwrap_or(&own.action);
        let to = match action {
            Action::Prompt { to, .. } => to.as_ref(),
            _ => None,
        };
        let plain = matches!(action, Action::Prompt { .. });
        if !plain || matches!(to, Some(Target::Subagent { .. })) {
            return Err(wrong(format!(
                "Update this automation from its owning session ({}) to approve the action or trigger",
                owner.sid
            )));
        }
    }
    let caller = caller.map(|(_, mid, call)| (mid, call));
    let prepared = prepare(main, owner.as_ref(), None, changes, Some(&own), caller);
    let (edit, _) = prepared.await?;
    let id = own.id.clone();
    // A run can have been recorded while the user was asked.
    let changed = main.persist(move |db| {
        let Some(own) = db.automation(&id).map_err(|_| unavailable())? else {
            return Ok(Err(Stop::Missing(id)));
        };
        let next = edit.apply(own.clone());
        if edit.vain(Some(&own), &next) {
            return Ok(Err(wrong("The automation expires before it first runs")));
        }
        db.save_automation(&next).map_err(|_| unavailable())?;
        Ok(Ok(next))
    });
    let changed = changed.await??;
    main.timers.bell.notify_one();
    Ok(changed)
}

async fn pause(main: &Shared, key: &str) -> Result<Automation, Stop> {
    change(main, key, |own| own.pause(now())).await
}

async fn resume(main: &Shared, key: &str) -> Result<Automation, Stop> {
    let own = change(main, key, |own| own.resume(now())).await?;
    main.timers.bell.notify_one();
    Ok(own)
}

/// Stops one that cannot go on, and tells the conversation that created it.
async fn halt(main: &Shared, own: &Automation, reason: &str) -> Result<(), Stop> {
    let (runs, text) = (own.runs, reason.to_owned());
    let stopped = change(main, &own.id, move |own| own.fail(runs, &text, now())).await?;
    if stopped.status != Status::Paused {
        return Ok(());
    }
    let Ok(Some(owner)) = owner(main, own.session.as_deref()).await else {
        return Ok(());
    };
    let (key, name) = (&own.id, &own.name);
    let payload = json!({"text":format!("Automation \"{name}\" ({key}) paused: {reason}"),
        "description":format!("Automation \"{name}\" paused"),
        "metadata":{"automation":{"id":key,"name":name}}});
    Ok(interactive::notify(&owner.host, owner.sid, payload, true).await?)
}

/// Where a run sends its prompt, with a new conversation for a subagent.
async fn target(main: &Shared, own: &Automation, to: &Target) -> Result<Owner, Stop> {
    let (name, model) = match to {
        Target::Session { session } => {
            let found = owner(main, Some(session)).await?;
            let found =
                found.ok_or_else(|| wrong(format!("Target session {session} no longer exists")))?;
            if found.row["project_id"] != *own.project {
                return Err(wrong(format!(
                    "Target session {session} moved to another project"
                )));
            }
            return Ok(found);
        }
        Target::Subagent { subagent, model } => (subagent, model),
    };
    let creator = "The session that created this automation";
    let parent = owner(main, own.session.as_deref()).await?;
    let parent = parent.ok_or_else(|| wrong(format!("{creator} no longer exists")))?;
    if parent.row["project_id"] != *own.project {
        return Err(wrong(format!("{creator} moved to another project")));
    }
    let (agent, model) = subagent(&parent, name, model.as_ref()).await?;
    // A run that is tried again finds the conversation it had started.
    let sid = format!("{CHILD}{}_{}", &own.id["aut_".len()..], own.runs + 1);
    let row = match session(main, &sid).await? {
        Some(row) => row,
        None => {
            let title = own.name.chars().take(200).collect();
            agents::spawn(&parent.host, sid.clone(), &parent.row, &agent, title, model).await?;
            session(main, &sid).await?.ok_or_else(unavailable)?
        }
    };
    if !agents::same_family(&parent.row, &row)
        || !row["time_archived"].is_null()
        || row["agent"] != *agent.id
    {
        return Err(wrong(format!(
            "Run child {sid} has a different parent, agent, model or project"
        )));
    }
    let host = parent.host;
    Ok(Owner { sid, row, host })
}

fn label(name: &str) -> String {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let short = if name.chars().count() > 48 {
        name.chars().take(47).chain(['…']).collect()
    } else {
        name
    };
    let short = if short.is_empty() { "Unnamed" } else { &short };
    format!("Automation \"{short}\"")
}

/// Does what an automation is for. One that cannot be done any more is `Invalid`.
async fn fire(
    main: &Shared,
    own: &Automation,
    run: Run,
    started: i64,
    found: Option<condition::Found>,
) -> Result<(), Stop> {
    let late = run.due.is_some_and(|due| started - due >= LATE);
    let outcome = if late { "late" } else { "fired" };
    let (prompt, to) = match &own.action {
        Action::Prompt {
            prompt,
            to: Some(to),
            ..
        } => (prompt, to),
        Action::Prompt { .. } => return Err(wrong("The prompt has no target")),
        Action::Shell { command } => return launch(main, own, command, run, started).await,
        Action::Code { .. } => return Err(wrong("A program runs apart")),
    };
    let place = target(main, own, to).await?;
    let last = own.message.clone();
    let last = last.filter(|_| matches!(to, Target::Session { .. }));
    if let Some(last) = last
        && main
            .read(move |db| db.waits(&last).map_err(|_| unavailable()))
            .await?
    {
        // The same prompt still waits: one is enough. Its conversation may have missed it.
        interactive::poke(&place.host, &place.sid).await?;
        let skip = Note {
            outcome: "skipped",
            ..Note::default()
        };
        let settled = change(main, &own.id, move |own| {
            own.settle(&run, now(), None, skip)
        });
        return settled.await.map(|_| ());
    }
    let mid = format!("msg_{}_{}", own.id, own.runs + 1);
    let (prompt, state) = match found {
        Some(found) => (found.told(prompt), found.state),
        None => (prompt.clone(), None),
    };
    let note = Note {
        outcome,
        output: Some(sent(to, &place.sid)),
        message: Some(mid.clone()),
        state,
        ..Note::default()
    };
    let payload = message(own, &run, started, &prompt);
    interactive::deliver(&place.host, place.sid, mid, payload, true).await?;
    let settle = move |own: Automation| own.settle(&run, now(), Some(started), note);
    change(main, &own.id, settle).await.map(|_| ())
}

/// What a run tells about the prompt it sent.
fn sent(to: &Target, sid: &str) -> String {
    match to {
        Target::Session { .. } => format!("Prompted {sid}"),
        Target::Subagent { .. } => format!("Started subagent {sid}"),
    }
}

/// The message of a run.
fn message(own: &Automation, run: &Run, started: i64, prompt: &str) -> Value {
    let late = run.due.is_some_and(|due| started - due >= LATE);
    let how = if run.due.is_some() {
        "schedule"
    } else {
        "manual"
    };
    json!({"text":prompt,"description":label(&own.name),"metadata":{
        "source":"automation","automation":{"id":own.id,"name":own.name,"run":own.runs + 1,
            "dueAt":run.due.unwrap_or(started),"late":late,"trigger":how}}})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Helper {
    subagent: String,
    model: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sending {
    prompt: String,
    to: Option<Helper>,
}

/// What a program returns when it returns something.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Returned {
    #[serde(default, deserialize_with = "given")]
    state: Option<Value>,
    #[serde(default)]
    done: bool,
    send: Option<Sending>,
}

fn returned(value: Value) -> Result<Returned, String> {
    let told = |reason: &str| {
        format!("An automation must return nothing or {{ state?, done?, send? }}: {reason}")
    };
    if value.is_null() {
        return Ok(Returned::default());
    }
    let own = Returned::deserialize(value).map_err(|error| told(&error.to_string()))?;
    if let Some(send) = &own.send {
        if send.prompt.trim().is_empty() {
            return Err(told("send.prompt is empty"));
        }
        if send
            .to
            .as_ref()
            .is_some_and(|to| to.subagent.trim().is_empty())
        {
            return Err(told("send.to.subagent is empty"));
        }
    }
    Ok(own)
}

/// Runs a program and records what came of it, with what it sends.
async fn compute(main: &Shared, own: &Automation, run: Run, started: i64) -> Result<(), Stop> {
    let Action::Code { code, args } = &own.action else {
        return Err(wrong("Not a program"));
    };
    let _place = main.timers.places.acquire().await;
    let creator = "The session that authorized this automation's tools";
    let place = owner(main, own.session.as_deref()).await?;
    let place = place.ok_or_else(|| wrong(format!("{creator} no longer exists")))?;
    if place.row["project_id"] != *own.project {
        return Err(wrong(format!("{creator} moved to another project")));
    }
    let directory = PathBuf::from(&own.directory);
    if !directory.is_dir() {
        let text = format!("Directory no longer exists: {}", own.directory);
        return Err(wrong(text));
    }
    let host = main.at(Some(&directory)).await?;
    // Nothing ran, or not to its end: the time passes, and the run is not counted.
    let missed = async |outcome, reason: String| {
        let (run, note) = (run.clone(), Note::new(outcome, bounded(reason)));
        let settle = move |own: Automation| own.settle(&run, now(), None, note);
        change(main, &own.id, settle).await.map(|_| ())
    };
    let plan = match alone::plan(&host, &place.sid, code).await {
        Ok(plan) => plan,
        Err(alone::Unready::Wrong(reason)) => return missed("failed", reason).await,
        Err(alone::Unready::Missing(path)) => {
            return missed("skipped", format!("skipped: {path} unavailable")).await;
        }
        Err(alone::Unready::Ended(failure)) => return Err(failure.into()),
    };
    let mid = format!("msg_{}_{}", own.id, own.runs + 1);
    let mut input = Map::new();
    input.insert("state".into(), own.state.clone());
    input.insert("now".into(), json!(started));
    input.insert("runs".into(), json!(own.runs));
    input.insert("args".into(), args.clone().unwrap_or_default());
    let limit = own.timeout.as_deref().and_then(schedule::duration);
    let limit = limit.map(|limit| Duration::from_millis(limit.unsigned_abs()));
    let ended = plan.run(&host, &place.sid, &mid, input, limit).await?;
    let Some(ended) = ended else {
        let length = own.timeout.as_deref().unwrap_or_default();
        return missed("failed", format!("Timed out after {length}")).await;
    };
    let logs = (!ended.logs.is_empty()).then(|| ended.logs.join("\n"));
    let with = |text: String| match &logs {
        Some(logs) => format!("{text}\n{logs}"),
        None => text,
    };
    let own_end = match ended.value.and_then(returned) {
        Ok(own) => own,
        Err(reason) => return missed("failed", with(reason)).await,
    };
    let late = run.due.is_some_and(|due| started - due >= LATE);
    let mut note = Note {
        outcome: if late { "late" } else { "fired" },
        output: Some(logs.clone().map(bounded).unwrap_or_default()),
        message: None,
        state: own_end.state,
        done: own_end.done,
    };
    if let Some(send) = own_end.send {
        let to = match send.to {
            None => Target::Session {
                session: place.sid.clone(),
            },
            Some(Helper { subagent, model }) => Target::Subagent { subagent, model },
        };
        let place = target(main, own, &to).await?;
        // The name without an end is that of its calls.
        let mid = format!("{mid}_send");
        note.output = Some(bounded(with(sent(&to, &place.sid))));
        note.message = Some(mid.clone());
        let payload = message(own, &run, started, &send.prompt);
        interactive::deliver(&place.host, place.sid, mid, payload, true).await?;
    }
    let settle = move |own: Automation| own.settle(&run, now(), Some(started), note);
    change(main, &own.id, settle).await.map(|_| ())
}

/// Runs a program, or looks at a condition, beside the others. `None` when it already runs.
fn begin(main: &Shared, own: Automation, run: Run, started: i64) -> Option<JoinHandle<()>> {
    let mut programs = locked(&main.timers.programs);
    if programs.contains_key(&own.id) {
        return None;
    }
    let (id, main) = (own.id.clone(), main.clone());
    let task = tokio::spawn(async move {
        let scheduled = run.due.is_some();
        let done = if own.action.condition().is_some() {
            condition::follow(&main, &own, run, started).await
        } else {
            compute(&main, &own, run, started).await
        };
        if let Err(stop) = done
            && let Err(stop) = unfinished(&main, &own, stop, started, scheduled).await
        {
            let reason = stop.reason();
            eprintln!("ArcCode could not record how an automation ended: {reason}");
        }
        locked(&main.timers.programs).remove(&own.id);
        main.timers.bell.notify_one();
    });
    programs.insert(id, task.abort_handle());
    Some(task)
}

/// Records why a run could not be done.
async fn unfinished(
    main: &Shared,
    own: &Automation,
    stop: Stop,
    started: i64,
    scheduled: bool,
) -> Result<(), Stop> {
    match stop {
        Stop::Missing(_) => return Ok(()),
        Stop::Invalid(reason) => return halt(main, own, &reason).await,
        _ => {}
    }
    let (runs, note) = (own.runs, Note::new("failed", bounded(stop.reason())));
    let record = move |own: Automation| {
        if scheduled {
            own.defer(runs, started + AGAIN, note, started)
        } else {
            own.note(runs, note, now())
        }
    };
    change(main, &own.id, record).await.map(|_| ())
}

fn bounded(mut text: String) -> String {
    if text.len() > OUTPUT {
        text.truncate(text.floor_char_boundary(OUTPUT - '…'.len_utf8()));
        text.push('…');
    }
    text
}

/// Starts the command it was approved for. The next time does not wait for its end.
async fn launch(
    main: &Shared,
    own: &Automation,
    command: &str,
    run: Run,
    started: i64,
) -> Result<(), Stop> {
    let place = owner(main, own.session.as_deref()).await?;
    let place =
        place.ok_or_else(|| wrong("The session that authorized this command no longer exists"))?;
    let directory = PathBuf::from(&own.directory);
    if !directory.is_dir() {
        let text = format!("Directory no longer exists: {}", own.directory);
        return Err(wrong(text));
    }
    let host = main.at(Some(&directory)).await?;
    let request = builtin::unattended(&host, &place.sid, None, command, None).await?;
    let limit = own.timeout.as_deref().and_then(schedule::duration);
    let limit = limit.map(i64::unsigned_abs);
    let begun = shell::launch(&host, &place.sid, &request);
    let number = own.runs + 1;
    let note = Note {
        outcome: "fired",
        ..Note::default()
    };
    let settle = move |own: Automation| own.settle(&run, now(), Some(started), note);
    change(main, &own.id, settle).await?;
    let (id, main, length) = (own.id.clone(), main.clone(), own.timeout.clone());
    *locked(&main.timers.running).entry(id.clone()).or_default() += 1;
    let work = async move {
        let (outcome, output) = match begun {
            Err(reason) => ("failed", reason),
            Ok(run) => match shell::end(&run, limit).await {
                Some((0, text)) => ("fired", format!("Exit code: 0\n{text}")),
                Some((code, text)) if code > 0 => ("failed", format!("Exit code: {code}\n{text}")),
                Some((_, text)) => ("failed", format!("Exit code: unknown\n{text}")),
                None => {
                    let length = length.unwrap_or_default();
                    ("failed", format!("Timed out after {length}"))
                }
            },
        };
        let note = Note::new(outcome, bounded(output));
        let record = move |own: Automation| {
            // Not over the reason it stopped for.
            let paused = own.status == Status::Paused;
            own.note(number, note, now()).filter(|_| !paused)
        };
        if let Err(Stop::Ended(_)) = change(&main, &id, record).await {
            eprintln!("ArcCode could not record how an automation ended.");
        }
        let mut running = locked(&main.timers.running);
        let left = running.get(&id).copied().unwrap_or(1) - 1;
        if left == 0 {
            running.remove(&id);
        } else {
            running.insert(id, left);
        }
    };
    host.shells.accompany(work);
    Ok(())
}

async fn scheduled(main: &Shared, key: &str, from: i64) -> Result<(), Stop> {
    let _turn = main.timers.turn.lock().await;
    let own = find(main, key).await?;
    let Some(run) = own.claim(Some(from)) else {
        return Ok(());
    };
    let started = now();
    if own.clone().expire(started).is_some() {
        change(main, key, move |own| own.expire(started)).await?;
        return Ok(());
    }
    let (runs, outcome) = (own.runs, "disabled");
    if !enabled(main, Folder::new(&own.directory)).await {
        let note = Note {
            outcome,
            ..Note::default()
        };
        let wait = move |own: Automation| own.defer(runs, started + OFF, note, started);
        change(main, key, wait).await?;
        return Ok(());
    }
    if own.action.slow() {
        begin(main, own, run, started);
        return Ok(());
    }
    match fire(main, &own, run, started, None).await {
        Ok(()) => Ok(()),
        Err(stop) => unfinished(main, &own, stop, started, true).await,
    }
}

async fn manual(main: &Shared, key: &str) -> Result<Automation, Stop> {
    let turn = main.timers.turn.lock().await;
    let own = find(main, key).await?;
    if own.status != Status::Active {
        return Err(wrong("Resume the automation before running it"));
    }
    let run = own.claim(None);
    let run = run.ok_or_else(|| wrong("An event automation runs only when its event arrives"))?;
    let started = now();
    if own.action.slow() {
        let program = begin(main, own, run, started);
        drop(turn);
        let program = program.ok_or_else(|| wrong("The automation is already running"))?;
        // Deleting it stops it.
        let _ = program.await;
        return find(main, key).await;
    }
    if let Err(stop) = fire(main, &own, run, started, None).await {
        unfinished(main, &own, stop, started, false).await?;
    }
    find(main, key).await
}

/// Starts each automation when its time comes, until the service stops.
pub async fn follow(main: Shared) {
    loop {
        let from = now();
        let look = |at: i64| main.read(move |db| db.due_automations(at).map_err(|_| unavailable()));
        let Ok((due, _)) = look(from).await else {
            tokio::time::sleep(Duration::from_millis(LOOK.unsigned_abs())).await;
            continue;
        };
        for id in due {
            if let Err(stop) = scheduled(&main, &id, from).await {
                eprintln!("ArcCode could not run an automation: {}", stop.reason());
            }
        }
        let next = look(from).await.map_or(Some(from + LOOK), |(_, next)| next);
        let Some(next) = next else {
            main.timers.bell.notified().await;
            continue;
        };
        let wait = (next - now()).clamp(1, LOOK).unsigned_abs();
        // One that did not move on must not keep the service busy.
        let wait = if next <= from { 1000 } else { wait };
        tokio::select! {
            () = main.timers.bell.notified() => {}
            () = tokio::time::sleep(Duration::from_millis(wait)) => {}
        }
    }
}

fn describe(main: &Shared, own: &Automation) -> Value {
    let command = locked(&main.timers.running).contains_key(&own.id);
    own.describe(command || locked(&main.timers.programs).contains_key(&own.id))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listed {
    #[serde(rename = "sessionID")]
    session: Option<String>,
    directory: Option<PathBuf>,
}

pub async fn list(State(host): State<Shared>, Query(filter): Query<Listed>) -> Reply {
    Ok(Json(
        json!({"data":listed(&host, filter).await.map_err(Stop::answer)?}),
    ))
}

async fn listed(host: &Shared, filter: Listed) -> Result<Vec<Value>, Stop> {
    let main = main(host).await?;
    if let Some(sid) = &filter.session {
        let row = session(&main, sid).await?;
        let row = row.ok_or_else(|| super::read::missing(sid))?;
        let directory = row["directory"].as_str().unwrap_or_default();
        if !enabled(&main, Folder::new(directory)).await {
            return Err(Stop::Disabled);
        }
    }
    let mut project = None;
    if let Some(directory) = &filter.directory {
        if !directory.is_absolute() {
            let shown = directory.display();
            return Err(wrong(format!(
                "Directory must be an absolute path: {shown}"
            )));
        }
        if !enabled(&main, directory).await {
            return Err(Stop::Disabled);
        }
        if directory.is_dir() {
            project = Some(main.at(Some(directory)).await?.project.clone());
        }
    }
    let all = main.read(|db| db.automations().map_err(|_| unavailable()));
    let mut all = all.await?;
    all.retain(|own| {
        let session = filter.session.is_none() || own.session == filter.session;
        let directory = filter.directory.as_deref();
        let here = |directory| Folder::new(&own.directory) == directory;
        session
            && directory
                .is_none_or(|directory| here(directory) || project.as_ref() == Some(&own.project))
    });
    let mut off = BTreeSet::new();
    let places = all.iter().map(|own| own.directory.clone());
    for place in places.collect::<BTreeSet<_>>() {
        if !enabled(&main, Folder::new(&place)).await {
            off.insert(place);
        }
    }
    let shown = all.iter().filter(|own| !off.contains(&own.directory));
    Ok(shown.map(|own| describe(&main, own)).collect())
}

async fn shown(
    host: &Shared,
    work: impl AsyncFnOnce(&Shared) -> Result<Automation, Stop>,
) -> Reply {
    let main = main(host).await?;
    let own = work(&main).await.map_err(Stop::answer)?;
    Ok(Json(json!({"data":describe(&main, &own)})))
}

pub async fn make(State(host): State<Shared>, Json(input): Json<Creation>) -> Reply {
    shown(&host, async |main| create(main, input, None).await).await
}

pub async fn get(State(host): State<Shared>, Path(key): Path<String>) -> Reply {
    shown(&host, async |main| visible(main, &key).await).await
}

pub async fn edit(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Json(changes): Json<Changes>,
) -> Reply {
    let work = async |main: &Shared| {
        let own = visible(main, &key).await?;
        update(main, own, changes, None).await
    };
    shown(&host, work).await
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Order {
    Pause,
    Resume,
    Run,
}

pub async fn order(State(host): State<Shared>, Path((key, order)): Path<(String, Order)>) -> Reply {
    // A run must not stay half recorded because a client left.
    let work = async move {
        let work = async |main: &Shared| {
            visible(main, &key).await?;
            match order {
                Order::Pause => pause(main, &key).await,
                Order::Resume => resume(main, &key).await,
                Order::Run => manual(main, &key).await,
            }
        };
        shown(&host, work).await
    };
    tokio::spawn(work).await.map_err(|_| unavailable())?
}

async fn discard(main: &Shared, key: &str) -> Result<(), Stop> {
    visible(main, key).await?;
    let id = key.to_owned();
    let removed = main.persist(move |db| db.remove_automation(&id).map_err(|_| unavailable()));
    removed.await?;
    if let Some(program) = locked(&main.timers.programs).remove(key) {
        program.abort();
    }
    Ok(())
}

pub async fn remove(
    State(host): State<Shared>,
    Path(key): Path<String>,
) -> Result<StatusCode, Failure> {
    let main = main(&host).await?;
    discard(&main, &key).await.map_err(Stop::answer)?;
    Ok(StatusCode::NO_CONTENT)
}

const CODE: &str = r#"Code Mode JavaScript run at each time without a model, 32 KB of output at most. Call tools statically as tools.<ns>.<tool>(...) or tools["ns-name"].tool(...); each is approved once here, to run unattended. A shell command still running at its timeout is stopped and the call throws. Receives input = { state, now, runs, args } (also globals): state starts null, now is epoch ms, runs counts earlier runs. Return nothing, or { state?, done?, send? }. state is JSON kept for the next run; done: true stops for good; send: { prompt } prompts this session, and send: { prompt, to: { subagent, model? } } starts a child that does not report back. Omit send to stay quiet. A rejected send keeps neither state nor done. Example: if (runs < 2) return; return { done: true, send: { prompt: "Three checks elapsed. Review the build." } }"#;

const WHEN: &str = "Looked at without a model at each time: the prompt is sent only when there is something to do, so nothing is spent otherwise. Use it whenever the need can be checked first. pullRequest reads GitHub with the user's gh and tells which pull requests of this project were opened, or had a check fail, since the last time.";

/// The tools that let the model manage the automations of its project.
pub fn definitions() -> Vec<Value> {
    let text = |about: &str| json!({"type":"string","description":about});
    let shape = |needed: Value, fields: Value| {
        json!({"type":"object","required":needed,
        "additionalProperties":false,"properties":fields})
    };
    let kind = |name: &str| json!({"type":"string","enum":[name]});
    let tz = json!({"type":"string"});
    let trigger = json!({"description":"When it runs. tz is an IANA time zone, by default the configured one, then the computer's.","anyOf":[
        shape(json!(["type", "at"]), json!({"type":kind("at"),"at":text("\"in 20 minutes\", \"2026-10-27T09:00\" or an instant with an offset"),"tz":tz})),
        shape(json!(["type", "every"]), json!({"type":kind("every"),"every":text("Such as \"1 hour\", at least \"1 minute\", or \"15 seconds\" for code"),"tz":tz})),
        shape(json!(["type", "cron"]), json!({"type":kind("cron"),"cron":text("Such as \"0 9 * * 1-5\""),"tz":tz}))]});
    let action = json!({"description":"What it does.","anyOf":[
        shape(json!(["type", "prompt"]), json!({"type":kind("prompt"),"prompt":text("The message the target receives, with enough context to act on it without this conversation"),
            "to":shape(json!([]), json!({"session":text("An existing session, by default this one"),"subagent":text("An agent that starts in a new child session at each run"),"model":text("For the subagent: providerID/modelID")})),
            "when":{"description":WHEN,"anyOf":[
                shape(json!(["command"]), json!({"command":text("Exit code 0 sends the prompt with its output, 1 means nothing to do, anything else is a failure")})),
                shape(json!(["pullRequest"]), json!({"pullRequest":{"type":"array","items":{"type":"string","enum":["opened","failed"]}}}))]}})),
        shape(json!(["type", "shell"]), json!({"type":kind("shell"),"command":text("Runs without a model, once approved here")})),
        shape(json!(["type", "code"]), json!({"type":kind("code"),"code":text(CODE),"args":{"description":"JSON passed to every run as input.args"}}))]});
    let expires = "When it stops for good: a time, or \"in 8 hours\"";
    let timeout = "The longest a shell command or a program may run, such as \"10 minutes\"";
    let name = "A short label shown in lists";
    let or_false = |about: &str| json!({"description":format!("{about}. false removes it"),"anyOf":[{"type":"string"},{"type":"boolean","enum":[false]}]});
    let one = || shape(json!(["id"]), json!({"id":text("From automation_list")}));
    let tool = |name: &str, about: &str, parameters: Value| {
        json!({"type":"function","function":{"name":format!("{PREFIX}{name}"),
            "description":about,"parameters":parameters}})
    };
    vec![
        tool(
            "create",
            "Create an automation that runs a prompt, a shell command or a program once at a set time, on an interval or on a cron. Use it when the user asks you to schedule, remind, repeat or check back on something, instead of waiting, sleeping or polling.",
            shape(
                json!(["name", "trigger", "action"]),
                json!({"name":text(name),"trigger":trigger,
                "action":action,"expires":text(expires),"timeout":text(timeout),
                "state":{"description":"The first input.state of a program, null by default"}}),
            ),
        ),
        tool(
            "update",
            "Update an automation in place; omitted fields stay unchanged. trigger and action are as in automation_create.",
            shape(
                json!(["id"]),
                json!({"id":text("From automation_list"),"name":text(name),
                "trigger":{"type":"object"},"action":{"type":"object"},
                "expires":or_false(expires),"timeout":or_false(timeout),
                "state":{"description":"Replaces what the program kept. null resets it"}}),
            ),
        ),
        tool(
            "list",
            "List this project's automations.",
            shape(json!([]), json!({})),
        ),
        tool(
            "pause",
            "Pause an automation. It keeps its settings and does not run until resumed.",
            one(),
        ),
        tool(
            "resume",
            "Resume a paused automation. A missed one-time run happens at once; repeating ones resume at their next time.",
            one(),
        ),
        tool("delete", "Delete an automation for good.", one()),
    ]
}

pub fn named(name: &str) -> bool {
    let verb = name.strip_prefix(PREFIX);
    let verbs = ["create", "update", "list", "pause", "resume", "delete"];
    verb.is_some_and(|verb| verbs.contains(&verb))
}

#[derive(Deserialize)]
struct Named {
    id: String,
}

/// The recorded state of a call. An error ends the execution.
pub async fn execute(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Value, Failure> {
    match manage(host, sid, mid, call).await {
        Ok((text, _)) => Ok(json!({"status":"completed","input":call.input,
            "content":[{"type":"text","text":text}]})),
        Err(Stop::Ended(failure)) if failure.0 != StatusCode::NOT_FOUND => Err(failure),
        Err(stop) => Ok(skipped(&call.input, &stop.reason())),
    }
}

/// What a program gets from one of them.
pub async fn nested(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Value, String> {
    let done = manage(host, sid, mid, call).await;
    done.map(|(_, value)| value).map_err(|stop| stop.reason())
}

pub const ABOUT: &str = "Schedule recurring or one-off jobs (cron jobs, timers, reminders). Each one runs a prompt, a shell command or a program at a time, every interval or on a cron. Use these when the user asks you to schedule, remind, repeat or check back on something, instead of waiting, sleeping or polling.";

/// The same tools for programs.
pub fn items() -> Vec<Item> {
    let text = || json!({"type":"string"});
    let view = json!({"type":"object","required":["id","name","status","trigger","action","tz"],"properties":{
        "id":text(),"name":text(),"status":text(),"tz":text(),"sessionID":text(),
        "trigger":{"type":"object"},"action":{"type":"object"},"nextDueAt":text(),"expires":text(),
        "timeout":text(),"runCount":{"type":"number"},"lastRunAt":text(),"lastOutcome":text(),"lastOutput":text()}});
    let tools = definitions().into_iter().map(|tool| {
        let own = &tool["function"];
        let text = |key: &str| own[key].as_str().unwrap_or_default().to_owned();
        let id = text("name");
        let verb = id.strip_prefix(PREFIX).unwrap_or(&id).to_owned();
        let output = match verb.as_str() {
            "list" => json!({"type":"object","required":["now","automations"],
                "properties":{"now":{"type":"string"},"automations":{"type":"array","items":view}}}),
            "delete" => json!({"type":"object","required":["id","removed"],
                "properties":{"id":{"type":"string"},"removed":{"type":"boolean"}}}),
            _ => view.clone(),
        };
        Item {
            path: format!("automation.{verb}"),
            description: text("description").replace(PREFIX, "automation."),
            input: serde_json::from_str(&own["parameters"].to_string().replace(PREFIX, "automation."))
                .unwrap_or_else(|_| own["parameters"].clone()),
            output,
            id,
            pinned: false,
            order: 0,
        }
    });
    tools.collect()
}

fn input<T: for<'de> Deserialize<'de>>(call: &Call) -> Result<T, Stop> {
    // Models fill in fields they do not use.
    let mut given = call.input.clone();
    if let Some(fields) = given.as_object_mut() {
        fields.retain(|name, value| name == "state" || !value.is_null() && value != "");
    }
    T::deserialize(given).map_err(|error| wrong(format!("Invalid tool input: {error}")))
}

async fn manage(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<(String, Value), Stop> {
    if !host.setup.automations {
        return Err(Stop::Disabled);
    }
    let main = main(host).await?;
    let verb = call.name.strip_prefix(PREFIX).unwrap_or_default();
    if verb == "create" {
        let input = Creation {
            session: Some(sid.to_owned()),
            directory: None,
            changes: input(call)?,
        };
        let own = create(&main, input, Some((mid, call))).await?;
        return Ok((format!("Created: {}", summary(&own)), view(&own)));
    }
    if verb == "list" {
        let all = main.read(|db| db.automations().map_err(|_| unavailable()));
        let all = all.await?;
        let all = all.iter().filter(|own| own.project == host.project);
        let now = schedule::iso(now());
        let value = json!({"now":now,"automations":all.clone().map(view).collect::<Vec<_>>()});
        let mut lines = vec![format!("Now: {now}")];
        lines.extend(all.map(summary));
        if lines.len() == 1 {
            lines.push("No automations.".into());
        }
        return Ok((lines.join("\n"), value));
    }
    let Named { id } = input(call)?;
    let own = find(&main, &id).await?;
    if own.project != host.project {
        return Err(Stop::Missing(id));
    }
    let (done, own) = match verb {
        "update" => {
            let changes = input(call)?;
            let caller = Some((sid, mid, call));
            ("Updated", update(&main, own, changes, caller).await?)
        }
        "pause" => ("Paused", pause(&main, &id).await?),
        "resume" => ("Resumed", resume(&main, &id).await?),
        _ => {
            discard(&main, &id).await?;
            let value = json!({"id":id,"removed":true});
            return Ok((format!("Deleted automation {id}."), value));
        }
    };
    Ok((format!("{done}: {}", summary(&own)), view(&own)))
}

const TIMES: [&str; 3] = ["expires", "nextDueAt", "lastRunAt"];

/// An automation as programs read it, with times in its own zone.
fn view(own: &Automation) -> Value {
    let mut view = own.describe(false);
    if let Some(fields) = view.as_object_mut() {
        for (name, value) in fields {
            if let Some(at) = value.as_i64().filter(|_| TIMES.contains(&name.as_str())) {
                *value = json!(schedule::shown(at, &own.tz));
            }
        }
    }
    view
}

/// One line about an automation, with times in its own zone.
fn summary(own: &Automation) -> String {
    let clip = |text: &str| {
        let short = if text.chars().count() > 80 {
            text.chars().take(79).chain(['…']).collect()
        } else {
            text.to_owned()
        };
        json!(short).to_string()
    };
    let trigger = match &own.trigger {
        Trigger::At { at, .. } => format!("at {at}"),
        Trigger::Every { every, .. } => format!("every {every}"),
        Trigger::Cron { cron, .. } => format!("cron \"{cron}\""),
        Trigger::Event { server, event, .. } => format!("on {server} {event}"),
    };
    let action = match &own.action {
        Action::Prompt { prompt, to, when } => {
            let to = match to {
                None => String::new(),
                Some(Target::Session { session }) => session.clone(),
                Some(Target::Subagent { subagent, model }) => {
                    let model = model.as_ref().map(|model| format!(" on {model}"));
                    format!("subagent {subagent}{}", model.unwrap_or_default())
                }
            };
            let when = when
                .as_ref()
                .map(|when| format!("{}, ", condition::shown(when)));
            let when = when.unwrap_or_default();
            format!("{when}prompt {to}: {}", clip(prompt))
        }
        Action::Shell { command } => format!("shell: {}", clip(command)),
        Action::Code { code, .. } => {
            let line = code.lines().find(|line| !line.trim().is_empty());
            format!("code: {}", clip(line.unwrap_or_default().trim()))
        }
    };
    let time = |label: &str, at: Option<i64>| {
        at.map(|at| format!("{label} {}", schedule::shown(at, &own.tz)))
    };
    let status = json!(own.status);
    let parts = [
        Some(format!(
            "{} \"{}\": {trigger} ({})",
            own.id, own.name, own.tz
        )),
        status.as_str().map(str::to_owned),
        time("next", own.due),
        time("expires", own.expires),
        own.timeout.as_ref().map(|limit| format!("timeout {limit}")),
        Some(action),
        own.session.as_ref().map(|sid| format!("created by {sid}")),
        own.output
            .as_ref()
            .map(|text| format!("output: {}", clip(text))),
    ];
    parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
}
