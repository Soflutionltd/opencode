//! The reply under way: what clients see of it before it is recorded, and what is kept of it when it
//! is cut off. Events are those of `packages/core/src/session/runner/publish-stream-event.ts`.
use super::{events::Feed, hinted, interactive::Call};
use arccode_server::{
    conversation::{self, Settled, Step, now},
    usage::{End, Usage},
};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::Duration,
};

/// The first words are told at once, then what came every so often.
pub const EVERY: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Text,
    Reasoning,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Reasoning => "reasoning",
        }
    }
}

/// What a model does while it answers.
pub enum Piece {
    /// More of a block, which begins with it.
    Say(Kind, String),
    /// The end of a block, with all of it and its phase when they are known.
    End(Kind, Option<String>, Option<Value>),
    /// A call it begins to write.
    Tool { id: String, name: String },
    /// More of the input of that call.
    Input { id: String, text: String },
    /// Nothing came, and it is asked again at this time.
    Retry { attempt: u32, at: i64, error: Value },
}

impl Piece {
    pub fn text(text: &str) -> Self {
        Self::Say(Kind::Text, text.into())
    }
}

/// The replies under way, by session.
pub type Replies = Arc<Mutex<HashMap<String, Weak<Live>>>>;

pub struct Live {
    feed: Feed,
    sid: String,
    under: Mutex<Under>,
    /// Rung when the user wants to be read now.
    bell: tokio::sync::Notify,
}

#[derive(Default)]
struct Under {
    mid: String,
    agent: String,
    model: Value,
    /// The files when it began.
    start: Option<String>,
    /// `created`, then `firstToken` and `streamed`.
    time: Map<String, Value>,
    /// Whether clients know of it.
    shown: bool,
    content: Vec<Value>,
    /// The block being written.
    open: Option<(usize, Kind)>,
    /// What clients were not told yet, by the part it belongs to.
    pending: HashMap<usize, String>,
    /// The end of the text being written, while it may be the message it expects.
    held: String,
    /// That message.
    next: Option<String>,
    timer: bool,
    retry: Option<Value>,
    replay: Option<Value>,
    usage: Usage,
    /// Whether it is recorded by whoever took it.
    taken: bool,
}

fn lock<T>(own: &Mutex<T>) -> MutexGuard<'_, T> {
    own.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The reply of a session that is under way.
fn of(feed: &Feed, sid: &str) -> Option<Arc<Live>> {
    lock(&feed.replies).get(sid)?.upgrade()
}

/// Its message, as clients read recorded ones.
pub fn message(feed: &Feed, sid: &str) -> Option<Value> {
    of(feed, sid)?.message()
}

/// Tells what a running call is about. A call made by a program is told by the program.
pub fn progress(feed: &Feed, sid: &str, call: &Call, metadata: &Value) {
    if let Some(live) = of(feed, sid) {
        live.progress(call, metadata);
    }
}

/// Asks the model of a session to read what the user just wrote rather than to finish its step.
/// When it does not answer yet, its next step begins by reading again what waits.
pub fn hurry(feed: &Feed, sid: &str) {
    if let Some(live) = of(feed, sid) {
        live.bell.notify_one();
    }
}

fn unfinished(part: &Value) -> bool {
    part["type"] == "tool"
        && matches!(
            part["state"]["status"].as_str(),
            Some("streaming" | "running")
        )
}

impl Under {
    fn tool(&mut self, id: &str) -> Option<&mut Value> {
        let mut parts = self.content.iter_mut();
        parts.rfind(|part| part["type"] == "tool" && part["id"] == id)
    }

    /// Adds to the text being written. Gives what can be shown of it now.
    fn hold(&mut self, text: &str) -> String {
        self.held.push_str(text);
        let rest = self.held.split_off(hinted::safe(&self.held));
        std::mem::replace(&mut self.held, rest)
    }

    /// Ends the text being written. Gives what was held of it and belongs to it.
    fn release(&mut self, at: usize) -> String {
        let held = std::mem::take(&mut self.held);
        let (said, next) = hinted::split(&held);
        self.next = next.map(str::to_owned);
        if let Some(Value::String(own)) = self.content[at].get_mut("text") {
            own.push_str(said);
        }
        said.to_owned()
    }

