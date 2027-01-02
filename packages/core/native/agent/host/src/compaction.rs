//! Sums up a conversation when it nears what the model can read, or when the user asks. Behaves as
//! `packages/core/src/session/compaction.ts` does, without its background and provider summaries.
use super::{
    Failure, Shared, connect,
    extensions::Tools,
    generate::Endpoint,
    interactive::{self, Frame, Kind},
    live::{Kind as Block, Piece},
    unavailable,
};
use arccode_server::{
    compaction::{Outcome, tokens},
    conversation::Step,
    usage::Usage,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const AGENT: &str = "compaction";
const TEMPLATE: &str = include_str!("compaction.txt");
const FIRST: &str = "You MUST summarize the conversation above into a structured summary that will be given to another agent to resume the work.";
const UPDATE: &str = "Update the existing checkpoint in the conversation above into one consolidated summary.\n\nNewer history always takes precedence over the existing checkpoint. Preserve previous information unless newer history clearly contradicts, supersedes, resolves, or makes it stale. If something is no longer relevant to continuing the work, you may remove it.\n\nIncorporate newer requirements, decisions, progress, and context. Reconcile Work State and Next Move: move completed work out of Active, remove resolved blockers and answered questions, and preserve unresolved or pending work.\n\nReturn only the updated Markdown sections. Do not reproduce the `<conversation-checkpoint>`, `<summary>`, or `<recent-context>` wrapper tags from the previous checkpoint.";
const NUDGE: &str = "The previous response did not fill in the required summary template. Do not call tools. Return the summary as text using the exact section headings from the template.";
/// After each refusal for length, the share of the first refused request to aim at.
const SHRINK: [f64; 4] = [0.85, 0.7, 0.5, 0.35];
/// Kept free for the reply, at least.
const RESERVE: u64 = 16_000;
const UNKNOWN_WINDOW: u64 = 200_000;
const CLIP: usize = 2_000;

/// How far an exchange of a transcript is shortened: whole, outputs cut, outputs left out and inputs
/// cut, only what the user said, nothing.
const LEVELS: usize = 5;
const OUTPUTS_CUT: usize = 1;
const OUTPUTS_OUT: usize = 2;
const USER_ONLY: usize = 3;
const OMITTED: usize = 4;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Buffer {
    Tokens(u64),
    Percent(f64),
}

impl<'de> Deserialize<'de> for Buffer {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(input)?;
        if let Some(tokens) = value.as_u64() {
            return Ok(Self::Tokens(tokens));
        }
        let share = value.as_str().and_then(|text| text.strip_suffix('%'));
        let share = share.and_then(|text| text.parse::<f64>().ok());
        let share = share.filter(|share| (1.0..100.0).contains(share));
        share
            .map(Self::Percent)
            .ok_or_else(|| serde::de::Error::custom("buffer"))
    }
}

/// As configured. Missing fields keep what is set before.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Settings {
    pub auto: Option<bool>,
    /// Tokens of recent conversation kept beside the summary.
    pub keep: Option<u64>,
    /// Room kept free in the model's window.
    pub buffer: Option<Buffer>,
}

impl Settings {
    pub fn over(self, before: Self) -> Self {
        Self {
            auto: self.auto.or(before.auto),
            keep: self.keep.or(before.keep),
            buffer: self.buffer.or(before.buffer),
        }
    }

    pub fn auto(&self) -> bool {
        self.auto.unwrap_or(true)
    }

