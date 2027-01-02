use super::{
    Failure, Host, Reply, Shared,
    access::Wanted,
    agents::Agent,
    builtin::{Halt, approve},
    codemode,
    compaction::{self, Reason},
    extensions::Tools,
    generate, goals, inputs, invalid,
    live::{Live, Piece},
    mcp::Offer,
    permissions::Approvals,
    read,
    recall::{self, Beside},
    remote::Trouble,
    studio, titles, unavailable, usage,
};
use arccode_agent_engine::provider::Reconnect;
use arccode_agent_runtime::local::{self, Answer};
use arccode_server::{
    conversation::{self, Admission, Next, Step, id},
    resume::action,
    usage::{End, Usage},
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    sync::{Mutex, watch},
    task::AbortHandle,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub directory: PathBuf,
    #[serde(default)]
    pub extensions: Vec<PathBuf>,
    #[serde(default)]
    pub terminal: bool,
    /// Offer the built-in file and search tools to models that accept tools.
    #[serde(default)]
    pub tools: bool,
    /// Servers whose tools are offered with the built-in ones.
    #[serde(default)]
    pub mcp: super::mcp::Settings,
    /// Rules for every session, before those of the session.
    pub permissions: Option<Value>,
    /// ArcCode's access settings, for every project.
    pub control: Option<super::access::Control>,
    /// Read the configuration files, for every project. What is given here comes after them.
    pub config: Option<super::config::Launch>,
    /// What nobody can allow, in every project.
    #[serde(default)]
    pub policies: Vec<super::policies::Statement>,
    #[serde(default)]
    pub projects: Vec<super::projects::Project>,
    /// Let clients open any folder, with what this profile gives. Projects then have the names the main
    /// server gives them.
    #[serde(default)]
    pub open: bool,
}

#[derive(Default)]
pub struct StateMap {
    pub permissions: Approvals,
    running: BTreeMap<String, watch::Sender<bool>>,
    /// Sessions that must not start meanwhile.
    held: BTreeSet<String>,
    stopping: bool,
    /// Subagents that were stopped by someone who says so.
    quiet: BTreeSet<String>,
    /// Where the folders are found.
    pub main: Weak<Host>,
    /// Conversations being named.
    naming: BTreeMap<String, AbortHandle>,
    /// Goals that wait for work in the background.
    waiting: BTreeMap<String, AbortHandle>,
    /// Answers the user already has, for the next run of a session.
    answers: BTreeMap<String, String>,
    /// The questions that waited when the service was asked to stop.
    asked: BTreeMap<String, Vec<Value>>,
}

impl StateMap {
    pub fn stopping(&self) -> bool {
        self.stopping
    }

    pub fn runs(&self, sid: &str) -> bool {
        self.running.contains_key(sid)
    }

    /// Closes when the run of a session is over.
    pub fn ending(&self, sid: &str) -> Option<watch::Receiver<bool>> {
        self.running.get(sid).map(watch::Sender::subscribe)
    }

    pub fn working(&self) -> Vec<String> {
        self.running.keys().cloned().collect()
    }

    /// Gives the next run of a session its answer, in place of its model.
    pub fn answer(&mut self, sid: &str, text: Option<String>) {
        match text {
            Some(text) => self.answers.insert(sid.to_owned(), text),
            None => self.answers.remove(sid),
        };
    }

    /// Watches over a goal, instead of what did so before.
    pub fn watch(&mut self, sid: &str, task: AbortHandle) {
        self.waiting.retain(|_, task| !task.is_finished());
        if let Some(before) = self.waiting.insert(sid.to_owned(), task) {
            before.abort();
        }
    }

    /// Stops the work of a session. When `quiet`, the one it works for is not told.
    pub fn cut(&mut self, sid: &str, quiet: bool) {
        if let Some(sender) = self.running.get(sid) {
            sender.send_replace(true);
            if quiet {
                self.quiet.insert(sid.to_owned());
            }
        }
    }

    /// Stops a session and keeps it from starting again. Whether it is at rest now.
    pub fn silence(&mut self, sid: &str, quiet: bool) -> bool {
        self.cut(sid, quiet);
        self.held.insert(sid.to_owned());
        if let Some(naming) = self.naming.remove(sid) {
            naming.abort();
        }
        !self.runs(sid)
    }

    /// Keeps a session at rest, unless it is at work.
    pub fn hold(&mut self, sid: &str) -> bool {
        !self.stopping && !self.runs(sid) && self.held.insert(sid.to_owned())
    }

    pub fn holds(&self, sid: &str) -> bool {
        self.held.contains(sid)
    }

    /// Whether the folder was closed or opened again since.
    fn left(&self, host: &Shared) -> bool {
        let main = self.main.upgrade();
        main.is_some_and(|main| {
            let now = main.opened(Some(&host.feed.directory));
            now.is_some_and(|now| !Arc::ptr_eq(&now, host))
        })
    }

    pub fn free(&mut self, sid: &str) {
        self.held.remove(sid);
    }
}

pub fn busy(sid: &str) -> Failure {
    let text = format!("Session is busy: {sid}");
    let mut busy = super::failure(StatusCode::CONFLICT, "SessionBusyError", &text);
    busy.1["sessionID"] = json!(sid);
    busy
}

