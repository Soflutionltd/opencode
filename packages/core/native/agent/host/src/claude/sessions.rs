//! One run of Claude Code per conversation. It waits between the steps while ArcCode runs the tools,
//! and is only told what it does not know yet.
use super::{
    Claude, METHOD, keep, kept, lock, models,
    process::{self, Options, Origin, PREFIX, Process, System, short},
    sync::{self, Decision, Outcome, Part, Record, Returned, Said},
};
use crate::{
    Failure, Shared,
    generate::Endpoint,
    interactive::{Call, Frame, Kind, Turn},
    live::{Kind as Block, Piece},
    remote::Trouble,
    unavailable, usage,
};
use arccode_agent_engine::provider::Reconnect;
use arccode_server::{
    conversation::{Step, now},
    usage::Usage,
};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::AbortHandle,
};

/// How long a program that nobody writes to is kept, and one that worked for another conversation.
const IDLE: Duration = Duration::from_secs(5 * 60);
const DONE: Duration = Duration::from_secs(30);
const START: Duration = Duration::from_secs(60);
/// How the program says that it could not reach Anthropic, which passes with time.
const UNREACHED: [&str; 11] = [
    "Connection refused",
    "Can't reach the API server",
    "Connection lost",
    "ECONNREFUSED",
    "ECONNRESET",
    "ENOTFOUND",
    "EAI_AGAIN",
    "ETIMEDOUT",
    "ENETUNREACH",
    "ENETDOWN",
    "EHOSTUNREACH",
];
const RESUME: &str = "The connection to the model was lost and is back. Answer the message before this one, or continue exactly where you stopped.";
const RUNTIME: &str = "<runtime_info>You are running in ArcCode through the Claude Code harness. Mention this only when asked.</runtime_info>";
/// Claude Code tells the model these itself.
pub const OWN: [&str; 2] = ["core/date", "core/environment"];

#[derive(Default)]
pub struct Session {
    entry: tokio::sync::Mutex<Entry>,
    /// How many times its work ended.
    runs: AtomicU64,
}

#[derive(Default)]
struct Entry {
    live: Option<Live>,
    record: Option<Record>,
    idle: Option<AbortHandle>,
}

struct Live {
    process: Process,
    model: String,
    effort: Option<String>,
    /// What only a new run can change.
    launch: String,
    /// The calls it waits for.
    waiting: Option<Vec<String>>,
    run: u64,
}

struct Request {
    kind: Kind,
    sid: String,
    directory: PathBuf,
    model: String,
    effort: Option<String>,
    system: System,
    tools: Vec<Value>,
    messages: Vec<sync::Message>,
    /// What is told with a new prompt only.
    beside: Option<String>,
    /// Neither the program nor the service keeps anything of a chat that is not kept.
    passing: bool,
}

struct Refusal {
    reason: &'static str,
    message: String,
    /// When the plan can be used again, in milliseconds from now.
    after: Option<i64>,
}

impl From<String> for Refusal {
    fn from(message: String) -> Self {
        Self {
            reason: "provider",
            message,
            after: None,
        }
    }
}

struct Answer {
    text: String,
    calls: Vec<Call>,
    /// Without its price.
    usage: Usage,
}

/// What it goes on from, and what is known of that.
struct Plan {
    origin: Origin,
    /// The first message it lacks.
    start: usize,
    base: Option<Record>,
    /// The results it waits for.
    going: Option<Returned>,
}

impl Plan {
    fn fresh() -> Self {
        Self {
            origin: Origin::New,
            start: 0,
            base: None,
            going: None,
        }
    }

    /// A copy of a conversation as far as both are the same.
    fn copy(messages: &[sync::Message], known: Option<Record>) -> Self {
        let found =
            known.and_then(|known| Some((sync::boundary(messages, &known)?, known.session)));
        let Some((found, session)) = found else {
            return Self::fresh();
        };
        Self {
            origin: Origin::Copy {
                session,
                message: found.message,
            },
            start: found.start,
            base: Some(Record {
                session: String::new(),
                history: Some(found.history),
                interrupted: false,
            }),
            going: None,
        }
    }
}