    /// The largest request that leaves room for the reply.
    pub fn ceiling(&self, window: u64) -> u64 {
        let room = self.buffer.map(|buffer| match buffer {
            Buffer::Tokens(tokens) => tokens,
            Buffer::Percent(share) => (window as f64 * share / 100.0).round() as u64,
        });
        // One set for a larger model would leave nothing.
        if let Some(room) = room.filter(|room| *room < window) {
            return window - room;
        }
        let least = if window >= 2 * RESERVE { RESERVE } else { 0 };
        window - (window * 15 / 100).max(least)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Reason {
    Auto,
    /// The provider just refused the conversation for its length.
    Overflow,
    Manual,
}

/// The size of a request: what the provider counted, and a guess for the rest.
#[derive(Clone, Copy)]
pub struct Size {
    pub measured: u64,
    pub estimated: u64,
}

impl Size {
    fn total(self) -> u64 {
        self.measured + self.estimated
    }
}

fn weigh(message: &Value) -> u64 {
    let calls = message["tool_calls"].as_array().into_iter().flatten();
    let calls = calls.map(|call| {
        let part = |name: &str| call["function"][name].as_str().unwrap_or_default();
        tokens(&format!("{}{}", part("name"), part("arguments")))
    });
    let media = message["media"].as_array().into_iter().flatten();
    let own = tokens(message["content"].as_str().unwrap_or_default());
    own + calls.sum::<u64>() + media.map(picture).sum::<u64>()
}

/// About what a file costs. Recordings are counted by their size.
fn picture(item: &Value) -> u64 {
    if let Some(text) = item["text"].as_str() {
        return tokens(text);
    }
    let size = item["data"].as_str().map_or(0, str::len) as u64;
    match interactive::kind(item["mime"].as_str().unwrap_or_default()) {
        "image" => 1_500,
        "video" => size.div_ceil(500).max(1_500),
        "audio" => size.div_ceil(650),
        _ => 2_000,
    }
}

fn around(step: &Step, frame: &Frame) -> u64 {
    let tools = frame.tools.definitions.iter();
    let tools = tools.map(|tool| tokens(&tool["function"].to_string()));
    tokens(frame.prompt.unwrap_or_default()) + tokens(&step.guidance) + tools.sum::<u64>()
}

pub fn size(step: &Step, frame: &Frame) -> Size {
    match &step.measured {
        Some(last) => Size {
            measured: last.tokens,
            estimated: step.messages[last.next..].iter().map(weigh).sum(),
        },
        None => guess(step, frame),
    }
}

fn guess(step: &Step, frame: &Frame) -> Size {
    Size {
        measured: 0,
        estimated: around(step, frame) + step.messages.iter().map(weigh).sum::<u64>(),
    }
}

/// Whether the conversation leaves too little room for a reply.
pub fn due(settings: &Settings, endpoint: &Endpoint, step: &Step, frame: &Frame) -> bool {
    let window = endpoint.catalog.as_ref().map(|limits| limits.window());
    settings.auto()
        && !step.fresh
        && window.is_some_and(|window| size(step, frame).total() >= settings.ceiling(window))
}

/// Whether a failed step was refused for its length.
pub fn overflowed(failure: &Failure) -> bool {
    failure.1["reason"] == "context_overflow"
}

fn clip(text: &str) -> String {
    let count = text.chars().count();
    if count <= CLIP {
        return text.into();
    }
    let start = text.chars().take(CLIP / 2).collect::<String>();
    let end = text.chars().skip(count - CLIP / 2).collect::<String>();
    format!("{start}\n[… {} characters omitted …]\n{end}", count - CLIP)
}

/// One message as lines of a transcript. Empty for what the level leaves out.
fn flatten(message: &Value, level: usize) -> String {
    let role = message["role"].as_str().unwrap_or_default();
    let media = message["media"].as_array().into_iter().flatten();
    let names = media.map(arccode_server::attached::named);
    let names = names.collect::<Vec<_>>().join("\n");
    let content = message["content"].as_str().unwrap_or_default();
    let content = &match (content, names.as_str()) {
        (content, "") => content.to_owned(),
        ("", names) => names.to_owned(),
        (content, names) => format!("{content}\n{names}"),
    };
    if role == "system" || level == OMITTED || level >= USER_ONLY && role != "user" {
        return String::new();
    }
    match role {
        "user" if content.is_empty() => String::new(),
        "user" if level >= USER_ONLY => format!("[User]: {}", clip(content)),
        "user" => format!("[User]: {content}"),
        "tool" if level >= OUTPUTS_OUT => "[Tool result omitted]".into(),
        "tool" if level >= OUTPUTS_CUT => format!("[Tool result]: {}", clip(content)),
        "tool" => format!("[Tool result]: {content}"),
        _ => {
            let text = (!content.is_empty()).then(|| format!("[Assistant]: {content}"));
            let calls = message["tool_calls"].as_array().into_iter().flatten();
            let calls = calls.map(|call| {
                let part = |name: &str| call["function"][name].as_str().unwrap_or_default();
                let input = part("arguments");
                let input = match level >= OUTPUTS_OUT {
                    true => clip(input),
                    false => input.into(),
                };
                format!("[Assistant tool call]: {}({input})", part("name"))
            });
            text.into_iter().chain(calls).collect::<Vec<_>>().join("\n")
        }
    }
}

/// The conversation as one text of at most `room` tokens after its earlier summary. The oldest
/// exchanges are shortened first, one level at a time, and the newest is never left out.
fn transcript(step: &Step, end: usize, room: u64) -> Option<Vec<Value>> {
    let mut lead = Vec::new();
    let mut exchanges: Vec<[String; LEVELS]> = Vec::new();
    if let Some(known) = &step.checkpoint {
        let mut bare = known.clone();
        bare.recent.clear();
        bare.unanswered = false;
        lead.push(json!({"role":"user","content":bare.text()}));
        if !known.recent.is_empty() {
            exchanges.push(std::array::from_fn(|level| match level {
                OMITTED => String::new(),
                _ => known.recent.clone(),
            }));
        }
    }
    let rest = &step.messages[lead.len().min(end)..end];
    let mut groups: Vec<Vec<&Value>> = Vec::new();
    for message in rest {
        match groups.last_mut() {
            Some(group) if message["role"] != "user" => group.push(message),
            _ => groups.push(vec![message]),
        }
    }
    let groups = groups.into_iter().map(|group| {
        std::array::from_fn(|level| {
            let lines = group.iter().map(|message| flatten(message, level));
            let lines = lines.filter(|line| !line.is_empty());
            lines.collect::<Vec<_>>().join("\n")
        })
    });
    exchanges.extend(groups.filter(|shown: &[String; LEVELS]| !shown[0].is_empty()));
    let newest = exchanges.len().checked_sub(1)?;
    let note = |count: usize| match count {
        0 => String::new(),
        1 => "[1 older exchange omitted]\n\n".into(),
        count => format!("[{count} older exchanges omitted]\n\n"),
    };
    let taken = lead.iter().map(weigh).sum::<u64>() + tokens(&note(exchanges.len()));
    let room = room.checked_sub(taken)?;
    let cost = |text: &str| match text {
        "" => 0,
        text => tokens(text) + 1,
    };
    let sizes = exchanges
        .iter()
        .map(|shown| shown.each_ref().map(|text| cost(text)));
    let sizes = sizes.collect::<Vec<_>>();
    let mut levels = vec![0; exchanges.len()];
    let mut total = sizes.iter().map(|own| own[0]).sum::<u64>();
    for level in 1..LEVELS {
        for index in 0..=newest {
            if total <= room {
                break;
            }
            if index == newest && sizes[index][level] == 0 {
                continue;
            }
            total = total - sizes[index][levels[index]] + sizes[index][level];
            levels[index] = level;
        }
    }
    if total > room {
        return None;
    }
    let shown = exchanges.iter().zip(&levels);
    let shown = shown.map(|(shown, level)| shown[*level].as_str());
    let kept = shown.filter(|text| !text.is_empty()).collect::<Vec<_>>();
    let text = note(exchanges.len() - kept.len()) + &kept.join("\n\n");
    lead.push(json!({"role":"user","content":text}));
    Some(lead)
}

/// Whether the reply uses the form it was given.
fn filled(text: &str) -> bool {
    let headings = TEMPLATE.lines().filter(|line| line.starts_with("##"));
    let headings = headings.collect::<Vec<_>>();
    text.lines().any(|line| headings.contains(&line.trim()))
}

/// Why there is no summary, as the user is told.
struct Stop {
    kind: &'static str,
    message: String,
}

fn stop(kind: &'static str, message: &str) -> Stop {
    Stop {
        kind,
        message: message.into(),
    }
}

enum Halt {
    Stop(Stop),
    Failure(Failure),
}

struct Work<'a> {
    host: &'a Shared,
    sid: &'a str,
    endpoint: &'a Endpoint,
    step: &'a Step,
    model: Value,
    frame: &'a Frame<'a>,
    prompt: String,
    spent: Usage,
}

impl Work<'_> {
    /// Asks for the summary, once more when the reply is something else.
    async fn send(
        &mut self,
        messages: Vec<Value>,
        whole: bool,
        size: u64,
    ) -> Result<String, Failure> {
        let none = Tools::load(&[]).await.map_err(|_| unavailable())?;
        let known = messages.len();
        let mut asked = Step {
            replay: if whole {
                let replay = self.step.replay.range(..known);
                replay.map(|(at, native)| (*at, native.clone())).collect()
            } else {
                BTreeMap::new()
            },
            guidance: self.step.guidance.clone(),
            sources: self.step.sources.clone(),
            stored: if whole {
                let stored = self.step.stored.range(..known);
                stored.map(|(at, own)| (*at, own.clone())).collect()
            } else {
                BTreeMap::new()
            },
            model: self.model.clone(),
            agent: self.step.agent.clone(),
            messages,
            ..Step::default()
        };
        let mut said = String::new();
        for question in [self.prompt.as_str(), NUDGE] {
            asked
                .messages
                .push(json!({"role":"user","content":question}));
            let frame = Frame {
                kind: Kind::Branch,
                tools: if whole { self.frame.tools } else { &none },
                prompt: self.frame.prompt,
                request: self.frame.request,
                size: Some(Size {
                    measured: size + tokens(question),
                    estimated: 0,
                }),
            };
            let feed = &self.host.feed;
            let sid = self.sid;
            let emit = |piece: Piece| {
                if let Piece::Say(Block::Text, text) = piece {
                    let body = json!({"sessionID":sid,"text":text});
                    feed.send("session.compaction.delta", &body);
                }
            };
            let slot = self.host.models.slots.acquire().await;
            let _slot = slot.map_err(|_| unavailable())?;
            let turn =
                interactive::infer(self.host, sid, self.endpoint, &asked, &frame, emit).await?;
            self.spent.add(&turn.usage);
            interactive::spend(self.host, sid, AGENT, turn.usage).await?;
            said = turn.answer();
            if filled(&said) {
                return Ok(said);
            }
        }
        let message = match said.trim() {
            "" => "Compaction produced no summary",
            _ => "Compaction summary did not match the required template",
        };
        Err(told("compaction.failed", message))
    }