    /// The end of a call that did not end by itself.
    fn cut(part: &mut Value, reason: &str, at: i64) {
        let input = part["state"]["input"].take();
        let input = if input.is_object() { input } else { json!({}) };
        let mut state = super::interactive::skipped(&input, reason);
        state["error"]["type"] = json!("aborted");
        if let Some(about) = part["state"]["metadata"]
            .as_object()
            .filter(|own| !own.is_empty())
        {
            state["metadata"] = json!(about);
            let calls = state["metadata"].get_mut("toolCalls");
            let calls = calls.and_then(Value::as_array_mut).into_iter().flatten();
            for call in calls.filter(|call| call["status"] == "running") {
                call["status"] = json!("interrupted");
            }
        }
        part["state"] = state;
        part["time"]["completed"] = json!(at);
    }
}

impl Live {
    pub fn new(feed: &Feed, sid: &str) -> Arc<Self> {
        let live = Arc::new(Self {
            feed: feed.clone(),
            sid: sid.into(),
            under: Mutex::default(),
            bell: tokio::sync::Notify::new(),
        });
        let mut replies = lock(&feed.replies);
        replies.retain(|_, own| own.strong_count() > 0);
        replies.insert(sid.into(), Arc::downgrade(&live));
        live
    }

    /// Ends when the user wants to be read now.
    pub async fn hurried(&self) {
        self.bell.notified().await;
    }

    pub fn begin(&self, mid: &str, step: &Step) {
        let time = Map::from_iter([("created".to_owned(), json!(now()))]);
        *lock(&self.under) = Under {
            mid: mid.into(),
            agent: step.agent.clone(),
            model: step.model.clone(),
            time,
            ..Under::default()
        };
    }

    /// The files when the step began.
    pub fn since(&self, start: Option<String>) {
        lock(&self.under).start = start;
    }

    pub fn start(&self) -> Option<String> {
        lock(&self.under).start.clone()
    }

    fn message(&self) -> Option<Value> {
        let under = lock(&self.under);
        if !under.shown {
            return None;
        }
        let mut message = json!({"id":under.mid,"type":"assistant","agent":under.agent,"model":under.model,
            "time":under.time,"content":under.content});
        if let Some(retry) = &under.retry {
            message["retry"] = retry.clone();
        }
        Some(message)
    }

    fn send(&self, under: &Under, kind: &'static str, mut body: Value) {
        body["sessionID"] = json!(self.sid);
        body["assistantMessageID"] = json!(under.mid);
        self.feed.send(kind, &body);
    }

    fn show(&self, under: &mut Under) {
        if under.shown {
            return;
        }
        under.shown = true;
        let body = json!({"agent":under.agent,"model":under.model,"started":under.time["created"]});
        self.send(under, "session.step.started", body);
    }

    /// Clients count the texts and the thoughts apart.
    fn ordinal(under: &Under, at: usize, kind: Kind) -> usize {
        let before = under.content.iter().take(at);
        before.filter(|part| part["type"] == kind.name()).count()
    }

    fn flush(&self, under: &mut Under, at: usize) {
        let Some(delta) = under.pending.remove(&at) else {
            return;
        };
        let part = &under.content[at];
        let (kind, name) = match part["type"].as_str() {
            Some("text") => (Kind::Text, "session.text.delta"),
            Some("reasoning") => (Kind::Reasoning, "session.reasoning.delta"),
            _ => {
                let body = json!({"id":part["id"],"delta":delta});
                return self.send(under, "session.tool.input.delta", body);
            }
        };
        let ordinal = Self::ordinal(under, at, kind);
        self.send(under, name, json!({"ordinal":ordinal,"delta":delta}));
    }

    fn flush_all(&self, under: &mut Under) {
        let mut waiting = under.pending.keys().copied().collect::<Vec<_>>();
        waiting.sort_unstable();
        for at in waiting {
            self.flush(under, at);
        }
    }