impl Entry {
    async fn halt(&mut self) {
        if let Some(live) = self.live.take() {
            live.process.stop().await;
        }
    }

    fn rest(&mut self, session: &Arc<Session>, delay: Duration) {
        if let Some(idle) = self.idle.take() {
            idle.abort();
        }
        let session = session.clone();
        let task = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            session.entry.lock().await.halt().await;
        });
        self.idle = Some(task.abort_handle());
    }
}

pub async fn infer(
    host: &Shared,
    sid: &str,
    endpoint: &Endpoint,
    step: &Step,
    frame: &Frame<'_>,
    mut emit: impl FnMut(Piece),
) -> Result<Turn, Failure> {
    let claude = host.models.claude.clone().ok_or_else(unavailable)?;
    let refuse = |refusal: Refusal| {
        let mut body = json!({"_tag":"ProviderRequestError","providerID":endpoint.provider,"reason":refusal.reason,"message":refusal.message});
        if let Some(after) = refusal.after {
            body["retryAfterMs"] = json!(after);
        }
        Failure(StatusCode::BAD_GATEWAY, body)
    };
    if frame.kind != Kind::Aside && !connected(host).await? {
        let message = "Connect Anthropic first".to_owned();
        return Err(refuse(Refusal {
            reason: "authentication",
            ..message.into()
        }));
    }
    let system = match frame.kind {
        Kind::Aside => System::Alone(frame.prompt.unwrap_or_default().into()),
        _ => {
            let mut parts = vec![RUNTIME.to_owned()];
            let agent = host.setup.agents.find(&step.agent);
            let role = agent.as_ref().and_then(|agent| agent.system.as_deref());
            if let Some(role) = role.filter(|role| !role.is_empty()) {
                parts.push(format!("# Agent role (from ArcCode)\n{role}"));
            }
            let told = step.sources.iter();
            let told = told.filter(|(key, _)| !OWN.contains(&&**key));
            parts.extend(told.map(|(_, text)| text.clone()));
            System::After(parts.join("\n\n"))
        }
    };
    let effort = step.model["variant"].as_str();
    let effort = effort.filter(|own| endpoint.variant(own).is_some());
    let request = Request {
        kind: frame.kind,
        sid: sid.into(),
        directory: host.feed.directory.clone(),
        model: endpoint.id.clone(),
        effort: effort.map(str::to_owned),
        system,
        tools: match frame.kind {
            Kind::Aside => vec![],
            _ => frame.tools.definitions.clone(),
        },
        messages: sync::messages(step),
        passing: host.passing(),
        beside: step
            .messages
            .iter()
            .find_map(|own| own[crate::recall::KEY].as_str())
            .map(str::to_owned),
    };
    let (say, mut said) = mpsc::unbounded_channel::<Piece>();
    let (_asking, open) = oneshot::channel::<()>();
    let asker = Asker { say, open };
    let work = {
        let host = host.clone();
        async move { claude.answer(&host, request, asker).await }
    };
    let work = host.accounts.finish(work);
    tokio::pin!(work);
    let answer = loop {
        tokio::select! {
            biased;
            Some(piece) = said.recv() => emit(piece),
            answer = &mut work => break answer?,
        }
    };
    let answer = answer.map_err(refuse)?;
    let usage = usage::counted(endpoint, answer.usage);
    Ok(Turn::said(answer.text, answer.calls, usage))
}

/// Whether the user chose to use the program's account.
pub async fn connected(host: &Shared) -> Result<bool, Failure> {
    let saved = host.read(|db| db.credentials().map_err(|_| unavailable()));
    let own = saved.await?;
    let own = own.iter().rfind(|item| item.integration == super::ID);
    let policies = &host.setup.policies;
    Ok(own.is_some_and(|item| {
        item.value["methodID"] == METHOD && !policies.integration(super::ID, Some(&item.value))
    }))
}

/// Whoever waits for an answer.
struct Asker {
    say: mpsc::UnboundedSender<Piece>,
    /// Closed when it goes away. The program is then stopped and what it did recorded.
    open: oneshot::Receiver<()>,
}