    /// Sends the conversation unchanged while it fits, which the provider mostly has in its cache,
    /// else what comes before the kept part, else a shortened text of that.
    async fn summarize(&mut self, reason: Reason, keep: Option<&str>) -> Result<String, Halt> {
        let step = self.step;
        let window = self.endpoint.catalog.as_ref().map(|limits| limits.window());
        let output = self.endpoint.catalog.as_ref().map(|limits| limits.reply());
        let settings = self.host.setup.compaction;
        let now = size(step, self.frame).total();
        let own = tokens(&self.prompt) + tokens(NUDGE);
        let around = around(step, self.frame);
        let ceiling = settings.ceiling(window.unwrap_or(UNKNOWN_WINDOW));
        let overflow = reason == Reason::Overflow;
        let mut target = match overflow {
            true => ceiling.min((now as f64 * SHRINK[0]) as u64),
            false => ceiling,
        };
        let room =
            window.map(|window| window.saturating_sub(RESERVE.min(output.unwrap_or(RESERVE))));
        let fit = target.max(room.unwrap_or_default()).saturating_sub(own);
        target = target.saturating_sub(own);
        let end = keep.and_then(|keep| step.ids.iter().position(|id| id == keep));
        let end = end.unwrap_or(step.messages.len());
        let exact = step.measured.as_ref().is_none_or(|last| last.same);
        let whole = match exact {
            true => now,
            false => guess(step, self.frame).total(),
        };
        let before = step.messages[..end].iter().map(weigh).sum::<u64>() + around;
        // The provider just refused it, or it does not fit.
        let mut text = overflow;
        let mut refused = None;
        for attempt in 0..=SHRINK.len() {
            // Only the prompt and the instructions go with a text, without the tools.
            let bare = tokens(self.frame.prompt.unwrap_or_default()) + tokens(&step.guidance);
            let flat = |room: u64| {
                let messages = transcript(step, end, room.saturating_sub(bare))?;
                let size = messages.iter().map(weigh).sum::<u64>() + bare;
                Some((messages, false, size))
            };
            let unchanged = if text {
                None
            } else if attempt == 0 && whole <= fit {
                Some((step.messages.clone(), true, whole))
            } else if before <= target && end > 0 {
                Some((step.messages[..end].to_vec(), true, before))
            } else {
                None
            };
            // Counts are rough: before any refusal, one that seems too large is still tried.
            let last = || (attempt == 0).then(|| flat(u64::MAX)).flatten();
            let Some((messages, as_is, size)) = unchanged.or_else(|| flat(target)).or_else(last)
            else {
                break;
            };
            match self.send(messages, as_is, size).await {
                Ok(summary) => return Ok(summary),
                Err(failure) if overflowed(&failure) => {
                    text = true;
                    let first = *refused.get_or_insert(size);
                    let Some(share) = SHRINK.get(attempt) else {
                        break;
                    };
                    target = (first as f64 * share) as u64;
                }
                Err(failure) => return Err(Halt::Failure(failure)),
            }
        }
        Err(Halt::Stop(stop(
            "compaction.failed",
            "The compaction request cannot be reduced further without losing the latest exchange or checkpoint",
        )))
    }
}