impl Host {
    pub fn live(&self) -> Result<&Mutex<StateMap>, Failure> {
        self.interactive.as_deref().ok_or_else(unavailable)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Location {
    directory: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    location: Option<Location>,
    #[serde(rename = "parentID")]
    parent: Option<String>,
    agent: Option<String>,
    id: Option<String>,
    model: Option<generate::Model>,
    title: Option<String>,
    metadata: Option<serde_json::Value>,
    permissions: Option<serde_json::Value>,
}

pub(super) fn key(candidate: Option<String>, prefix: &str) -> Result<String, Failure> {
    match candidate {
        None => id(prefix).map_err(|_| unavailable()),
        Some(text)
            if text.starts_with(prefix)
                && text.len() <= 128
                && text
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')) =>
        {
            Ok(text)
        }
        _ => Err(invalid()),
    }
}

pub async fn create(State(host): State<Shared>, Json(input): Json<Session>) -> Reply {
    host.live()?;
    let location = input.location.as_ref();
    let location = location.map(|location| location.directory.as_path());
    let (host, parent) = match input.parent {
        // A session of another one works where it does.
        Some(_) if location.is_some() => return Err(invalid()),
        Some(id) => {
            let host = host.owner(&id).await?;
            let row = host.read(move |db| {
                let row = db.session(&id).map_err(|_| unavailable())?;
                row.ok_or_else(|| read::missing(&id))
            });
            let row = row.await?;
            (host, Some(row))
        }
        None => (host.at(location).await?, None),
    };
    let agents = &host.setup.agents;
    let agent = match &input.agent {
        // One that is not kept only answers, whatever is asked.
        _ if host.passing() => agents.find(super::passing::AGENT),
        Some(id) => agents.find(id),
        None => agents.usual(),
    };
    let agent = agent.ok_or_else(invalid)?;
    let sid = key(input.id, "ses")?;
    let variant = input.model.as_ref().and_then(|own| own.variant.clone());
    let endpoint = match input.model {
        None => {
            // The agent's own model, when it can answer.
            let ready = super::connect::ready(&host).await?;
            let own = agent.model.as_ref().and_then(|own| {
                let same = |entry: &&Arc<generate::Endpoint>| {
                    entry.provider == own.provider && entry.id == own.model
                };
                ready.iter().find(same).cloned()
            });
            match own {
                Some(own) => own,
                None => super::connect::preferred(&host).await?,
            }
        }
        chosen => generate::select(&host, chosen)?,
    };
    let model = endpoint.named(variant.as_deref());
    let title = input.title.unwrap_or_default();
    let mut attributes = super::edits::attributes(input.metadata, input.permissions)?;
    attributes["agent"] = json!(agent.id);
    if let Some(parent) = parent {
        super::agents::inherit(&mut attributes, &parent);
    }
    let row = open(&host, sid, title, model, attributes).await?;
    Ok(Json(json!({"data":read::session_info(row)})))
}

/// The session of this name, created unless it exists. `attributes` may name its parent and agent.
pub async fn open(
    host: &Shared,
    sid: String,
    title: String,
    model: Value,
    attributes: Value,
) -> Result<Value, Failure> {
    let feed = host.feed.clone();
    let (project, path) = (host.project.clone(), host.path());
    let open = host.checkout.is_some();
    host.active().await;
    host.persist(move |db| {
        let home = conversation::Home {project:&project,directory:&feed.directory,path:path.as_deref()};
        let (row,created) = db
            .create_in_project(home,&sid, &title, &model,&attributes)
            .map_err(|_| unavailable())?;
        if !open && row["project_id"]!=project {return Err(super::failure(StatusCode::CONFLICT,"ConflictError","Session belongs to another project"))}
        if let Some(record)=created{
            let mut body=json!({"sessionID":sid,"projectID":project,"location":{"directory":feed.directory},"slug":sid,"title":title,"model":model,"agent":"build","version":env!("CARGO_PKG_VERSION")});
            if let Some(workspace)=row["workspace_id"].as_str() {body["location"]["workspaceID"]=json!(workspace);}
            if let Some(path)=&path {body["subpath"]=json!(path);}
            if let Some(fields)=attributes.as_object(){for (name,value) in fields{body[name]=value.clone();}}
            feed.committed(&sid,record,body);
        }
        Ok(row)
    })
    .await
}

pub async fn active(State(host): State<Shared>) -> Reply {
    let guard = host.live()?.lock().await;
    let map = guard
        .running
        .keys()
        .map(|sid| (sid.clone(), json!({"type":"running"})))
        .collect::<serde_json::Map<_, _>>();
    Ok(Json(json!({"data":map})))
}

/// The agent and model a client saw when it sent its message.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    agent: Option<String>,
    model: Option<SelectedModel>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectedModel {
    #[serde(rename = "modelID")]
    id: String,
    #[serde(rename = "providerID")]
    provider: String,
    variant: Option<String>,
}

impl Selection {
    fn known(&self, host: &Shared) -> bool {
        let agent = self.agent.as_ref();
        let model = self.model.as_ref().map(|own| generate::Model {
            provider: own.provider.clone(),
            id: own.id.clone(),
            variant: own.variant.clone(),
        });
        agent.is_none_or(|id| host.setup.agents.find(id).is_some())
            && model.is_none_or(|own| generate::select(host, Some(own)).is_ok())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prompt {
    metadata: Option<serde_json::Map<String, Value>>,
    resume: Option<bool>,
    id: Option<String>,
    text: String,
    delivery: Option<String>,
    #[serde(default)]
    files: Vec<super::attach::File>,
    #[serde(default)]
    agents: Vec<super::attach::Named>,
    #[serde(default)]
    skills: Vec<super::skills::Named>,
}

pub async fn prompt(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Prompt>,
) -> Reply {
    host.live()?;
    let host = host.owner(&sid).await?;
    let mid = key(input.id, "msg")?;
    let delivery = input.delivery.unwrap_or_else(|| "steer".into());
    if !matches!(delivery.as_str(), "steer" | "queue")
        || input.text.trim().is_empty() && input.files.is_empty() && input.skills.is_empty()
        || input.text.len() > 128 * 1024
    {
        return Err(invalid());
    }
    host.active().await;
    let alone = input.files.is_empty() && input.agents.is_empty() && input.skills.is_empty();
    let mark = match alone {
        true => super::recall::mark(&host, &input.text).await,
        false => None,
    };
    let mut payload = compose(&host, input.text, input.files, input.agents, input.skills).await?;
    let mut metadata = input.metadata.unwrap_or_default();
    // What the service notes itself is not for clients to say.
    metadata.retain(|name, _| !matches!(name.as_str(), "source" | "steered" | super::recall::MARK));
    // Another client may use these names for something else: only this shape is checked.
    let mut seen = metadata.clone();
    seen.retain(|name, _| matches!(name.as_str(), "agent" | "model"));
    let selection = serde_json::from_value(seen.into()).ok();
    metadata.extend(mark);
    if !metadata.is_empty() {
        payload["metadata"] = metadata.into();
    }
    let terms = Terms {
        delivery,
        selection,
        resume: input.resume.unwrap_or(true),
    };
    // Once an admission starts, losing the HTTP client must not lose the wake.
    tokio::spawn(async move {
        let mut state = host.live()?.lock().await;
        let steers = terms.resume && terms.delivery == "steer";
        let item = admit(&mut state, &host, sid.clone(), mid, payload, terms).await?;
        // Its question would keep the model from reading the message. The message is stored
        // first, so the next model call has it.
        drop(state);
        if steers {
            attend(&host, sid).await?;
        }
        Ok(Json(json!({"data":item})))
    })
    .await
    .map_err(|_| unavailable())?
}

/// Lets the model read a message now: neither its question, nor a command it waits for, nor what
/// it thinks or writes holds it. Other calls end first, as they may be changing something.
pub async fn attend(host: &Shared, sid: String) -> Result<(), Failure> {
    host.forms
        .release(&sid, super::question::NAME, super::question::REPLACED);
    let why = "The user sent a message, so the work you were waiting for moved to the background.";
    super::shell::release(host, sid.clone(), why).await?;
    let owner = sid.clone();
    let waits = host.read(move |db| db.steered(&owner).map_err(|_| unavailable()));
    // Otherwise the step under way was given the message.
    if waits.await? {
        super::live::hurry(&host.feed, &sid);
    }
    Ok(())
}

/// A prompt with what goes with it, as the message keeps them.
pub async fn compose(
    host: &Shared,
    text: String,
    files: Vec<super::attach::File>,
    agents: Vec<super::attach::Named>,
    skills: Vec<super::skills::Named>,
) -> Result<Value, Failure> {
    let mut payload = json!({"text":text});
    if !files.is_empty() {
        payload["files"] = super::attach::prepare(host, files).await?.into();
    }
    if !agents.is_empty() {
        payload["agents"] = json!(agents);
    }
    if !skills.is_empty() {
        payload["skills"] = super::skills::attach(host, skills).await?.into();
    }
    Ok(payload)
}

/// How a prompt joins its conversation.
pub struct Terms {
    pub delivery: String,
    pub selection: Option<Selection>,
    /// Without it the message waits for the next time the session works.
    pub resume: bool,
}

impl<T: Into<String>> From<T> for Terms {
    fn from(delivery: T) -> Self {
        Self {
            delivery: delivery.into(),
            selection: None,
            resume: true,
        }
    }
}

/// Records a prompt and starts the session unless it is at work.
pub async fn admit(
    state: &mut StateMap,
    host: &Shared,
    sid: String,
    mid: String,
    payload: Value,
    terms: Terms,
) -> Result<Value, Failure> {
    if state.stopping {
        return Err(unavailable());
    }
    // What it would follow may be about to go.
    if state.held.contains(&sid) {
        return Err(busy(&sid));
    }
    let owner = sid.clone();
    let Terms {
        delivery,
        selection,
        resume,
    } = terms;
    // A queued message says what it runs with: the session takes it on when its turn comes.
    let later = delivery == "queue" && selection.as_ref().is_some_and(|own| own.known(host));
    let admission = host
        .read(move |db| {
            read::require_session(db, &owner)?;
            if let Some(selected) = selection.filter(|_| !later) {
                let session = db
                    .session(&owner)
                    .map_err(|_| unavailable())?
                    .ok_or_else(invalid)?;
                let current = &session["model"];
                if selected.agent.is_some_and(|id| session["agent"] != id)
                    || selected.model.is_some_and(|model| {
                        current["id"] != model.id
                            || current["providerID"] != model.provider
                            || model.variant.is_some_and(|variant| {
                                variant != current["variant"].as_str().unwrap_or("default")
                            })
                    })
                {
                    return Err(super::failure(
                        StatusCode::CONFLICT,
                        "ConflictError",
                        "Session selection changed",
                    ));
                }
            }
            let admission = db.admit_native(&owner, &mid, payload, &delivery, resume);
            let admission = admission.map_err(|_| unavailable())?;
            let mut admission = admission.ok_or_else(|| {
                super::failure(
                    StatusCode::CONFLICT,
                    "ConflictError",
                    "Message already belongs to another session",
                )
            })?;
            super::message::restore_files(db, &mut admission.item["payload"])?;
            Ok(admission)
        })
        .await?;
    if let Some((record, body)) = admission.noted {
        host.feed.committed(&sid, record, body);
        goals::reconcile(host, &sid).await?;
    }
    if let Some(record) = admission.enqueued {
        host.feed.committed(&sid,record,json!({"sessionID":sid,"inboxID":admission.item["id"],"item":{"type":"user","payload":admission.item["payload"],"delivery":admission.item["delivery"]}}));
        if resume {
            wake(state, host, sid);
        }
    }
    Ok(admission.item)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    id: Option<String>,
    delivery: Option<String>,
}

/// Asks for a summary of the conversation, before the next model call unless it is queued.
pub async fn compact(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Request>,
) -> Reply {
    host.live()?;
    let host = host.owner(&sid).await?;
    let mid = key(input.id, "msg")?;
    let delivery = input.delivery.unwrap_or_else(|| "steer".into());
    if !matches!(delivery.as_str(), "steer" | "queue") {
        return Err(invalid());
    }
    let work = async move {
        let mut state = host.live()?.lock().await;
        if state.stopping {
            return Err(unavailable());
        }
        let item = shrink(&host, &sid, mid, delivery).await?;
        wake(&mut state, &host, sid);
        Ok(Json(json!({"data":item})))
    };
    // As for a prompt, losing the client must not lose the wake.
    tokio::spawn(work).await.map_err(|_| unavailable())?
}

/// Records that a summary is wanted.
pub async fn shrink(
    host: &Shared,
    sid: &str,
    mid: String,
    delivery: String,
) -> Result<Value, Failure> {
    let owner = sid.to_owned();
    let admission = host.read(move |db| {
        read::require_session(db, &owner)?;
        db.admit_compaction(&owner, &mid, &delivery)
            .map_err(|_| unavailable())?
            .ok_or_else(|| {
                let text = "Compaction input ID conflicts with an existing durable record";
                super::failure(StatusCode::CONFLICT, "ConflictError", text)
            })
    });
    let Admission { item, enqueued, .. } = admission.await?;
    if let Some(record) = enqueued {
        host.feed.committed(sid,record,json!({"sessionID":sid,"inboxID":item["id"],"item":{"type":"compaction","payload":{},"delivery":item["delivery"]}}));
    }
    Ok(item)
}

/// Adds a message the user did not write. The model answers it now, or with the next prompt when not
/// `resume`. When the server is stopping, now is its next start.
pub async fn notify(
    host: &Shared,
    sid: String,
    payload: Value,
    resume: bool,
) -> Result<(), Failure> {
    deliver(host, sid, key(None, "msg")?, payload, resume).await
}

/// Makes a session that is at rest look for what waits.
pub async fn poke(host: &Shared, sid: &str) -> Result<(), Failure> {
    let mut state = host.live()?.lock().await;
    let owner = sid.to_owned();
    let ready = host.persist(move |db| db.can_resume(&owner).map_err(|_| unavailable()));
    if ready.await? {
        wake(&mut state, host, sid.to_owned());
    }
    Ok(())
}

/// The same with a name for the message, which is only delivered once.
pub async fn deliver(
    host: &Shared,
    sid: String,
    mid: String,
    payload: Value,
    resume: bool,
) -> Result<(), Failure> {
    let mut state = host.live()?.lock().await;
    let owner = sid.clone();
    let admission = host
        .persist(move |db| {
            db.admit_notice(&owner, &mid, &payload, resume)
                .map_err(|_| unavailable())
        })
        .await?;
    noticed(host, &sid, admission);
    if resume && !state.stopping {
        wake(&mut state, host, sid);
    }
    Ok(())
}

pub fn noticed(host: &Shared, sid: &str, admission: Admission) {
    if let Some(record) = admission.enqueued {
        let item = admission.item;
        host.feed.committed(
            sid,
            record,
            json!({"sessionID":sid,"inboxID":item["id"],
            "item":{"type":"synthetic","payload":item["payload"],"delivery":item["delivery"]}}),
        );
    }
}

pub fn wake(state: &mut StateMap, host: &Shared, sid: String) {
    if state.running.contains_key(&sid) || state.held.contains(&sid) {
        return;
    }
    let (interrupt, receiver) = watch::channel(false);
    state.running.insert(sid.clone(), interrupt);
    host.feed.status(&sid, "busy");
    let shared = Arc::clone(host);
    tokio::spawn(async move {
        if drain(&shared, &sid, receiver).await.is_err() {
            if let Ok(lock) = shared.live() {
                let mut state = lock.lock().await;
                state.permissions.cancel(&sid);
                state.running.remove(&sid);
                shared.feed.status(&sid, "idle");
                state.stopping = true;
                for sender in state.running.values() {
                    sender.send_replace(true);
                }
            }
            eprintln!("ArcCode session storage failed. Restart before admitting prompts.");
        }
    });
}

/// Where a session works now. It stays where it was when that folder cannot be opened.
async fn placed(host: Shared, sid: &str) -> Result<Shared, Failure> {
    let main = host.live()?.lock().await.main.upgrade();
    let Some(main) = main else {
        return Ok(host);
    };
    Ok(main.owner(sid).await.unwrap_or(host))
}

async fn drain(first: &Shared, sid: &str, mut stop: watch::Receiver<bool>) -> Result<(), Failure> {
    let mut place = first.clone();
    // The steps a run has made when it goes on in another folder.
    let mut going = None;
    // How clients know this work, when it is for another session.
    let mut job = None;
    loop {
        place = placed(place, sid).await?;
        let host = &place;
        let _servers = host.mcp.as_ref().map(super::mcp::Servers::lease);
        let guidance = super::guidance::current(host, sid).await?;
        let step = {
            let mut state = host.live()?.lock().await;
            // A run that has begun is ended below, not forgotten.
            if (state.stopping || state.holds(sid)) && going.is_none() {
                state.running.remove(sid);
                host.feed.status(sid, "idle");
                return Ok(());
            }
            let owner = sid.to_owned();
            let idle = going.is_none();
            let moved =
                host.persist(move |db| db.take_move(&owner, idle).map_err(|_| unavailable()));
            let moved = moved.await?;
            if !moved.is_empty() {
                host.browsers.leave(sid);
                for (recorded, body) in moved {
                    host.feed.committed(sid, recorded, body);
                }
                continue;
            }
            if idle {
                let owner = sid.to_owned();
                let chosen =
                    host.persist(move |db| db.take_choice(&owner, None).map_err(|_| unavailable()));
                let chosen = chosen.await?;
                if !chosen.is_empty() {
                    for (recorded, body) in chosen {
                        host.feed.committed(sid, recorded, body);
                    }
                    // The guidance above was for the agent and model before.
                    continue;
                }
            }
            let owner = sid.to_owned();
            let Some(mut step) = host
                .persist(move |db| {
                    let next = if idle {
                        db.next_native(&owner, guidance.as_ref())
                    } else {
                        db.resume_native(&owner, guidance.as_ref()).map(Some)
                    };
                    next.map_err(|_| unavailable())
                })
                .await?
            else {
                state.running.remove(sid);
                host.feed.status(sid, "idle");
                return Ok(());
            };
            let fresh = !step.delivered.is_empty();
            publish(host, sid, &mut step);
            if fresh && host.tools.is_some() {
                begin_name(&mut state, host, sid, false);
            }
            if let Some(started) = step.started.take() {
                host.feed.committed(sid, started, json!({"sessionID":sid}));
                // One shown again after a restart: whatever begins now goes on without its answer.
                host.forms
                    .release(sid, super::question::NAME, super::question::REPLACED);
                job = super::jobs::of(host, sid).await?;
                if let Some(job) = &job {
                    super::jobs::tell(host, job.clone(), "running");
                }
            }
            step
        };
        let live = Live::new(&host.feed, sid);
        live.begin("", &step);
        let answer = tokio::select! {
            biased;
            _=stop.wait_for(|signal|*signal)=>None,
            reply=run(host,sid,step,going.take(),&live)=>Some(reply)
        };
        let mut told = None;
        let answer = match answer {
            Some(Ok(Ran::Elsewhere(steps))) => {
                going = Some(steps);
                continue;
            }
            Some(Ok(Ran::Told(text))) => {
                told = Some(text);
                Some(Ok(None))
            }
            Some(Ok(Ran::Done(answer))) => Some(Ok(answer.map(|answer| *answer))),
            Some(Err(failure)) => Some(Err(failure)),
            None => None,
        };
        let left = match &answer {
            Some(Ok(_)) => None,
            Some(Err(failure)) => {
                // A failed compaction has its own message.
                if !declined(failure) && failure.1["shown"] != true {
                    live.refuse(&id("msg").map_err(|_| unavailable())?);
                }
                keep(host, sid, &live, Some(cause(failure))).await?
            }
            None => {
                host.shells.settle(sid).await;
                let error = json!({"type":"aborted","message":"Step interrupted"});
                keep(host, sid, &live, Some(error)).await?
            }
        };
        let mut state = host.live()?.lock().await;
        state.permissions.cancel(sid);
        let blocked = matches!(&answer, Some(Err(Failure(StatusCode::UNAUTHORIZED, _))));
        let provider = match &answer {
            Some(Err(failure)) if failure.1["_tag"] == "ProviderRequestError" => {
                Some(cause(failure))
            }
            _ => None,
        };
        if let Some(Err(refused)) = &answer
            && !*stop.borrow()
            && !declined(refused)
        {
            let own = |name: &str| refused.1[name].as_str();
            let category = match blocked {
                true => "authentication",
                false => own("reason").unwrap_or("internal"),
            };
            host.statistics
                .failed(own("providerID").unwrap_or_default(), category);
        }
        let (outcome, text) = match answer {
            Some(Ok(answer)) if !*stop.borrow() => ("succeeded", answer),
            Some(Err(failure)) if !*stop.borrow() && !declined(&failure) => ("failed", left),
            _ => ("interrupted", left),
        };
        let body = match outcome {
            "interrupted" => {
                json!({"sessionID":sid,"reason":if state.stopping{"shutdown"}else{"user"}})
            }
            "failed" if blocked => {
                json!({"sessionID":sid,"error":{"type":"AccountVerificationError","message":"Account not verified for this session"}})
            }
            "failed" if provider.is_some() => json!({"sessionID":sid,"error":provider}),
            "failed" => {
                json!({"sessionID":sid,"error":{"type":"ExecutionError","message":"Session execution failed"}})
            }
            _ => json!({"sessionID":sid}),
        };
        let said = match &text {
            Some(answer) if outcome == "succeeded" => answer.text(),
            None if told.is_some() => told.unwrap_or_default(),
            _ => body["error"]["message"].as_str().unwrap_or_default().into(),
        };
        let quiet = state.quiet.remove(sid) && outcome == "interrupted";
        let report = match quiet {
            true => None,
            false => super::agents::report(host, &state, sid, outcome, &said).await?,
        };
        let next = match outcome {
            "failed" => Next::Held,
            "interrupted" if state.stopping => Next::Restart,
            _ => Next::Follow,
        };
        let asked = state.asked.remove(sid).filter(|_| next == Next::Restart);
        let (owner, resume) = (
            sid.to_owned(),
            report.as_ref().is_some_and(|told| told.resume),
        );
        let finished = host
            .persist(move |db| {
                let kept = db.keep_questions(&owner, &asked.unwrap_or_default());
                // The question is all it waits for, so what follows it waits too.
                let next = match kept.map_err(|_| unavailable())? {
                    true => Next::Held,
                    false => next,
                };
                db.finish_native(&owner, outcome, text, report.as_ref(), next)
                    .map_err(|_| unavailable())
            })
            .await?;
        for (record, body) in finished.noted {
            host.feed.committed(sid, record, body);
        }
        if let Some(totals) = finished.spent {
            host.feed.send("session.usage.updated", &totals);
        }
        let failed = body["error"]["message"].as_str();
        let failed = failed.unwrap_or_default().to_owned();
        host.feed.committed(sid, finished.ended, body);
        goals::ended(&mut state, host, sid, outcome, &failed).await?;
        if let Some(claude) = &host.models.claude {
            claude.finished(sid, job.is_some());
        }
        if let Some(job) = job.take() {
            let status = match outcome {
                "succeeded" => "completed",
                "failed" => "error",
                _ => "cancelled",
            };
            super::jobs::tell(host, job, status);
        }
        if let Some((root, notice)) = finished.again {
            noticed(host, &root, notice);
        }
        if let Some((parent, notice)) = finished.told {
            noticed(host, &parent, notice);
            if resume {
                wake(&mut state, host, parent);
            }
        }
        if let Some(sender) = state.running.get(sid) {
            sender.send_replace(false);
        }
    }
}

/// Names a conversation beside its work, unless that is under way. `again` replaces a name it has.
fn begin_name(state: &mut StateMap, host: &Shared, sid: &str, again: bool) {
    state.naming.retain(|_, task| !task.is_finished());
    if state.stopping || host.passing() || state.naming.contains_key(sid) {
        return;
    }
    let (host, owner) = (host.clone(), sid.to_owned());
    let task = tokio::spawn(async move {
        // The conversation goes on without a name.
        let _ = if again {
            titles::generate(&host, &owner).await
        } else {
            titles::begin(&host, &owner).await
        };
    });
    state.naming.insert(sid.into(), task.abort_handle());
}

/// Finds another name for a conversation.
pub async fn rename(host: &Shared, sid: &str) -> Result<(), Failure> {
    let owner = sid.to_owned();
    host.read(move |db| read::require_session(db, &owner))
        .await?;
    begin_name(&mut *host.live()?.lock().await, host, sid, true);
    Ok(())
}

/// Counts a call beside the conversation.
pub async fn spend(
    host: &Shared,
    sid: &str,
    source: &'static str,
    usage: Usage,
) -> Result<(), Failure> {
    let owner = sid.to_owned();
    let totals = host.persist(move |db| {
        db.record_usage(&owner, source, &usage)
            .map_err(|_| unavailable())
    });
    host.feed.send("session.usage.updated", &totals.await?);
    Ok(())
}

/// One answer beside the conversation, without tools.
pub async fn ask(
    host: &Shared,
    sid: &str,
    (endpoint, variant): (&generate::Endpoint, Option<&str>),
    agent: &Agent,
    question: &str,
) -> Result<(String, Usage), Failure> {
    let system = agent.system.as_deref().unwrap_or_default();
    // Clients with their own prompt take no other.
    let text = match &endpoint.client {
        Some(_) => format!("{system}\n\n{question}"),
        None => question.to_owned(),
    };
    let step = Step {
        agent: agent.id.clone(),
        model: endpoint.named(variant),
        messages: vec![json!({"role":"user","content":text})],
        ..Step::default()
    };
    let slot = host.models.slots.acquire().await;
    let _slot = slot.map_err(|_| unavailable())?;
    let turn = alone(host, sid, endpoint, &step, Some(agent)).await?;
    Ok((turn.answer(), turn.usage))
}

/// The same for a conversation that is not kept.
pub async fn alone(
    host: &Shared,
    sid: &str,
    endpoint: &generate::Endpoint,
    step: &Step,
    agent: Option<&Agent>,
) -> Result<Turn, Failure> {
    let tools = Tools::load(&[]).await.map_err(|_| unavailable())?;
    let none = Default::default();
    let frame = Frame {
        kind: Kind::Aside,
        size: None,
        tools: &tools,
        prompt: agent.map(|agent| agent.system.as_deref().unwrap_or_default()),
        request: agent.map_or(&none, |agent| &agent.request),
    };
    infer(host, sid, endpoint, step, &frame, |_| {}).await
}

/// Tells clients what was recorded with a step.
fn publish(host: &Shared, sid: &str, step: &mut Step) {
    for (record, body) in step.noted.drain(..) {
        host.feed.committed(sid, record, body);
    }
    if let Some(totals) = step.spent.take() {
        host.feed.send("session.usage.updated", &totals);
    }
    for (delivery, mid) in step.delivered.drain(..) {
        host.feed
            .committed(sid, delivery, json!({"sessionID":sid,"inboxID":mid}));
    }
}

/// The state of the files when a step ends, and what changed since it began.
async fn seen(host: &Shared, start: Option<&str>) -> Option<Value> {
    let folder = &host.feed.directory;
    let end = host.snapshots.capture(folder).await;
    let mut seen = json!({});
    if let Some(start) = start {
        seen["start"] = json!(start);
    }
    if let Some(end) = &end {
        seen["end"] = json!(end);
    }
    if let Some((start, end)) = start.zip(end.as_deref()) {
        match host.snapshots.files(folder, start, end).await {
            Ok(files) => seen["files"] = json!(files),
            Err(reason) => eprintln!("ArcCode could not list what a step changed: {reason}"),
        }
    }
    (seen != json!({})).then_some(seen)
}

/// What clients are told of a failure. They plan what follows a reached limit from its type.
fn cause(failure: &Failure) -> Value {
    let own = &failure.1;
    let kind = match own["reason"].as_str() {
        Some("quota_exceeded") => "provider.quota",
        Some("rate_limit") => "provider.rate-limit",
        _ => own["_tag"].as_str().unwrap_or("ExecutionError"),
    };
    let message = own["message"].as_str();
    let mut cause = json!({"type":kind,"message":message.unwrap_or("Session execution failed")});
    if own["retryAfterMs"].is_number() {
        cause["retryAfterMs"] = own["retryAfterMs"].clone();
    }
    cause
}

/// Whether the user refused something, which ends the work as if it was stopped.
fn declined(failure: &Failure) -> bool {
    [super::question::DISMISSED, "PermissionDenied"]
        .iter()
        .any(|tag| failure.1["_tag"] == *tag)
}

/// Records the calls of a step that was cut off, or returns what it had said.
async fn keep(
    host: &Shared,
    sid: &str,
    live: &Live,
    error: Option<Value>,
) -> Result<Option<conversation::Answer>, Failure> {
    live.stop("Tool execution interrupted");
    let Some(acted) = live.left() else {
        return Ok(None);
    };
    let end = End {
        snapshot: seen(host, live.start().as_deref()).await,
        steered: error.is_none(),
        error,
        ..End::default()
    };
    if !acted {
        return Ok(live.answer(end));
    }
    let Some((mid, settled)) = live.acted(None, end, false) else {
        return Ok(None);
    };
    let owner = sid.to_owned();
    let mut step = host
        .persist(move |db| {
            db.native_tools(&owner, &mid, settled, None)
                .map_err(|_| unavailable())
        })
        .await?;
    publish(host, sid, &mut step);
    Ok(None)
}

/// Records all of a step that was cut off, in a run that goes on.
async fn record(
    host: &Shared,
    sid: &str,
    live: &Live,
    error: Option<Value>,
) -> Result<(), Failure> {
    if let Some(said) = keep(host, sid, live, error).await? {
        let owner = sid.to_owned();
        let said =
            host.persist(move |db| db.answer_native(&owner, said).map_err(|_| unavailable()));
        publish(host, sid, &mut said.await?);
    }
    Ok(())
}

pub struct Call {
    pub id: String,
    pub name: String,
    pub input: Value,
}

/// Model steps for one prompt. Extensions alone keep the lower limit they were reviewed with.
const EXTENSION_STEPS: usize = 8;
const STEPS: usize = 200;

pub struct Turn {
    text: String,
    calls: Vec<Call>,
    replay: Option<Value>,
    pub usage: Usage,
}

impl Turn {
    /// The text without what the model said on its way to the answer.
    pub fn answer(&self) -> String {
        let mut text = self.whole();
        text.truncate(super::hinted::split(&text).0.len());
        text
    }

    fn whole(&self) -> String {
        let parts = self
            .replay
            .as_ref()
            .and_then(|own| own["content"].as_array());
        let Some(parts) = parts else {
            return self.text.clone();
        };
        let aside = |part: &&Value| {
            let native = part["native"].as_object().into_iter().flatten();
            native
                .into_iter()
                .any(|(_, own)| own["phase"] == "commentary")
        };
        let texts = parts
            .iter()
            .filter(|part| part["type"] == "text" && !aside(part));
        texts.filter_map(|part| part["text"].as_str()).collect()
    }

    pub fn said(text: String, calls: Vec<Call>, usage: Usage) -> Self {
        Self {
            text,
            calls,
            replay: None,
            usage,
        }
    }

    fn new(answer: Answer, usage: Usage) -> Self {
        let (text, calls) = match answer {
            Answer::Text(text) => (text, vec![]),
            Answer::Call { id, name, input } => (String::new(), vec![Call { id, name, input }]),
        };
        Self {
            text,
            calls,
            replay: None,
            usage,
        }
    }
}

enum Ran {
    /// Without an answer when the user only asked for a compaction.
    Done(Option<Box<conversation::Answer>>),
    /// With this answer, which is recorded.
    Told(String),
    /// It goes on after so many steps, in another folder or with this one opened again.
    Elsewhere(usize),
}

/// `from` is set for work that goes on.
/// The tools of the service itself.
async fn basics(host: &Shared, endpoint: &generate::Endpoint) -> Result<Vec<Value>, Failure> {
    // GPT edits with patches, the others with replacements. Both would only confuse them.
    let hidden: &[&str] = if patches(&endpoint.id) {
        &["edit", "write"]
    } else {
        &["patch"]
    };
    let own = arccode_tools::definitions().into_iter();
    let own = own.filter(|tool| {
        let name = tool["function"]["name"].as_str().unwrap_or_default();
        !hidden.contains(&name)
    });
    let mut tools = own.collect::<Vec<_>>();
    tools.push(arccode_tools::shell::definition());
    tools.push(super::question::definition());
    tools.push(super::points::definition());
    if host.setup.automations {
        tools.extend(super::automations::definitions());
    }
    tools.extend(super::peers::definitions());
    tools.push(codemode::definition());
    if !super::skills::all(host).await?.is_empty() {
        tools.push(super::skills::definition());
    }
    Ok(tools)
}

/// What the model is told before the conversation.
fn told(endpoint: &generate::Endpoint, agent: &Agent, tools: &[Value]) -> String {
    if let Some(system) = agent.system.as_ref().filter(|text| !text.is_empty()) {
        return system.clone();
    }
    let names = tools.iter();
    let names = names.filter_map(|tool| tool["function"]["name"].as_str());
    super::guidance::prompt(&endpoint.id, &names.collect::<Vec<_>>())
}

/// Adds what can change between two steps, and leaves out what the session may not use.
async fn complete(
    host: &Shared,
    sid: &str,
    tools: &mut Vec<Value>,
    builtin: bool,
) -> Result<(Offer, Option<codemode::Inventory>), Failure> {
    let offer = match (&host.mcp, builtin) {
        (Some(servers), true) => {
            let names = tools.iter();
            let names = names.filter_map(|tool| tool["function"]["name"].as_str());
            servers.offer(&names.collect::<Vec<_>>())
        }
        _ => Offer::default(),
    };
    let mut inventory = None;
    if !builtin {
        tools.extend(offer.definitions(false));
    } else {
        let access = super::access::access(host, sid).await?;
        let kinds = studio::offered(host).await?;
        if !access.closed(codemode::NAME)? {
            let own = codemode::Inventory::gather(host, &access, &offer, &kinds)?;
            inventory = Some(own);
            let direct = |tool: &Value| {
                let name = tool["function"]["name"].as_str().unwrap_or_default();
                !super::automations::named(name) && !super::peers::named(name)
            };
            tools.retain(direct);
        }
        let coded = inventory.is_some();
        if !coded {
            tools.extend(studio::definitions(&kinds));
        }
        if access.browser && !coded {
            tools.extend(super::browser::tools::definitions());
        }
        if super::websearch::offered(host).await? {
            tools.push(super::websearch::definition());
        }
        tools.extend(offer.definitions(coded));
        tools.extend(super::agents::definition(&host.setup.agents, &access)?);
        let shell = |tool: &&mut Value| tool["function"]["name"] == arccode_tools::shell::NAME;
        if let Some(shell) = tools.iter_mut().find(shell).filter(|_| access.protected()) {
            arccode_tools::shell::held(shell);
        }
        let mut kept = Vec::with_capacity(tools.len());
        for tool in tools.drain(..) {
            let name = tool["function"]["name"].as_str().unwrap_or_default();
            if !access.closed(codemode::action(name))? {
                kept.push(tool);
            }
        }
        *tools = kept;
    }
    Ok((offer, inventory))
}

/// Sends a message written for the user, at once.
pub async fn say(host: Shared, sid: String, payload: Value) -> Result<Value, Failure> {
    // Once an admission starts, losing the HTTP client must not lose the wake.
    let work = tokio::spawn(async move {
        let mid = id("msg").map_err(|_| unavailable())?;
        let mut state = host.live()?.lock().await;
        admit(&mut state, &host, sid, mid, payload, "steer".into()).await
    });
    work.await.map_err(|_| unavailable())?
}

/// The tools and the text a conversation is sent with, for a question beside it.
pub async fn kit(
    host: &Shared,
    sid: &str,
    endpoint: &generate::Endpoint,
    agent: &Agent,
) -> Result<(Tools, Option<String>), Failure> {
    let mut tools = Tools::load(&[]).await.map_err(|_| unavailable())?;
    if !endpoint.callable() || host.tools.is_none() {
        return Ok((tools, None));
    }
    tools.definitions = basics(host, endpoint).await?;
    let prompt = told(endpoint, agent, &tools.definitions);
    complete(host, sid, &mut tools.definitions, true).await?;
    Ok((tools, Some(prompt)))
}

async fn run(
    host: &Shared,
    sid: &str,
    mut step: Step,
    from: Option<usize>,
    live: &Arc<Live>,
) -> Result<Ran, Failure> {
    if step.handoff {
        return Ok(Ran::Elsewhere(from.unwrap_or_default()));
    }
    let selected = generate::select(
        host,
        Some(serde_json::from_value(step.model.clone()).map_err(|_| invalid())?),
    )?;
    // Clients with their own tool protocol must never receive local plugin definitions.
    let callable = selected.callable();
    let builtin = host.tools.as_ref().filter(|_| callable);
    let sources = if !callable {
        &[][..]
    } else {
        host.sources.as_slice()
    };
    let _workers = if sources.is_empty() {
        None
    } else {
        Some(
            host.models
                .workers
                .acquire()
                .await
                .map_err(|_| unavailable())?,
        )
    };
    let mut tools = Tools::load(sources).await.map_err(|_| unavailable())?;
    if !sources.is_empty() && !tools.has_active() {
        return Err(unavailable());
    }
    if builtin.is_some() {
        tools.definitions.extend(basics(host, &selected).await?);
    }
    let agent = host.setup.agents.find(&step.agent).ok_or_else(invalid)?;
    if builtin.is_some() && agent.id == super::remarks::AGENT {
        tools.definitions.push(super::remarks::definition());
    }
    if builtin.is_some() && agent.id == super::agents::PLAN {
        tools.definitions.push(super::plans::definition());
    }
    if builtin.is_some() && agent.id == super::tasks::AGENT {
        tools.definitions.push(super::tasks::definition());
    }
    let prompt = builtin.map(|_| told(&selected, &agent, &tools.definitions));
    let limit = if builtin.is_some() {
        STEPS
    } else {
        EXTENSION_STEPS
    };
    let own = tools.definitions.clone();
    // Whether something waits for an answer, besides a compaction.
    let mut answering = step.compaction.is_none() || from.is_some();
    // The files as the last step left them, when nothing came between.
    let mut known = None;
    let mut number = from.unwrap_or_default();
    let mut too_long = None;
    let mut given = host.live()?.lock().await.answers.remove(sid);
    // Since the last whole reply.
    let mut again = Reconnect::session();
    let mut beside = Beside::default();
    'steps: while number <= limit {
        tools.definitions.clone_from(&own);
        let (offer, inventory) =
            complete(host, sid, &mut tools.definitions, builtin.is_some()).await?;
        let frame = |size| Frame {
            kind: Kind::Answer,
            size,
            tools: &tools,
            prompt: prompt.as_deref(),
            request: &agent.request,
        };
        let mut recovered = false;
        let last = agent
            .steps
            .is_some_and(|steps| number + 1 >= steps.get() as usize);
        let (mid, turn) = loop {
            let asked = step.compaction.take();
            let settings = &host.setup.compaction;
            let plain = frame(None);
            if asked.is_some() || compaction::due(settings, &selected, &step, &plain) {
                let alone = asked.is_some() && !answering;
                let reason = match asked {
                    Some(_) => Reason::Manual,
                    None => Reason::Auto,
                };
                known = None;
                step = shorten(host, sid, &selected, &step, &plain, reason, asked).await?;
                // Nothing waits for an answer.
                if alone && step.delivered.is_empty() && step.compaction.is_none() {
                    publish(host, sid, &mut step);
                    let next = goals::further(host, sid, &selected, &plain, &mut too_long).await?;
                    let Some(next) = next else {
                        tools.close().await.map_err(|_| unavailable())?;
                        return Ok(Ran::Done(None));
                    };
                    step = next;
                    answering = step.compaction.is_none();
                }
                publish(host, sid, &mut step);
                if step.handoff {
                    tools.close().await.map_err(|_| unavailable())?;
                    return Ok(Ran::Elsewhere(number));
                }
                continue;
            }
            if let Some(reminded) = goals::remind(host, sid, &step).await? {
                step = reminded;
                continue;
            }
            answering = true;
            let size = compaction::size(&step, &plain);
            let put = match builtin {
                Some(_) => beside.put(host, sid, &mut step).await?,
                None => None,
            };
            let said = step.messages.len();
            if last {
                let text = "This is your last step: tools won't run. Reply with what you did, what's left, and what to do next.";
                step.messages.push(json!({"role":"system","content":text}));
            }
            let mid = id("msg").map_err(|_| unavailable())?;
            live.begin(&mid, &step);
            // The files only have to be known before the tools run, not before the request.
            let begun = {
                let (host, known) = (host.clone(), known.take());
                tokio::spawn(async move {
                    match known {
                        None => host.snapshots.capture(&host.feed.directory).await,
                        known => known,
                    }
                })
            };
            let turn = if let Some(text) = given.take() {
                Some(Ok(Turn::said(text, vec![], Usage::default())))
            } else {
                let answer = async {
                    let slot = host.models.slots.acquire().await;
                    let _slot = slot.map_err(|_| unavailable())?;
                    let emit = |piece| live.hear(piece);
                    infer(host, sid, &selected, &step, &frame(Some(size)), emit).await
                };
                tokio::select! {
                    biased;
                    () = live.hurried() => None,
                    turn = answer => Some(turn),
                }
            };
            step.messages.truncate(said);
            if let Some(own) = put.and_then(|at| step.messages[at].as_object_mut()) {
                own.remove(recall::KEY);
            }
            live.since(begun.await.ok().flatten());
            let Some(turn) = turn else {
                // What it said so far stays, and it goes on once it has read the message.
                record(host, sid, live, None).await?;
                step = reread(host, sid).await?;
                publish(host, sid, &mut step);
                if step.handoff {
                    tools.close().await.map_err(|_| unavailable())?;
                    return Ok(Ran::Elsewhere(number));
                }
                continue;
            };
            match turn {
                Err(failure)
                    if compaction::overflowed(&failure) && settings.auto() && !recovered =>
                {
                    recovered = true;
                    let reason = Reason::Overflow;
                    step = shorten(host, sid, &selected, &step, &plain, reason, None).await?;
                    publish(host, sid, &mut step);
                    if step.handoff {
                        tools.close().await.map_err(|_| unavailable())?;
                        return Ok(Ran::Elsewhere(number));
                    }
                }
                Err(mut failure) if failure.1["again"].is_object() => {
                    let trouble = failure.1["again"].take();
                    let next = Trouble::deserialize(trouble).ok();
                    let next = next.and_then(|trouble| trouble.wait(&mut again));
                    let Some(next) = next else {
                        return Err(failure);
                    };
                    let error = cause(&failure);
                    record(host, sid, live, Some(error.clone())).await?;
                    let (attempt, delay) = (next.attempt, u64::from(next.delay));
                    let at = conversation::now() + i64::from(next.delay);
                    live.hear(Piece::Retry { attempt, at, error });
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    step = reread(host, sid).await?;
                    publish(host, sid, &mut step);
                    if step.handoff {
                        tools.close().await.map_err(|_| unavailable())?;
                        return Ok(Ran::Elsewhere(number));
                    }
                }
                turn => {
                    let turn = turn?;
                    again = Reconnect::session();
                    break (mid, turn);
                }
            }
        };
        live.heard(&turn.text, turn.replay, turn.usage);
        // Calls of the last step are left out, or they would need a result and one more step.
        if turn.calls.is_empty() || last {
            live.stop("Not run because this was the last step");
            let end = End {
                snapshot: seen(host, live.start().as_deref()).await,
                ..End::default()
            };
            let answer = live.answer(end).ok_or_else(unavailable)?;
            if !goals::pursued(host, sid).await? {
                tools.close().await.map_err(|_| unavailable())?;
                return Ok(Ran::Done(Some(Box::new(answer))));
            }
            // The reviewer reads what was said, and the run goes on until the goal is met.
            let (owner, text) = (sid.to_owned(), answer.text());
            let said =
                host.persist(move |db| db.answer_native(&owner, answer).map_err(|_| unavailable()));
            publish(host, sid, &mut said.await?);
            let plain = frame(None);
            let next = goals::further(host, sid, &selected, &plain, &mut too_long).await?;
            let Some(next) = next else {
                tools.close().await.map_err(|_| unavailable())?;
                return Ok(Ran::Told(text));
            };
            step = next;
            publish(host, sid, &mut step);
            if step.handoff {
                tools.close().await.map_err(|_| unavailable())?;
                return Ok(Ran::Elsewhere(0));
            }
            answering = step.compaction.is_none();
            known = None;
            number = 0;
            continue 'steps;
        }
        if number == limit {
            return Err(unavailable());
        }
        // What only reads can be done again.
        let acts = |call: &&Call| !matches!(&*call.name, "read" | "glob" | "grep" | "skill");
        let acts = turn.calls.iter().filter(acts);
        let told = acts.map(|call| action(&call.name, &call.input));
        let told = told.collect::<Vec<_>>();
        if !told.is_empty() {
            let (owner, reply) = (sid.to_owned(), mid.clone());
            host.persist(move |db| db.acts(&owner, reply, told).map_err(|_| unavailable()))
                .await?;
        }
        live.called(&turn.calls);
        let kit = Kit::new(&tools, &offer, &agent.id, inventory.as_ref());
        let calls = turn.calls.iter();
        let calls =
            calls.map(async |call| (call, begin(host, sid, &mid, builtin, &kit, call).await));
        let mut calls = calls.collect::<FuturesUnordered<_>>();
        let mut stopped = None;
        while let Some((call, state)) = calls.next().await {
            match state {
                Ok(state) => live.settle(call, state),
                Err(error) => {
                    let text = match error.1["message"].as_str() {
                        Some(text) if declined(&error) => text,
                        _ => "The tool call failed",
                    };
                    let mut state = skipped(&call.input, text);
                    if declined(&error) {
                        state["error"]["type"] = json!("aborted");
                    }
                    live.settle(call, state);
                    stopped = Some(error);
                    break;
                }
            }
        }
        drop(calls);
        if stopped.is_some() {
            host.shells.settle(sid).await;
            // Every call needs a result, or the provider rejects the stored history.
            live.stop("Tool execution interrupted");
        }
        let start = live.start();
        let snapshot = seen(host, start.as_deref()).await;
        let after = snapshot.as_ref().and_then(|seen| seen["end"].as_str());
        let after = after.map(String::from);
        let parts = live.parts(&turn.calls);
        let reads = builtin.map_or(vec![], |root| {
            super::builtin::reads(root, &turn.calls, &parts)
        });
        let notice = super::guidance::after(host, sid, reads).await?;
        let guidance = super::guidance::current(host, sid).await?;
        let owner = sid.to_owned();
        // From here on the step is recorded even if it is stopped.
        let error = stopped.as_ref().map(|error| match declined(error) {
            true => json!({"type":"aborted","message":"Step interrupted"}),
            false => json!({"type":error.1["_tag"],"message":error.1["message"]}),
        });
        let end = End {
            snapshot,
            error,
            ..End::default()
        };
        let done = live.acted(notice, end, stopped.is_none());
        let (mid, settled) = done.ok_or_else(unavailable)?;
        step = host
            .persist(move |db| {
                db.native_tools(&owner, &mid, settled, guidance.as_ref())
                    .map_err(|_| unavailable())
            })
            .await?;
        publish(host, sid, &mut step);
        known = after;
        if let Some(error) = stopped {
            return Err(error);
        }
        // A compaction it was given goes first.
        let left = step.compaction.is_none() && host.live()?.lock().await.left(host);
        if step.handoff || left {
            tools.close().await.map_err(|_| unavailable())?;
            return Ok(Ran::Elsewhere(number + 1));
        }
        number += 1;
    }
    Err(unavailable())
}

/// Sums up the conversation and reads it again.
async fn shorten(
    host: &Shared,
    sid: &str,
    endpoint: &generate::Endpoint,
    step: &Step,
    frame: &Frame<'_>,
    reason: Reason,
    asked: Option<String>,
) -> Result<Step, Failure> {
    compaction::compact(host, sid, endpoint, step, frame, reason, asked).await?;
    reread(host, sid).await
}

/// The conversation as it is now.
async fn reread(host: &Shared, sid: &str) -> Result<Step, Failure> {
    let guidance = super::guidance::current(host, sid).await?;
    let owner = sid.to_owned();
    host.persist(move |db| {
        db.resume_native(&owner, guidance.as_ref())
            .map_err(|_| unavailable())
    })
    .await
}

pub fn skipped(input: &Value, reason: &str) -> Value {
    json!({"status":"error","input":input,"error":{"type":"unknown","message":reason},"content":[{"type":"text","text":reason}]})
}

/// What stands for a file the model is not shown.
pub fn refusal(item: &Value, accepted: bool) -> Option<String> {
    if let Some(text) = item["text"].as_str() {
        return Some(text.into());
    }
    if accepted {
        return None;
    }
    let kind = kind(item["mime"].as_str().unwrap_or_default());
    let name = item["name"].as_str();
    let name = name.map_or_else(|| kind.to_owned(), |name| format!("\"{name}\""));
    Some(format!(
        "ERROR: Cannot read {name} (this model does not support {kind} input). Inform the user."
    ))
}

/// As the catalog names what a model accepts.
pub fn kind(mime: &str) -> &str {
    match mime.split_once('/') {
        Some((kind @ ("image" | "audio" | "video"), _)) => kind,
        _ => "pdf",
    }
}

/// The conversation for models that only take system text at its start.
fn plain(step: &Step, prompt: Option<&str>) -> Vec<Value> {
    let start = prompt.map(|prompt| {
        let text = format!("{prompt}\n\n{}", step.guidance);
        json!({"role":"system","content":text.trim_end()})
    });
    let beside = |message: &Value| {
        let text = message[recall::KEY].as_str();
        text.map(|text| json!({"role":"user","content":text}))
    };
    let rest = step.messages.iter().flat_map(|message| {
        let own = own(message);
        beside(message).into_iter().chain([own])
    });
    start.into_iter().chain(rest).collect()
}

fn own(message: &Value) -> Value {
    if message["role"] != "system" {
        let mut own = json!({"role":message["role"],"content":message["content"]});
        for name in ["tool_calls", "tool_call_id"] {
            if !message[name].is_null() {
                own[name] = message[name].clone();
            }
        }
        // These connections carry text only.
        let media = message["media"].as_array().into_iter().flatten();
        let missing = media.map(|item| refusal(item, false).unwrap_or_default());
        let missing = missing.collect::<Vec<_>>().join("\n");
        if !missing.is_empty() {
            let text = message["content"].as_str().unwrap_or_default();
            own["content"] = format!("{text}\n\n{missing}").trim_start().into();
        }
        return own;
    }
    let text = message["content"].as_str().unwrap_or_default();
    let text = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    json!({"role":"user","content":format!("<system-update>\n{text}\n</system-update>")})
}

/// What a model call is for.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// The next step of the conversation.
    Answer,
    /// Something about the conversation that is not part of it, such as its summary.
    Branch,
    /// Something of its own.
    Aside,
}

/// What goes with the conversation in a model call.
pub struct Frame<'a> {
    pub kind: Kind,
    /// How long the conversation is, when that is known.
    pub size: Option<compaction::Size>,
    pub tools: &'a Tools,
    pub prompt: Option<&'a str>,
    /// What the agent adds.
    pub request: &'a super::config::Request,
}

pub async fn infer(
    host: &Shared,
    sid: &str,
    endpoint: &generate::Endpoint,
    step: &Step,
    frame: &Frame<'_>,
    mut emit: impl FnMut(Piece),
) -> Result<Turn, Failure> {
    let Frame { tools, prompt, .. } = *frame;
    if endpoint.claude {
        return super::claude::infer(host, sid, endpoint, step, frame, emit).await;
    }
    if let Some(client) = &endpoint.client {
        let check = client.identity().await.map_err(|_| super::denied())?;
        let signature = check.signature;
        let owner = sid.to_owned();
        let provider = endpoint.provider.clone();
        host.persist(move |db| {
            if !db
                .check_identity(&owner, &provider, &signature)
                .map_err(|_| unavailable())?
            {
                return Err(super::denied());
            }
            Ok(())
        })
        .await?;
        let text = client
            .answer(&plain(step, None), &check)
            .await
            .map_err(|_| unavailable())?;
        return Ok(Turn::new(Answer::Text(text), Usage::default()));
    }
    if let Some(remote) = &endpoint.remote {
        let access = super::connect::access(host, endpoint, remote, Some(sid)).await?;
        let (message, usage) = remote.step(endpoint, &access, step, frame, emit).await?;
        return Ok(Turn {
            text: message.text(),
            calls: message
                .tool_calls()
                .into_iter()
                .filter(|call| call.provider_executed != Some(true))
                .map(|call| Call {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    input: call.input.clone(),
                })
                .collect(),
            replay: Some(serde_json::to_value(&message).map_err(|_| unavailable())?),
            usage,
        });
    }
    let port = endpoint.port.ok_or_else(unavailable)?.get();
    if endpoint.stream {
        let say = |text: &str| emit(Piece::text(text));
        return local::stream_text(port, &endpoint.id, &plain(step, prompt), say)
            .await
            .map(|(text, used)| Turn::new(Answer::Text(text), usage::local(endpoint, &used)))
            .map_err(|_| unavailable());
    }
    local::complete(port, &endpoint.id, &plain(step, prompt), &tools.definitions)
        .await
        .map(|(answer, used)| Turn::new(answer, usage::local(endpoint, &used)))
        .map_err(|_| unavailable())
}

/// What the calls of one step can reach.
pub struct Kit<'a> {
    pub tools: &'a Tools,
    pub offer: &'a Offer,
    agent: &'a str,
    /// What programs can call, when the agent can run them.
    pub inventory: Option<&'a codemode::Inventory>,
    /// Calls run together, but two of them must not change the same file at once.
    edits: Mutex<()>,
}