impl Asker {
    async fn left(&mut self) {
        let _ = (&mut self.open).await;
    }

    fn gone(&mut self) -> bool {
        matches!(
            self.open.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        )
    }
}

fn stopped() -> Refusal {
    "Claude Code was interrupted".to_owned().into()
}

impl Claude {
    fn session(&self, sid: &str) -> Arc<Session> {
        lock(&self.sessions).entry(sid.into()).or_default().clone()
    }

    async fn answer(
        self: &Arc<Self>,
        host: &Shared,
        request: Request,
        mut asker: Asker,
    ) -> Result<Answer, Refusal> {
        if request.kind != Kind::Answer {
            // Nothing of it is kept, so the program can just be ended.
            let mut entry = Entry::default();
            let plan = match request.kind {
                Kind::Branch => {
                    let known = self.saved(host, &request.sid).await?;
                    Plan::copy(&request.messages, known)
                }
                _ => Plan::fresh(),
            };
            return self
                .turn(host, &mut entry, 0, &request, plan, &mut asker)
                .await;
        }
        let session = self.session(&request.sid);
        let mut entry = tokio::select! {
            biased;
            () = asker.left() => return Err(stopped()),
            entry = session.entry.lock() => entry,
        };
        if let Some(idle) = entry.idle.take() {
            idle.abort();
        }
        let run = session.runs.load(Ordering::Relaxed);
        let plan = self.plan(host, &mut entry, run, &request).await?;
        let answer = self
            .turn(host, &mut entry, run, &request, plan, &mut asker)
            .await;
        // One that waits for results is at work, however long they take.
        if entry
            .live
            .as_ref()
            .is_some_and(|live| live.waiting.is_none())
        {
            entry.rest(&session, IDLE);
        }
        answer
    }

    async fn saved(&self, host: &Shared, sid: &str) -> Result<Option<Record>, Refusal> {
        let saved = kept(host, self.key(sid)).await;
        let saved = saved.map_err(|_| "Storage unavailable".to_owned())?;
        Ok(saved.and_then(|text| serde_json::from_str(&text).ok()))
    }

    async fn plan(
        &self,
        host: &Shared,
        entry: &mut Entry,
        run: u64,
        request: &Request,
    ) -> Result<Plan, Refusal> {
        let messages = &request.messages;
        let launch = request.launch();
        if let Some(live) = &mut entry.live {
            // Stopping one that waits would make it record its calls as refused by the user.
            let parked =
                live.waiting.is_some() && live.process.running && !request.tools.is_empty();
            if live.process.over() || live.launch != launch && !parked {
                entry.halt().await;
            }
        }
        if request.passing {
            // Only the run at work knows it.
            if entry.live.is_none() {
                entry.record = None;
            }
        } else if entry.record.is_none() {
            entry.record = self.saved(host, &request.sid).await?;
        }
        let mut plan = match sync::decide(messages, entry.record.as_ref()) {
            Decision::From(start) => Plan {
                origin: match &entry.record {
                    Some(record) => Origin::Resume(record.session.clone()),
                    None => Origin::New,
                },
                start,
                base: entry.record.clone(),
                going: None,
            },
            Decision::Changed => {
                entry.halt().await;
                let known = entry.record.take();
                Plan::copy(messages, known.filter(|_| !request.passing))
            }
            Decision::Fresh => {
                entry.halt().await;
                let source = match entry.record.take() {
                    Some(_) => None,
                    None if request.passing => None,
                    None => source(host, &request.sid).await?,
                };
                match source {
                    Some(source) => Plan::copy(messages, self.saved(host, &source).await?),
                    None => Plan::fresh(),
                }
            }
        };
        let Some(live) = entry.live.as_mut().filter(|live| live.process.running) else {
            return Ok(plan);
        };
        let Some(waiting) = &live.waiting else {
            return Ok(plan);
        };
        let found = sync::returned(messages, plan.start);
        if !waiting.iter().all(|call| found.results.contains_key(call)) {
            entry.halt().await;
            entry.record = None;
            return Ok(Plan::fresh());
        }
        if !found.aborted && live.run == run {
            plan.going = Some(found);
            return Ok(plan);
        }
        // What is asked now is another turn, not a remark about the one that was cut off.
        live.waiting = None;
        if live.launch != launch || live.process.interrupt().await.is_err() {
            entry.halt().await;
        }
        Ok(plan)
    }