    fn more(self: &Arc<Self>, under: &mut Under, at: usize, text: &str) {
        under.pending.entry(at).or_default().push_str(text);
        if under.timer {
            return;
        }
        self.flush(under, at);
        under.timer = true;
        let live = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(EVERY).await;
                let Some(live) = live.upgrade() else { return };
                let mut under = lock(&live.under);
                if under.pending.is_empty() {
                    under.timer = false;
                    return;
                }
                live.flush_all(&mut under);
            }
        });
    }

    /// Begins a part, after all that came before it was told.
    fn part(&self, under: &mut Under, part: Value) -> usize {
        self.show(under);
        self.close(under, None, None);
        self.flush_all(under);
        if !under.time.contains_key("firstToken") {
            under.time.insert("firstToken".into(), json!(now()));
            under.retry = None;
            self.send(under, "session.step.first-token", json!({}));
        }
        under.content.push(part);
        under.content.len() - 1
    }

    fn close(&self, under: &mut Under, whole: Option<String>, native: Option<Value>) {
        let Some((at, kind)) = under.open.take() else {
            return;
        };
        if kind == Kind::Text {
            let rest = under.release(at);
            if !rest.is_empty() {
                under.pending.entry(at).or_default().push_str(&rest);
            }
        }
        self.flush(under, at);
        let part = &mut under.content[at];
        if let Some(text) = whole {
            part["text"] = match kind {
                Kind::Text => {
                    let (said, next) = hinted::split(&text);
                    under.next = next.map(str::to_owned);
                    json!(said)
                }
                Kind::Reasoning => json!(text),
            };
        }
        if let Some(native) = native {
            part["native"] = native;
        }
        if kind == Kind::Reasoning {
            part["time"]["completed"] = json!(now());
        }
        let mut body = json!({"text":part["text"]});
        if !part["native"].is_null() {
            body["native"] = part["native"].clone();
        }
        body["ordinal"] = json!(Self::ordinal(under, at, kind));
        let name = match kind {
            Kind::Text => "session.text.ended",
            Kind::Reasoning => "session.reasoning.ended",
        };
        self.send(under, name, body);
    }

    fn block(&self, under: &mut Under, kind: Kind) -> usize {
        if let Some((at, own)) = under.open
            && own == kind
        {
            return at;
        }
        let mut part = json!({"type":kind.name(),"text":""});
        if kind == Kind::Reasoning {
            part["time"] = json!({"created":now()});
        }
        let at = self.part(under, part);
        under.open = Some((at, kind));
        let name = match kind {
            Kind::Text => "session.text.started",
            Kind::Reasoning => "session.reasoning.started",
        };
        let ordinal = Self::ordinal(under, at, kind);
        self.send(under, name, json!({"ordinal":ordinal}));
        at
    }

    fn tool(&self, under: &mut Under, id: &str, name: &str) {
        let part = json!({"type":"tool","id":id,"name":name,"state":{"status":"streaming","input":""},
            "time":{"created":now()}});
        self.part(under, part);
        let body = json!({"id":id,"name":name});
        self.send(under, "session.tool.input.started", body);
    }

    pub fn hear(self: &Arc<Self>, piece: Piece) {
        let mut under = lock(&self.under);
        let under = &mut *under;
        match piece {
            Piece::Say(_, text) if text.is_empty() => {}
            Piece::Say(kind, text) => {
                let at = self.block(under, kind);
                let text = match kind {
                    Kind::Text => under.hold(&text),
                    Kind::Reasoning => text,
                };
                if let Some(Value::String(own)) = under.content[at].get_mut("text") {
                    own.push_str(&text);
                }
                if !text.is_empty() {
                    self.more(under, at, &text);
                }
            }
            Piece::End(kind, whole, native) => {
                let whole = whole.filter(|text| !text.is_empty());
                if under.open.is_none_or(|(_, own)| own != kind) {
                    // Nothing was said of it.
                    if whole.is_none() {
                        return;
                    }
                    self.block(under, kind);
                }
                self.close(under, whole, native);
            }
            Piece::Tool { id, name } => {
                if under.tool(&id).is_none() {
                    self.tool(under, &id, &name);
                }
            }
            Piece::Input { id, text } => {
                let at = under.content.iter().rposition(|part| part["id"] == id);
                let Some(at) = at.filter(|_| !text.is_empty()) else {
                    return;
                };
                let state = &mut under.content[at]["state"];
                if let Some(Value::String(own)) = state.get_mut("input") {
                    own.push_str(&text);
                    self.more(under, at, &text);
                }
            }
            Piece::Retry { attempt, at, error } => {
                self.show(under);
                let retry = json!({"attempt":attempt,"at":at,"error":error});
                under.retry = Some(retry.clone());
                self.send(under, "session.retry.scheduled", retry);
            }
        }
    }

    /// The model is done. What it said is there even if it came in one piece.
    pub fn heard(self: &Arc<Self>, text: &str, replay: Option<Value>, usage: Usage) {
        let silent = {
            let under = lock(&self.under);
            !under.content.iter().any(|part| part["type"] == "text")
        };
        if silent {
            self.hear(Piece::text(text));
        }
        let mut under = lock(&self.under);
        let under = &mut *under;
        self.show(under);
        self.close(under, None, None);
        self.flush_all(under);
        under.time.insert("streamed".into(), json!(now()));
        under.retry = None;
        under.replay = replay;
        under.usage = usage;
        self.send(under, "session.step.streamed", json!({}));
    }

    /// The tools of the reply are about to run.
    pub fn called(&self, calls: &[Call]) {
        let mut under = lock(&self.under);
        let under = &mut *under;
        for call in calls {
            if under.tool(&call.id).is_none() {
                self.tool(under, &call.id, &call.name);
            }
            // Clients only take an object.
            let input = match &call.input {
                own if own.is_object() => own.clone(),
                _ => json!({}),
            };
            if let Some(part) = under.tool(&call.id) {
                let text = part["state"]["input"].take();
                part["state"] = json!({"status":"running","input":input,"metadata":{}});
                part["time"]["ran"] = json!(now());
                let body = json!({"id":call.id,"text":text.as_str().unwrap_or_default()});
                self.send(under, "session.tool.input.ended", body);
                let body = json!({"id":call.id,"input":input,"executed":false});
                self.send(under, "session.tool.called", body);
            }
        }
    }

    fn progress(&self, call: &Call, metadata: &Value) {
        let mut under = lock(&self.under);
        let part = under.tool(&call.id).filter(|part| {
            part["name"] == call.name.as_str() && part["state"]["status"] == "running"
        });
        if let Some(part) = part {
            part["state"]["metadata"] = metadata.clone();
            let body = json!({"id":call.id,"metadata":metadata});
            self.send(&under, "session.tool.progress", body);
        }
    }

    /// How a call ended.
    pub fn settle(&self, call: &Call, state: Value) {
        let mut under = lock(&self.under);
        let Some(part) = under.tool(&call.id) else {
            return;
        };
        part["state"] = state;
        part["time"]["completed"] = json!(now());
        let part = part.clone();
        self.settled(&under, &part);
    }

    fn settled(&self, under: &Under, part: &Value) {
        let state = &part["state"];
        let mut body = json!({"id":part["id"],"executed":false});
        for name in ["content", "metadata", "error"] {
            if !state[name].is_null() {
                body[name] = state[name].clone();
            }
        }
        let kind = match state["status"].as_str() {
            Some("completed") => "session.tool.success",
            _ => "session.tool.failed",
        };
        self.send(under, kind, body);
    }

    /// Ends the calls that did not end by themselves.
    pub fn stop(&self, reason: &str) {
        let mut under = lock(&self.under);
        let under = &mut *under;
        for at in 0..under.content.len() {
            if unfinished(&under.content[at]) {
                Under::cut(&mut under.content[at], reason, now());
                self.settled(under, &under.content[at]);
            }
        }
    }

    /// The parts of these calls, in their order.
    pub fn parts(&self, calls: &[Call]) -> Vec<Value> {
        let mut under = lock(&self.under);
        let parts = calls.iter();
        parts
            .map(|call| under.tool(&call.id).cloned().unwrap_or_default())
            .collect()
    }

    /// Gives the reply to whoever records it, once.
    fn take(&self) -> Option<(String, conversation::Said, Option<Value>, Usage)> {
        let mut under = lock(&self.under);
        if std::mem::replace(&mut under.taken, true) {
            return None;
        }
        if let Some((at, Kind::Text)) = under.open {
            under.release(at);
        }
        let said = conversation::Said {
            content: under.content.clone(),
            time: Value::Object(under.time.clone()),
            next: under.next.take(),
        };
        Some((under.mid.clone(), said, under.replay.take(), under.usage))
    }

    /// A reply without calls. Those of a last step are left out.
    pub fn answer(&self, mut end: End) -> Option<conversation::Answer> {
        let (mid, mut said, _, usage) = self.take()?;
        said.content.retain(|part| part["type"] != "tool");
        end.usage = usage;
        Some(conversation::Answer { mid, said, end })
    }

    /// A reply with calls that ended.
    pub fn acted(
        &self,
        notice: Option<Value>,
        mut end: End,
        open: bool,
    ) -> Option<(String, Settled)> {
        let (mid, said, replay, usage) = self.take()?;
        end.usage = usage;
        let settled = Settled {
            said,
            replay,
            notice,
            end,
            open,
        };
        Some((mid, settled))
    }

    /// Shows a step that failed before it said anything, as `mid` when it has no message yet.
    pub fn refuse(&self, mid: &str) {
        let mut under = lock(&self.under);
        if under.taken || under.mid.is_empty() {
            *under = Under {
                mid: mid.into(),
                agent: std::mem::take(&mut under.agent),
                model: under.model.take(),
                time: Map::from_iter([("created".to_owned(), json!(now()))]),
                ..Under::default()
            };
        }
        self.show(&mut under);
    }

    /// Whether it was cut off after it said something, and whether it had calls.
    pub fn left(&self) -> Option<bool> {
        let under = lock(&self.under);
        let some = !under.taken && under.shown;
        some.then(|| under.content.iter().any(|part| part["type"] == "tool"))
    }
}