/// As `packages/core/src/tool/model-policy.ts` tells.
fn patches(model: &str) -> bool {
    let id = model.to_lowercase();
    id.contains("gpt-") && !id.contains("oss") && !id.contains("gpt-4")
}

#[test]
fn only_recent_gpt_models_edit_with_patches() {
    assert!(patches("gpt-6.2-sol") && patches("openai/GPT-5"));
    for other in ["gpt-4.1", "gpt-oss-120b", "claude-opus-5-6", "gemini-3-pro"] {
        assert!(!patches(other), "{other}");
    }
}

impl<'a> Kit<'a> {
    pub fn new(
        tools: &'a Tools,
        offer: &'a Offer,
        agent: &'a str,
        inventory: Option<&'a codemode::Inventory>,
    ) -> Self {
        Self {
            tools,
            offer,
            agent,
            inventory,
            edits: Mutex::default(),
        }
    }

    /// Whether a tool is one of this service, whose inputs are checked here. Servers check their own.
    pub fn owns(&self, name: &str) -> bool {
        !self.tools.has(name) && !self.offer.has(name)
    }
}

/// The recorded state of a call as the model wrote it. What is wrong without a doubt is put right first.
async fn begin(
    host: &Shared,
    sid: &str,
    mid: &str,
    builtin: Option<&arccode_tools::Root>,
    kit: &Kit<'_>,
    call: &Call,
) -> Result<Value, Failure> {
    let Some((name, wanted, expression)) = builtin.and_then(|_| kit.wanted(&call.name)) else {
        return perform(host, sid, mid, builtin, kit, call).await;
    };
    let fixed = Call {
        id: call.id.clone(),
        name: name.to_owned(),
        input: inputs::mend(name, &call.input, wanted),
    };
    let own = kit.owns(name) && !super::skills::addressed(&fixed);
    let checked = if own {
        inputs::check(name, &fixed.input, wanted, expression.is_some())
    } else {
        Ok(())
    };
    let mut state = match checked {
        Ok(()) => perform(host, sid, mid, builtin, kit, &fixed).await?,
        Err(reason) => skipped(&call.input, &reason),
    };
    if expression.is_some() || call.name != name {
        inputs::noted(
            &mut state,
            &inputs::note(&call.name, name, expression.as_deref()),
        );
    }
    Ok(state)
}