    /// A run of the program that is ready for this request.
    async fn open(
        self: &Arc<Self>,
        host: &Shared,
        entry: &mut Entry,
        request: &Request,
        origin: &Origin,
    ) -> Result<(), Refusal> {
        if entry.live.is_none() {
            let executable = self.executable().inspect_err(|problem| {
                self.report(Some(problem.clone()));
            })?;
            let options = Options {
                executable: &executable,
                env: &self.launch.env,
                directory: &request.directory,
                model: &request.model,
                effort: request.effort.as_deref(),
                tools: &request.tools,
                kept: request.kind == Kind::Answer && !request.passing,
                origin: origin.clone(),
            };
            let opening = self.initialize(&options, &request.system);
            let (process, ready) = tokio::time::timeout(START, opening)
                .await
                .map_err(|_| "Claude Code did not start within 60 seconds".to_owned())??;
            // Its own error would not say how to sign in.
            let problem = models::outdated(&ready).or_else(|| self.signed_out(&ready));
            self.report(problem.clone());
            if let Some(message) = problem {
                return Err(Refusal {
                    reason: "authentication",
                    ..message.into()
                });
            }
            self.adopt(host, &ready, &BTreeMap::new()).await;
            self.measure(host);
            entry.live = Some(Live {
                process,
                model: request.model.clone(),
                effort: request.effort.clone(),
                launch: request.launch(),
                waiting: None,
                run: 0,
            });
        }
        let Some(live) = &mut entry.live else {
            return Err(stopped());
        };
        if live.model != request.model {
            let set = json!({"subtype":"set_model","model":request.model});
            live.process.control(set).await?;
            live.model.clone_from(&request.model);
        }
        if live.effort != request.effort {
            let set =
                json!({"subtype":"apply_flag_settings","settings":{"effortLevel":request.effort}});
            live.process.control(set).await?;
            live.effort.clone_from(&request.effort);
        }
        Ok(())
    }