/// A failure whose message the user reads.
fn told(kind: &str, message: &str) -> Failure {
    Failure(
        axum::http::StatusCode::BAD_GATEWAY,
        json!({"_tag":"ProviderRequestError","reason":kind,"message":message,"shown":true}),
    )
}

/// Sums up a conversation and shows it as a message. `mid` is that message when the user asked, and
/// a failure is then only shown there: the conversation can go on.
pub async fn compact(
    host: &Shared,
    sid: &str,
    endpoint: &Endpoint,
    step: &Step,
    frame: &Frame<'_>,
    reason: Reason,
    mid: Option<String>,
) -> Result<(), Failure> {
    let mid = match mid {
        Some(mid) => mid,
        None => {
            let owner = sid.to_owned();
            let opened =
                host.persist(move |db| db.start_compaction(&owner).map_err(|_| unavailable()));
            let (mid, (record, body)) = opened.await?;
            host.feed.committed(sid, record, body);
            mid
        }
    };
    // Clients with their own account check belong to one conversation, so none stands in.
    let own = host.setup.agents.find(AGENT);
    let own = own.as_ref().and_then(|agent| agent.model.as_ref());
    let other = match own {
        Some(own) => {
            let mut ready = connect::ready(host).await?.into_iter();
            ready.find(|entry| {
                entry.provider == own.provider && entry.id == own.model && entry.client.is_none()
            })
        }
        None => None,
    };
    let variant = match (&other, own) {
        (Some(_), Some(own)) => own.variant.as_deref(),
        _ => step.model["variant"].as_str(),
    };
    let endpoint = other.as_deref().unwrap_or(endpoint);
    let model = endpoint.named(variant);
    let settings = host.setup.compaction;
    let window = endpoint.catalog.as_ref().map(|limits| limits.window());
    // In a small window the kept part must not fill what the summary frees.
    let half = settings.ceiling(window.unwrap_or(UNKNOWN_WINDOW)) / 2;
    let room = settings.keep.unwrap_or(15_000).min(half);
    let owner = sid.to_owned();
    let kept = host
        .persist(move |db| db.kept(&owner, room).map_err(|_| unavailable()))
        .await?;
    let first = match step.checkpoint {
        Some(_) => UPDATE,
        None => FIRST,
    };
    let mut work = Work {
        host,
        sid,
        endpoint,
        step,
        model: model.clone(),
        frame,
        prompt: format!("{first}\n\n{TEMPLATE}"),
        spent: Usage::default(),
    };
    let done = match &kept {
        None => Err(Halt::Stop(stop(
            "compaction.unavailable",
            "Nothing to compact yet",
        ))),
        Some(keep) => work.summarize(reason, keep.as_deref()).await,
    };
    let spent = work.spent;
    let (outcome, failed) = match done {
        Ok(summary) => {
            let outcome = Outcome::Completed {
                summary,
                keep: kept.flatten(),
                model,
            };
            (outcome, None)
        }
        Err(halt) => {
            let stop = match halt {
                Halt::Stop(stop) => stop,
                Halt::Failure(Failure(_, body)) if body["_tag"] == "ProviderRequestError" => {
                    let message = match body["reason"].as_str() {
                        Some("output_limit") => "Compaction summary reached the output token limit",
                        _ => body["message"].as_str().unwrap_or_default(),
                    };
                    stop("compaction.failed", message)
                }
                Halt::Failure(failure) => return Err(failure),
            };
            let failure = told(stop.kind, &stop.message);
            let outcome = Outcome::Failed {
                kind: stop.kind,
                message: stop.message,
            };
            (outcome, Some(failure))
        }
    };
    let owner = sid.to_owned();
    let closed = host.persist(move |db| {
        db.end_compaction(&owner, &mid, outcome, &spent)
            .map_err(|_| unavailable())
    });
    let (record, body) = closed.await?;
    host.feed.committed(sid, record, body);
    match failed {
        Some(failure) if reason != Reason::Manual => Err(failure),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arccode_server::compaction::Checkpoint;

    fn message(role: &str, text: String) -> Value {
        json!({"role":role,"content":text})
    }

    #[test]
    fn the_room_left_for_a_reply_follows_the_window() {
        let settings = Settings::default();
        assert_eq!(settings.ceiling(200_000), 170_000);
        assert_eq!(settings.ceiling(64_000), 48_000);
        assert_eq!(settings.ceiling(8_000), 6_800);
        let with = |buffer: Value| {
            let buffer = serde_json::from_value(buffer).ok();
            Settings { buffer, ..settings }.ceiling(100_000)
        };
        assert_eq!(with(json!("20%")), 80_000);
        assert_eq!(with(json!(30_000)), 70_000);
        assert_eq!(with(json!(300_000)), 84_000);
        for wrong in [json!("0%"), json!("100%"), json!("12"), json!(-1)] {
            assert!(serde_json::from_value::<Buffer>(wrong).is_err());
        }
    }

    #[test]
    fn the_oldest_exchanges_are_shortened_first() {
        let mut step = Step {
            checkpoint: Some(Checkpoint {
                summary: "known".into(),
                recent: "kept".into(),
                unanswered: false,
            }),
            ..Step::default()
        };
        step.messages.push(message("user", "unused".into()));
        for name in ["one", "two", "three"] {
            step.messages.push(message("user", name.into()));
            step.messages.push(message("tool", name.repeat(4000)));
        }
        let end = step.messages.len();
        let text = |room| {
            let shown = transcript(&step, end, room)?;
            assert!(shown[0]["content"].as_str().unwrap().contains("known"));
            Some(shown[1]["content"].as_str().unwrap().to_owned())
        };
        let whole = text(u64::MAX).unwrap();
        assert!(whole.starts_with("kept\n\n[User]: one\n[Tool result]: oneone"));
        let cut = text(9_500).unwrap();
        assert_eq!(cut.matches("characters omitted").count(), 1);
        assert!(cut.contains(&"three".repeat(4000)));
        // Even the smallest text keeps the newest exchange.
        let least = text(75).unwrap();
        assert!(least.contains("[User]: three"), "{least}");
        assert!(text(20).is_none());
    }

    #[test]
    fn a_summary_uses_its_headings() {
        assert!(filled("text\n ## Objective \n- a"));
        assert!(!filled("## Goal\n- a"));
    }
}