/// The recorded state of one call. An error ends the execution.
pub async fn perform(
    host: &Shared,
    sid: &str,
    mid: &str,
    builtin: Option<&arccode_tools::Root>,
    kit: &Kit<'_>,
    call: &Call,
) -> Result<Value, Failure> {
    let Kit {
        tools,
        offer,
        agent,
        ..
    } = *kit;
    if let Some(root) = builtin {
        if call.name == codemode::NAME {
            return codemode::execute(host, sid, mid, builtin, kit, call).await;
        }
        if super::skills::addressed(call) {
            return super::skills::view(host, sid, mid, call).await;
        }
        if call.name == super::skills::NAME {
            return super::skills::execute(host, sid, mid, call).await;
        }
        if arccode_tools::NAMES.contains(&call.name.as_str()) {
            let _alone = match call.name.as_str() {
                "write" | "edit" | "patch" => Some(kit.edits.lock().await),
                _ => None,
            };
            return super::builtin::execute(host, sid, mid, root, call).await;
        }
        if call.name == super::question::NAME {
            return super::question::execute(host, sid, mid, call).await;
        }
        if call.name == super::points::NAME {
            return super::points::execute(host, sid, mid, call).await;
        }
        if call.name == super::remarks::NAME && agent == super::remarks::AGENT {
            return super::remarks::execute(host, sid, call).await;
        }
        if call.name == super::plans::NAME && agent == super::agents::PLAN {
            return super::plans::execute(host, sid, call).await;
        }
        if call.name == super::tasks::NAME && agent == super::tasks::AGENT {
            return super::tasks::execute(host, sid, call).await;
        }
        if call.name == super::websearch::NAME && kit.wanted(&call.name).is_some() {
            return super::websearch::execute(host, sid, mid, call).await;
        }
        if super::automations::named(&call.name) {
            return super::automations::execute(host, sid, mid, call).await;
        }
        if super::peers::named(&call.name) {
            return super::peers::execute(host, sid, mid, call).await;
        }
        // These come and go, so one that is not offered now is unknown.
        let offered = || kit.wanted(&call.name).is_some();
        if studio::named(&call.name) && offered() {
            return studio::execute(host, sid, mid, call).await;
        }
        if super::browser::tools::named(&call.name) && offered() {
            return super::browser::tools::execute(host, sid, mid, call).await;
        }
        if call.name == super::agents::NAME {
            return super::agents::execute(host, sid, mid, call).await;
        }
        if let Some(state) = super::mcp::execute(host, sid, mid, offer, call).await {
            return state;
        }
        // A server can take a tool away between two calls.
        if !tools.has(&call.name) {
            let reason = format!(
                "No tool named \"{}\" is currently available. Please use a tool from the available tool list.",
                call.name
            );
            return Ok(skipped(&call.input, &reason));
        }
    }
    execute(host, sid, mid, tools, agent, call).await
}