    async fn turn(
        self: &Arc<Self>,
        host: &Shared,
        entry: &mut Entry,
        run: u64,
        request: &Request,
        mut plan: Plan,
        asker: &mut Asker,
    ) -> Result<Answer, Refusal> {
        let opened = tokio::select! {
            biased;
            () = asker.left() => Err(stopped()),
            opened = self.open(host, entry, request, &plan.origin) => opened,
        };
        if let Err(refusal) = opened {
            // The program forgets old conversations, and its user can delete them.
            let lost = plan.origin != Origin::New
                && entry.live.is_none()
                && ["No conversation found", "No message found"]
                    .iter()
                    .any(|text| refusal.message.contains(text));
            if !lost {
                entry.halt().await;
                return Err(refusal);
            }
            entry.record = None;
            plan = Plan::fresh();
            let opened = tokio::select! {
                biased;
                () = asker.left() => Err(stopped()),
                opened = self.open(host, entry, request, &plan.origin) => opened,
            };
            if let Err(refusal) = opened {
                entry.halt().await;
                return Err(refusal);
            }
        }
        let Some(live) = &mut entry.live else {
            return Err(stopped());
        };
        live.run = run;
        let from = plan.going.as_ref().map_or(plan.start, |going| going.end);
        let mut content = match request.kind {
            Kind::Aside => sync::content(&request.messages),
            _ => sync::missed(&request.messages[from..]),
        };
        if content.is_empty() && plan.going.is_none() {
            // It answered everything, but its answer was lost.
            content.push(json!({"type":"text","text":"Continue."}));
        }
        // Not part of what is compared later: it is only true now.
        if let Some(text) = &request.beside
            && plan.going.is_none()
        {
            content.insert(0, json!({"type":"text","text":text}));
        }
        let mut heard = Heard::new(&request.tools);
        if !content.is_empty() {
            let uuid = process::uuid()?;
            live.process.say(content, &uuid);
            heard.said.prompt = Some(uuid);
        }
        live.waiting = None;
        for (call, outcome) in plan
            .going
            .take()
            .map(|going| going.results)
            .unwrap_or_default()
        {
            live.process.give(&call, outcome);
        }
        let mut again = Reconnect::session();
        let ended = loop {
            let message = tokio::select! {
                biased;
                () = asker.left() => break Err(stopped()),
                message = live.process.next() => message,
            };
            let step = message.map_err(Refusal::from);
            let step = step.and_then(|message| heard.hear(&message, &live.process, &asker.say));
            match step {
                Ok(false) => {}
                Ok(true) => break Ok(()),
                // The program has the question and what it said so far: it only has to go on.
                Err(refusal) if refusal.reason == "network" && !live.process.over() => {
                    let Some(next) = Trouble::offline().wait(&mut again) else {
                        break Err(refusal);
                    };
                    let _ = asker.say.send(Piece::Retry {
                        attempt: next.attempt,
                        at: now() + i64::from(next.delay),
                        error: json!({"type":"ProviderRequestError","message":refusal.message}),
                    });
                    tokio::select! {
                        biased;
                        () = asker.left() => break Err(stopped()),
                        () = tokio::time::sleep(Duration::from_millis(next.delay.into())) => {}
                    }
                    heard.code = None;
                    let text = json!({"type":"text","text":RESUME});
                    live.process.say(vec![text], &process::uuid()?);
                }
                Err(refusal) => break Err(refusal),
            }
        };
        let interrupted = asker.gone() && ended.is_err();
        let waits = ended.is_ok() && !heard.calls.is_empty();
        if waits {
            live.waiting = Some(heard.calls.iter().map(|call| call.id.clone()).collect());
        }
        let mut broken = false;
        if !waits && live.process.running {
            // Whatever ended the step, the next one needs the program at rest.
            broken = live.process.interrupt().await.is_err();
        }
        if request.kind == Kind::Answer {
            let known = live.process.persisted;
            if known {
                if ended.is_ok() {
                    heard.finish();
                }
                let told = ended.is_ok() || interrupted;
                let base = plan.base.as_ref();
                let record = Record {
                    session: live.process.session.clone(),
                    history: told.then(|| sync::checkpoints(&request.messages, base, &heard.said)),
                    interrupted,
                };
                let text = serde_json::to_string(&record).map_err(|error| error.to_string())?;
                entry.record = Some(record);
                if !request.passing {
                    let saved = keep(host, self.key(&request.sid), text).await;
                    saved.map_err(|_| "Storage unavailable".to_owned())?;
                }
            }
            if broken || !known {
                entry.halt().await;
            }
        }
        ended?;
        Ok(Answer {
            usage: heard.usage(),
            text: heard.text,
            calls: heard.calls,
        })
    }

    /// The work of a conversation ended: nothing will answer the calls its program waits for.
    pub fn finished(&self, sid: &str, aside: bool) {
        let Some(session) = lock(&self.sessions).get(sid).cloned() else {
            return;
        };
        let run = session.runs.fetch_add(1, Ordering::Relaxed) + 1;
        tokio::spawn(async move {
            let mut entry = session.entry.lock().await;
            let live = entry.live.as_ref().filter(|live| live.run < run);
            if live.is_some_and(|live| aside || live.waiting.is_some()) {
                entry.rest(&session, if aside { DONE } else { IDLE });
            }
        });
    }

    /// Ends the program of a conversation that is about to go.
    pub async fn remove(&self, sid: &str) {
        let session = lock(&self.sessions).remove(sid);
        if let Some(session) = session {
            session.close().await;
        }
    }

    pub async fn stop(&self) {
        let sessions = std::mem::take(&mut *lock(&self.sessions));
        futures_util::future::join_all(sessions.values().map(|session| session.close())).await;
    }
}

impl Session {
    async fn close(&self) {
        let mut entry = self.entry.lock().await;
        if let Some(idle) = entry.idle.take() {
            idle.abort();
        }
        entry.halt().await;
    }
}

impl Request {
    fn launch(&self) -> String {
        let (System::After(system) | System::Alone(system)) = &self.system;
        json!([self.directory, system, self.tools]).to_string()
    }
}

/// The conversation this one was copied from.
async fn source(host: &Shared, sid: &str) -> Result<Option<String>, Refusal> {
    let owner = sid.to_owned();
    let row = host.persist(move |db| db.session(&owner).map_err(|_| unavailable()));
    let row = row.await.map_err(|_| "Storage unavailable".to_owned())?;
    Ok(row.and_then(|row| row["fork_session_id"].as_str().map(str::to_owned)))
}

/// What the program says in one step.
struct Heard<'a> {
    /// By the name the program knows them by.
    tools: BTreeMap<String, &'a str>,
    text: String,
    calls: Vec<Call>,
    said: Said,
    seen: BTreeSet<String>,
    streamed: BTreeSet<String>,
    /// The message being written, and the call in it.
    current: String,
    writing: Option<String>,
    counts: Vec<(String, Usage)>,
    /// Why it was refused, and the limit it met.
    code: Option<String>,
    limit: Option<Value>,
}

impl<'a> Heard<'a> {
    fn new(tools: &'a [Value]) -> Self {
        let names = tools.iter();
        let names = names.filter_map(|tool| tool["function"]["name"].as_str());
        Self {
            tools: names.map(|name| (short(name), name)).collect(),
            text: String::new(),
            calls: vec![],
            said: Said::default(),
            seen: BTreeSet::new(),
            streamed: BTreeSet::new(),
            current: String::new(),
            writing: None,
            counts: vec![],
            code: None,
            limit: None,
        }
    }