/// Ask for one decision, then run one call. Denials end the execution.
async fn execute(
    host: &Shared,
    sid: &str,
    mid: &str,
    tools: &Tools,
    agent: &str,
    call: &Call,
) -> Result<Value, Failure> {
    let Call {
        id: call_id,
        name,
        input,
    } = call;
    let wanted = Wanted {
        action: &format!("extension.{name}"),
        resources: &[input.to_string()],
        save: &[],
        metadata: &json!({"tool":name,"input":input}),
    };
    match approve(host, sid, mid, call, &wanted).await {
        Ok(()) => {}
        Err(Halt::Ended(failure)) => return Err(failure),
        Err(Halt::Refused(reason)) => return Ok(skipped(input, &reason)),
    }
    let context = json!({"sessionID":sid,"messageID":mid,"id":call_id,"agent":agent});
    let text = tools.call(name, input, context).await;
    let text = text.map_err(|_| unavailable())?;
    Ok(json!({"status":"completed","input":input,"content":[{"type":"text","text":text}]}))
}

pub async fn wait(
    State(host): State<Shared>,
    Path(sid): Path<String>,
) -> Result<StatusCode, Failure> {
    let owner = sid.clone();
    host.read(move |db| read::require_session(db, &owner))
        .await?;
    let receiver = host.live()?.lock().await.ending(&sid);
    if let Some(mut pending) = receiver {
        while pending.changed().await.is_ok() {}
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn interrupt(State(host): State<Shared>, Path(sid): Path<String>) -> Reply {
    let owner = sid.clone();
    host.read(move |db| read::require_session(db, &owner))
        .await?;
    let state = host.live()?.lock().await;
    let interrupted = state
        .running
        .get(&sid)
        .is_some_and(|sender| !sender.send_replace(true));
    Ok(Json(json!({"interrupted":interrupted})))
}

pub async fn stop(host: &Shared) {
    if let Some(lock) = &host.interactive {
        let mut state = lock.lock().await;
        state.stopping = true;
        state.asked.clear();
        for form in host.forms.all() {
            let sid = form["sessionID"].as_str().unwrap_or_default().to_owned();
            if form["metadata"]["kind"] == super::question::NAME && state.runs(&sid) {
                state.asked.entry(sid).or_default().push(form);
            }
        }
        for sender in state.running.values() {
            sender.send_replace(true);
        }
        for task in state.naming.values() {
            task.abort();
        }
    }
}

pub async fn drained(lock: &Mutex<StateMap>) {
    let pending = lock
        .lock()
        .await
        .running
        .values()
        .map(watch::Sender::subscribe)
        .collect::<Vec<_>>();
    for mut receiver in pending {
        while receiver.changed().await.is_ok() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Task, auth::Auth};
    use arccode_server::Store;

    #[tokio::test]
    async fn work_waits_for_storage_capacity() {
        let (jobs, mut queue) = tokio::sync::mpsc::channel::<Task>(1);
        let host = Host {
            auth: Arc::new(Auth::new(&"a".repeat(32))),
            phones: Arc::new(crate::phones::Phones::new(std::path::Path::new("none"))),
            statistics: Arc::new(crate::statistics::Statistics::new(std::path::Path::new(
                "none",
            ))),
            limits: Arc::new(crate::limits::Limits::new(std::path::Path::new("none"))),
            accounts: Default::default(),
            project: "global".into(),
            places: Default::default(),
            checkout: None,
            models: Arc::new(generate::Models::new(vec![], Default::default()).unwrap()),
            interactive: Some(Default::default()),
            feed: crate::events::Feed::new(Default::default()),
            forms: crate::forms::Forms::new(crate::events::Feed::new(Default::default())),
            terminals: Default::default(),
            persistent: None,
            sources: vec![],
            setup: Default::default(),
            tools: None,
            mcp: None,
            access: Default::default(),
            timers: Default::default(),
            works: Default::default(),
            searches: Default::default(),
            library: Default::default(),
            browsers: Default::default(),
            shells: Default::default(),
            snapshots: Default::default(),
            names: Default::default(),
            plugins: Default::default(),
            epoch: String::new(),
            reach: crate::reach::Reach::new((std::net::Ipv4Addr::LOCALHOST, 0).into()),
            surroundings: Default::default(),
            jobs,
        };
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::interactive(
            &dir.path().join("interactive.sqlite"),
            dir.path(),
            dir.path(),
        )
        .unwrap();
        let permit = host.jobs.reserve().await.unwrap();
        {
            let read = host.read(|_| Ok(()));
            tokio::pin!(read);
            assert!(futures_util::poll!(&mut read).is_pending());
        }
        let write = host.persist(|db| {
            db.create_native("ses_a", "", &json!({"id":"local","providerID":"local"}))
                .map_err(|_| unavailable())
        });
        tokio::pin!(write);
        assert!(futures_util::poll!(&mut write).is_pending());
        drop(permit);
        let (saved, ()) = tokio::join!(write, async {
            queue.recv().await.unwrap()(&mut store);
        });
        assert!(saved.is_ok());
        assert!(store.session("ses_a").unwrap().is_some());
    }
}