    /// Whether the step ends with this message: it waits for tools, or is done.
    fn hear(
        &mut self,
        message: &Value,
        process: &Process,
        say: &mpsc::UnboundedSender<Piece>,
    ) -> Result<bool, Refusal> {
        let own = message["parent_tool_use_id"].is_null();
        match message["type"].as_str() {
            Some("system") if message["subtype"] == "init" && !self.tools.is_empty() => {
                let mut servers = message["mcp_servers"].as_array().into_iter().flatten();
                if !servers.any(|own| own["name"] == "opencode" && own["status"] == "connected") {
                    let text = "ArcCode's tools did not connect to Claude Code".to_owned();
                    return Err(text.into());
                }
            }
            Some("rate_limit_event") => {
                let limit = &message["rate_limit_info"];
                self.limit = (limit["status"] == "rejected").then(|| limit.clone());
            }
            Some("stream_event") if own => return Ok(self.stream(&message["event"], say)),
            Some("assistant") if own => self.assistant(message, process, say),
            Some("user") => {
                let uuid = message["uuid"].as_str();
                let parts = message["message"]["content"].as_array();
                for part in parts.into_iter().flatten() {
                    if let (Some(uuid), Some(call)) = (uuid, part["tool_use_id"].as_str()) {
                        self.said.results.insert(call.into(), uuid.into());
                    }
                }
            }
            Some("result") => {
                if let Some(refusal) = self.refused(message) {
                    return Err(refusal);
                }
                // That of the whole turn, unless there was a single call.
                if message["num_turns"] == 1 && self.counts.len() <= 1 {
                    let id = self.counts.first().map(|(id, _)| id.clone());
                    self.count(&id.unwrap_or_default(), &message["usage"]);
                }
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }

    fn write(&mut self, piece: &str, say: &mpsc::UnboundedSender<Piece>) {
        self.text += piece;
        let _ = say.send(Piece::text(piece));
    }

    /// Leaves out the message it expects, as the recorded reply does: both are compared later.
    fn trim(&mut self) {
        let size = crate::hinted::split(&self.text).0.len();
        self.text.truncate(size);
    }

    /// Begins another text. Clients draw it apart from the last one.
    fn apart(&mut self, say: &mpsc::UnboundedSender<Piece>) {
        self.trim();
        let _ = say.send(Piece::End(Block::Text, None, None));
        if !self.text.is_empty() {
            self.text += "\n\n";
        }
    }

    /// The name ArcCode gives a tool. The model can leave the prefix out.
    fn named(&self, name: &str) -> Option<&'a str> {
        let bare = name.strip_prefix(PREFIX).unwrap_or(name);
        self.tools.get(bare).copied()
    }

    fn stream(&mut self, event: &Value, say: &mpsc::UnboundedSender<Piece>) -> bool {
        match event["type"].as_str() {
            Some("message_start") => {
                let id = event["message"]["id"].as_str().unwrap_or_default();
                self.current = id.into();
                self.streamed.insert(id.into());
                self.count(id, &event["message"]["usage"]);
            }
            Some("content_block_start") if event["content_block"]["type"] == "text" => {
                self.apart(say);
                self.write(
                    event["content_block"]["text"].as_str().unwrap_or_default(),
                    say,
                );
            }
            Some("content_block_delta") if event["delta"]["type"] == "text_delta" => {
                self.write(event["delta"]["text"].as_str().unwrap_or_default(), say);
            }
            Some("content_block_start") if event["content_block"]["type"] == "tool_use" => {
                let block = &event["content_block"];
                let name = self.named(block["name"].as_str().unwrap_or_default());
                self.writing = None;
                if let (Some(name), Some(id)) = (name, block["id"].as_str()) {
                    self.writing = Some(id.into());
                    let (id, name) = (id.into(), name.into());
                    let _ = say.send(Piece::Tool { id, name });
                }
            }
            Some("content_block_delta") => {
                let delta = &event["delta"];
                if let Some(text) = delta["thinking"].as_str() {
                    let _ = say.send(Piece::Say(Block::Reasoning, text.into()));
                }
                if let (Some(text), Some(id)) = (delta["partial_json"].as_str(), &self.writing) {
                    let (id, text) = (id.clone(), text.into());
                    let _ = say.send(Piece::Input { id, text });
                }
            }
            Some("content_block_stop") => {
                let _ = say.send(Piece::End(Block::Reasoning, None, None));
            }
            Some("message_delta") => {
                let id = self.current.clone();
                self.count(&id, &event["usage"]);
            }
            Some("message_stop") => return !self.calls.is_empty(),
            _ => {}
        }
        false
    }

    fn assistant(
        &mut self,
        message: &Value,
        process: &Process,
        say: &mpsc::UnboundedSender<Piece>,
    ) {
        if let Some(code) = message["error"].as_str() {
            self.code = Some(code.into());
            return;
        }
        let Some(uuid) = message["uuid"].as_str() else {
            return;
        };
        if !self.seen.insert(uuid.into()) {
            return;
        }
        self.said.message = Some(uuid.into());
        let id = message["message"]["id"].as_str().unwrap_or_default();
        self.count(id, &message["message"]["usage"]);
        let whole = !self.streamed.contains(id);
        let parts = message["message"]["content"].as_array();
        for part in parts.into_iter().flatten() {
            if part["type"] == "text" && whole {
                self.apart(say);
                self.write(part["text"].as_str().unwrap_or_default(), say);
            }
            if part["type"] == "thinking" && whole {
                let text = part["thinking"].as_str().unwrap_or_default().to_owned();
                let _ = say.send(Piece::End(Block::Reasoning, Some(text), None));
            }
            let (Some(name), Some(call)) = (part["name"].as_str(), part["id"].as_str()) else {
                continue;
            };
            if part["type"] != "tool_use" {
                continue;
            }
            match self.named(name) {
                Some(name) => self.calls.push(Call {
                    id: call.into(),
                    name: name.into(),
                    input: part["input"].clone(),
                }),
                // The program still has it, but ArcCode does not offer it any more.
                None if name.starts_with(PREFIX) => {
                    let text = "This tool is no longer available.";
                    let answer = json!({"content":[{"type":"text","text":text}],"isError":true});
                    let outcome = Outcome {
                        answer,
                        instead: None,
                    };
                    process.give(call, outcome);
                }
                None => {}
            }
        }
    }

    /// Notes the reply in the form it is kept.
    fn finish(&mut self) {
        self.trim();
        if !self.text.is_empty() {
            self.said.parts.push(Part::Text(self.text.clone()));
        }
        let calls = self.calls.iter().map(|call| Part::Call {
            id: call.id.clone(),
            name: call.name.clone(),
            input: call.input.clone(),
        });
        self.said.parts.extend(calls);
    }

    /// The same call is reported several times, each time with more.
    fn count(&mut self, id: &str, used: &Value) {
        let at = self.counts.iter().position(|(own, _)| own == id);
        let at = at.unwrap_or_else(|| {
            self.counts.push((id.into(), Usage::default()));
            self.counts.len() - 1
        });
        let own = &mut self.counts[at].1;
        let most = |own: &mut u64, value: &Value| *own = value.as_u64().unwrap_or(0).max(*own);
        most(&mut own.input, &used["input_tokens"]);
        most(&mut own.read, &used["cache_read_input_tokens"]);
        most(&mut own.write, &used["cache_creation_input_tokens"]);
        most(&mut own.output, &used["output_tokens"]);
        let thought = &used["output_tokens_details"]["thinking_tokens"];
        most(&mut own.reasoning, thought);
    }

    /// What was written, and what the last call read: each call reads the conversation again.
    fn usage(&self) -> Usage {
        let mut total = self.counts.last().map(|(_, own)| *own).unwrap_or_default();
        total.output = self.counts.iter().map(|(_, own)| own.output).sum();
        total.reasoning = self.counts.iter().map(|(_, own)| own.reasoning).sum();
        total.output = total.output.saturating_sub(total.reasoning);
        total
    }

    fn refused(&self, result: &Value) -> Option<Refusal> {
        let success = result["subtype"] == "success";
        let status = result["api_error_status"].as_u64().filter(|_| success);
        let status = status.filter(|status| *status >= 400);
        if success && result["is_error"] != true && status.is_none() {
            return None;
        }
        let text = if success {
            result["result"].as_str().unwrap_or_default().to_owned()
        } else {
            let errors = result["errors"].as_array().into_iter().flatten();
            errors
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n")
        };
        let text = text.replace("Please run /login", "Run `claude auth login` in a terminal");
        if status.is_none() && UNREACHED.iter().any(|own| text.contains(own)) {
            return Some(Refusal {
                reason: "network",
                message: "Provider request failed: network".into(),
                after: None,
            });
        }
        let limited = self.code.as_deref() == Some("rate_limit")
            || self.limit.is_some() && status == Some(429);
        let limit = self.limit.as_ref().filter(|_| limited);
        let mut message = match status {
            Some(529) => "Anthropic is overloaded (529). Claude Code exhausted its retries. Try again shortly.".into(),
            Some(status) if status >= 500 => format!("Anthropic returned HTTP {status}. Claude Code exhausted its retries. Try again shortly."),
            _ => text,
        };
        if message.is_empty() {
            let window = limit.and_then(|limit| limit["rateLimitType"].as_str());
            let window = window.map(|name| format!(" ({})", name.replace('_', " ")));
            message = match status {
                _ if limited => format!(
                    "Claude Code subscription limit reached{}.",
                    window.unwrap_or_default()
                ),
                Some(status) => format!("Claude Code could not finish its reply (HTTP {status})"),
                None => "Claude Code could not finish its reply".into(),
            };
        }
        let reset = limit.and_then(|limit| limit["resetsAt"].as_i64());
        let reset = reset.and_then(|at| chrono::DateTime::from_timestamp(at, 0));
        if let Some(at) = reset {
            let local = at.with_timezone(&chrono::Local);
            message += &format!(" Resets at {}.", local.format("%b %-d, %H:%M"));
        }
        let reason = if limited {
            "quota_exceeded"
        } else if message.to_lowercase().contains("prompt is too long") {
            "context_overflow"
        } else if self.code.as_deref() == Some("authentication_failed") {
            "authentication"
        } else {
            "provider"
        };
        Some(Refusal {
            reason,
            message,
            after: reset.map(|at| (at - chrono::Utc::now()).num_milliseconds().max(0)),
        })
    }
}
