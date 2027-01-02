//! What takes the room in a conversation: the instructions, the tools, the messages, their files and
//! the results, as the next request carries them. Sizes are estimates, set right by what the provider
//! counted between two steps. No model is called.
use super::{
    Failure, Reply, Shared, generate, guidance, interactive, invalid, read::missing, unavailable,
};
use arccode_server::{
    claude, compaction,
    conversation::{STEERED, result_text},
    instructions::Guidance,
    moves, operations, peers,
    reading::{Read, Reading},
};
use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path as Folder};

const PROSE: f64 = 4.0;
/// Code, schemas and what goes through tools.
const DENSE: f64 = 3.5;
const RECENT: f64 = 3.1;
const SPLIT: &str = "\n\nInstructions from: ";
/// The most steps shown.
const STEPS: usize = 200;

#[derive(Deserialize)]
pub struct Asked {
    #[serde(rename = "topItems")]
    top: Option<usize>,
    #[serde(rename = "includeText")]
    text: Option<bool>,
}

#[derive(Deserialize)]
pub struct Whole {
    #[serde(rename = "includePrompt")]
    text: Option<bool>,
}

fn chars(text: &str) -> u64 {
    text.chars().count() as u64
}

fn tokens(chars: u64, each: f64) -> u64 {
    (chars as f64 / each).round() as u64
}

fn snip(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    words.chars().take(56).collect()
}

fn or(text: String, other: &str) -> String {
    if text.is_empty() { other.into() } else { text }
}

fn list(value: &Value) -> std::slice::Iter<'_, Value> {
    value.as_array().map_or(&[][..], Vec::as_slice).iter()
}

fn word<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or_default()
}

/// One thing a request carries.
struct Part {
    slot: &'static str,
    wire: String,
    role: &'static str,
    category: &'static str,
    title: String,
    chars: u64,
    tokens: u64,
    meta: Option<String>,
    origin: Value,
    text: Option<String>,
    /// The call it belongs to, and whether it is its result.
    call: Option<(String, bool)>,
    /// How many bytes, for a file.
    bytes: Option<u64>,
}

impl Part {
    fn show(&self, index: usize, offset: u64) -> Value {
        let mut shown = json!({"index":index,"slot":self.slot,"wire":self.wire,"role":self.role,"category":self.category,
            "title":self.title,"chars":self.chars,"tokens":self.tokens,"offsetTokens":offset,"ref":self.origin});
        if let Some(meta) = &self.meta {
            shown["meta"] = json!(meta);
        }
        if let Some(text) = &self.text {
            shown["text"] = json!(text);
        }
        shown
    }
}

/// What the provider counted for one request.
struct Counted {
    seq: i64,
    message: String,
    model: String,
    input: u64,
    output: u64,
    reasoning: u64,
    read: u64,
    write: u64,
}

impl Counted {
    fn prompt(&self) -> u64 {
        self.input + self.read + self.write
    }
}

enum Event {
    Part(Box<Part>),
    Step(Counted),
}

/// What is sent before the conversation.
struct Prompt {
    /// Whether it is what the next request starts with.
    live: bool,
    system: Vec<(&'static str, String, String, String)>,
    tools: Vec<(String, String)>,
}

impl Prompt {
    fn tools(&self) -> Option<Part> {
        let count = self.tools.len();
        if count == 0 {
            return None;
        }
        let texts = self.tools.iter().map(|(_, text)| text.as_str());
        let text = format!("[{}]", texts.collect::<Vec<_>>().join(","));
        let size = chars(&text);
        Some(Part {
            slot: "tools",
            wire: "tools.definitions[]".into(),
            role: "tools",
            category: "cm_catalog",
            title: format!("Tool definitions ({count})"),
            chars: size,
            tokens: tokens(size, DENSE),
            meta: Some(format!(
                "{count} {}",
                if count == 1 { "tool" } else { "tools" }
            )),
            origin: json!({"kind":"tools"}),
            text: Some(text),
            call: None,
            bytes: None,
        })
    }

    fn parts(&self) -> Vec<Part> {
        let system = self.system.iter().enumerate();
        let system = system.map(|(index, (category, source, label, text))| {
            let size = chars(text);
            let whole = source == "core/system" || source.starts_with("agent/");
            let kind = if whole { "system" } else { "instruction" };
            Part {
                slot: "system",
                wire: format!("system[{index}] · {source}"),
                role: "system",
                category,
                title: label.clone(),
                chars: size,
                tokens: tokens(size, density(source)),
                meta: None,
                origin: json!({"kind":kind,"source":source,"name":label}),
                text: Some(text.clone()),
                call: None,
                bytes: None,
            }
        });
        system.chain(self.tools()).collect()
    }
}

fn density(source: &str) -> f64 {
    match source {
        "core/codemode" => DENSE,
        _ => PROSE,
    }
}

fn bucket(source: &str) -> &'static str {
    match source {
        "core/codemode" => "cm_catalog",
        "core/mcp-guidance" => "mcp",
        "core/skill-guidance" => "skills",
        guidance::FILES => "agents_local",
        "" => "notices",
        _ => "baseline",
    }
}

/// Whether an instruction file holds for every project.
fn everywhere(file: &str, home: Option<&Folder>, own: Option<&Folder>) -> bool {
    let file = Folder::new(file);
    let hidden = |home| {
        let rest = file.strip_prefix(home).ok()?;
        let first = rest.components().next()?;
        Some(first.as_os_str().to_string_lossy().starts_with('.'))
    };
    own.is_some_and(|own| file.starts_with(own)) || home.and_then(hidden).unwrap_or(false)
}

/// What a call is about, and its name.
fn classify(part: &Value) -> (&'static str, String) {
    const FILES: [&str; 7] = ["read", "edit", "write", "patch", "grep", "glob", "list"];
    let (name, input) = (word(part, "name"), &part["state"]["input"]);
    let about = |input: &Value, names: &[&str]| {
        let found = names.iter().map(|name| word(input, name));
        found.into_iter().find(|text| !text.is_empty()).map(snip)
    };
    let path = ["path", "filePath", "pattern"];
    if name == "execute" {
        let calls = list(&part["state"]["metadata"]["toolCalls"]).collect::<Vec<_>>();
        let all = |names: &[&str]| {
            !calls.is_empty() && calls.iter().all(|call| names.contains(&word(call, "tool")))
        };
        let first = |names: &[&str]| calls.iter().find_map(|call| about(&call["input"], names));
        if all(&FILES) {
            return ("files", first(&path).unwrap_or(name.into()));
        }
        if all(&["shell"]) {
            return ("shell", first(&["command"]).unwrap_or(name.into()));
        }
        let tool = calls.first().map(|call| word(call, "tool"));
        let label = tool.map(|tool| format!("execute ({tool})"));
        return ("codemode", label.unwrap_or(name.into()));
    }
    let (category, names) = match name {
        "skill" => ("skills", &["id"][..]),
        "subagent" | "task" => ("agents", &["description"][..]),
        "shell" | "bash" => ("shell", &["command"][..]),
        name if FILES.contains(&name) => ("files", &path[..]),
        _ => ("codemode", &[][..]),
    };
    (category, about(input, names).unwrap_or(name.into()))
}

/// The messages in the order they are sent, each step before what it answered.
struct Walk<'a> {
    events: Vec<Event>,
    /// How many messages went before.
    sent: usize,
    home: Option<&'a Folder>,
    own: Option<&'a Folder>,
}

impl Walk<'_> {
    fn put(
        &mut self,
        role: &'static str,
        category: &'static str,
        title: String,
        size: (u64, u64),
        origin: Value,
    ) -> &mut Self {
        if size.1 > 0 {
            self.events.push(Event::Part(Box::new(Part {
                slot: "messages",
                wire: format!("messages[{}]", self.sent),
                role,
                category,
                title,
                chars: size.0,
                tokens: size.1,
                meta: None,
                origin,
                text: None,
                call: None,
                bytes: None,
            })));
        }
        self
    }

    fn text(
        &mut self,
        role: &'static str,
        category: &'static str,
        title: String,
        text: &str,
        origin: Value,
    ) {
        let size = chars(text);
        let each = if category == "shell" { DENSE } else { PROSE };
        self.put(role, category, title, (size, tokens(size, each)), origin);
    }

    fn media(&mut self, role: &'static str, read: &Read, origin: impl Fn(usize) -> Value) {
        for (index, item) in read.media.iter().enumerate() {
            let (mime, bytes) = (word(item, "mime"), item["bytes"].as_u64());
            let size = bytes.unwrap_or_default().div_ceil(3) * 4;
            let left = item["left"] == true;
            let cost = match interactive::kind(mime) {
                // A line stands for it.
                _ if left => 30,
                "image" => 1_500,
                "video" => size.div_ceil(500).max(1_500),
                "audio" => size.div_ceil(650),
                _ => 2_000,
            };
            let title = or(word(item, "name").into(), mime);
            self.put(role, "media", title, (0, cost), origin(index));
            if let Some(Event::Part(part)) = self.events.last_mut() {
                part.meta = Some(mime.into());
                part.bytes = bytes.filter(|_| !left);
            }
        }
    }

    fn user(&mut self, read: &Read) {
        let (own, data) = (&read.row.id, &read.row.data);
        let note = match peers::notice(&data["metadata"]) {
            Some(note) => note,
            None if data["metadata"]["steered"] == true => STEERED.into(),
            None => String::new(),
        };
        if !note.is_empty() {
            let origin = json!({"kind":"message","messageID":own});
            self.text("user", "notices", "notice".into(), &note, origin);
            self.sent += 1;
        }
        for (index, skill) in list(&data["skills"]).enumerate() {
            let name = word(skill, "name");
            let origin = json!({"kind":"message","messageID":own,"index":index,"name":name});
            self.text("user", "skills", name.into(), word(skill, "text"), origin);
        }
        let text = word(data, "text");
        let title = or(snip(text), "User message");
        let origin = json!({"kind":"message","messageID":own});
        self.text("user", "chat", title, text, origin);
        for (index, file) in list(&data["files"]).enumerate() {
            let (told, _) = arccode_server::attached::user(&json!({"files":[file]}));
            let name = or(word(file, "name").into(), "attachment");
            let origin = json!({"kind":"message","messageID":own,"index":index,"name":name});
            self.text("user", "files", name, &told, origin);
        }
        let media = &read.media;
        self.media("user", read, |index| {
            json!({"kind":"message","messageID":own,"index":index,"name":media[index]["name"].as_str().unwrap_or_default()})
        });
        self.sent += 1;
    }

    fn synthetic(&mut self, read: &Read) {
        let (own, data) = (&read.row.id, &read.row.data);
        let text = word(data, "text");
        let origin = json!({"kind":"message","messageID":own});
        let files = list(&data["metadata"]["instruction"]["paths"]);
        let files = files.filter_map(Value::as_str).collect::<Vec<_>>();
        if !files.is_empty() {
            let blocks = text.split(SPLIT).collect::<Vec<_>>();
            for (index, file) in files.iter().enumerate() {
                let category = match everywhere(file, self.home, self.own) {
                    true => "agents_global",
                    false => "agents_local",
                };
                let size = match blocks.len() == files.len() {
                    true => chars(blocks[index]),
                    false => chars(text) / files.len() as u64,
                };
                let size = (size, tokens(size, PROSE));
                self.put("user", category, (*file).into(), size, origin.clone());
            }
        } else {
            let source = word(&data["metadata"], "source");
            let category = match source {
                "subagent" => "agents",
                "codemode" => "codemode",
                "shell" => "shell",
                _ => "notices",
            };
            let title = or(
                word(data, "description").into(),
                &or(source.into(), "notice"),
            );
            self.text("user", category, title, text, origin);
        }
        self.media(
            "user",
            read,
            |index| json!({"kind":"message","messageID":own,"index":index}),
        );
        self.sent += 1;
    }

    fn assistant(&mut self, read: &Read, exact: bool) {
        let (own, data) = (&read.row.id, &read.row.data);
        let parts = data["content"].as_array().map_or(&[][..], Vec::as_slice);
        let calls = || parts.iter().filter(|part| part["type"] == "tool");
        let error = &data["error"];
        // As the model is told: one that failed is asked for again, unless its calls ran.
        if !error.is_null()
            && error["type"] != "aborted"
            && calls().all(|part| part["time"]["ran"].is_null())
        {
            return;
        }
        let used = &data["tokens"];
        let count = |value: &Value| value.as_u64().unwrap_or_default();
        let step = Counted {
            seq: read.row.seq,
            message: own.clone(),
            model: format!(
                "{}/{}",
                word(&data["model"], "providerID"),
                word(&data["model"], "id")
            ),
            input: count(&used["input"]),
            output: count(&used["output"]),
            reasoning: count(&used["reasoning"]),
            read: count(&used["cache"]["read"]),
            write: count(&used["cache"]["write"]),
        };
        let thought = step.reasoning;
        if step.prompt() > 0 {
            self.events.push(Event::Step(step));
        }
        let thoughts = parts
            .iter()
            .filter(|part| part["type"] == "reasoning")
            .count() as u64;
        // Only some providers are given their thoughts again.
        let again = exact || !data["replay"].is_null();
        for (index, part) in parts.iter().enumerate() {
            let origin = json!({"kind":"part","messageID":own,"index":index});
            let text = word(part, "text");
            if part["type"] == "text" && !text.trim().is_empty() {
                let title = or(snip(text), "Assistant reply");
                self.text("assistant", "chat", title, text, origin);
            } else if part["type"] == "reasoning" && again {
                let size = chars(text);
                let cost = match thought {
                    0 => tokens(size, PROSE),
                    thought => thought.div_ceil(thoughts),
                };
                let title = or(snip(text), "Encrypted thinking");
                self.put("assistant", "reasoning", title, (size, cost), origin);
            }
        }
        let call = |part: &Value| json!({"kind":"part","messageID":own,"partID":part["id"],"toolName":part["name"]});
        for part in calls() {
            let (category, title) = classify(part);
            let size = chars(word(part, "name")) + chars(&part["state"]["input"].to_string());
            let size = (size, tokens(size, DENSE));
            self.put("assistant", category, title, size, call(part));
            self.join(own, part, false);
        }
        self.sent += 1;
        let mut files = 0;
        for part in calls() {
            let (category, title) = classify(part);
            let size = chars(&result_text(part));
            if size > 0 {
                let size = (size, tokens(size, DENSE));
                self.put("tool", category, title, size, call(part));
                self.join(own, part, true);
            }
            let held = list(&part["state"]["content"]).filter(|item| item["type"] == "file");
            let held = held.count();
            let shown = read.media.iter().skip(files).take(held);
            let origin = call(part);
            let row = Read {
                row: compaction::Row {
                    seq: read.row.seq,
                    id: own.clone(),
                    kind: String::new(),
                    data: Value::Null,
                },
                media: shown.cloned().collect(),
            };
            self.media("tool", &row, |_| origin.clone());
            files += held;
            self.sent += 1;
        }
    }

    /// Makes what was just put a side of a call.
    fn join(&mut self, own: &str, part: &Value, result: bool) {
        if let Some(Event::Part(last)) = self.events.last_mut() {
            last.call = Some((format!("{own}:{}", word(part, "id")), result));
        }
    }

    fn all(mut self, reading: &Reading) -> Vec<Event> {
        let exact = reading.model["providerID"] == claude::ID;
        for read in &reading.rows {
            let (own, data) = (&read.row.id, &read.row.data);
            let origin = json!({"kind":"message","messageID":own});
            match read.row.kind.as_str() {
                "assistant" => self.assistant(read, exact),
                "user" => self.user(read),
                "synthetic" => self.synthetic(read),
                "compaction" => {
                    let Some(found) = &reading.checkpoint else {
                        continue;
                    };
                    let (all, recent) = (chars(&found.text()), chars(&found.recent));
                    let cost = tokens(all - recent, PROSE) + tokens(recent, RECENT);
                    let origin = json!({"kind":"compaction","messageID":own});
                    let title = "Compaction checkpoint".into();
                    self.put("user", "compaction", title, (all, cost), origin);
                    self.sent += 1;
                }
                "system" => {
                    let source = list(&data["metadata"]["instructionSources"]).next();
                    let source = source.and_then(Value::as_str).unwrap_or_default();
                    let title = or(source.into(), "system update");
                    self.text("system", bucket(source), title, word(data, "text"), origin);
                    self.sent += 1;
                }
                "skill" => {
                    let title = word(data, "name").into();
                    self.text("user", "skills", title, word(data, "text"), origin);
                    self.sent += 1;
                }
                "shell" => {
                    let title = or(snip(word(data, "command")), "shell");
                    self.text("user", "shell", title, &operations::told(data), origin);
                    self.sent += 1;
                }
                _ => {
                    let title = or(word(&data["location"], "directory").into(), "notice");
                    self.text("user", "notices", title, &moves::told(data), origin);
                    self.sent += 1;
                }
            }
        }
        self.events
    }
}

#[derive(Default)]
struct Bucket {
    items: Vec<Item>,
}

struct Item {
    id: String,
    label: String,
    chars: u64,
    /// What was sent to a tool and what came back, or all of it in the first.
    tokens: [u64; 2],
    origin: Value,
}

impl Item {
    fn total(&self) -> u64 {
        self.tokens[0] + self.tokens[1]
    }
}

type Buckets = BTreeMap<&'static str, Bucket>;

fn add(buckets: &mut Buckets, part: &Part, cost: u64) {
    let bucket = buckets.entry(part.category).or_default();
    let (id, side) = match &part.call {
        Some((call, result)) => (call.clone(), usize::from(*result)),
        None => (format!("{}:{}", part.wire, bucket.items.len()), 0),
    };
    let known = bucket.items.iter_mut().rev();
    let known = known
        .take(64)
        .find(|item| part.call.is_some() && item.id == id);
    if let Some(known) = known {
        known.tokens[side] += cost;
        known.chars += part.chars;
        return;
    }
    let mut own = [0, 0];
    own[side] = cost;
    bucket.items.push(Item {
        id,
        label: part.title.clone(),
        chars: part.chars,
        tokens: own,
        origin: part.origin.clone(),
    });
}

/// Providers forget older thoughts when the user writes again, so the request gets smaller.
fn forget(buckets: &mut Buckets, lost: u64) {
    let Some(bucket) = buckets.get_mut("reasoning") else {
        return;
    };
    let had = bucket.items.iter().map(Item::total).sum::<u64>();
    let kept = had.saturating_sub(lost) as f64 / had.max(1) as f64;
    for item in &mut bucket.items {
        item.tokens[0] = (item.tokens[0] as f64 * kept).round() as u64;
    }
    bucket.items.retain(|item| item.total() > 0);
}

fn heaviest(costs: &[u64], parts: &[&Part]) -> (Option<&'static str>, String) {
    let mut sums = BTreeMap::<&str, u64>::new();
    for (cost, part) in costs.iter().zip(parts) {
        *sums.entry(part.category).or_default() += cost;
    }
    let category = sums.into_iter().max_by_key(|(_, cost)| *cost);
    let title = costs.iter().zip(parts).max_by_key(|(cost, _)| **cost);
    let title = title.map(|(_, part)| part.title.clone());
    (category.map(|(name, _)| name), title.unwrap_or_default())
}

/// What the last request held, by kind.
fn attribute(prompt: &Prompt, events: &[Event], top: usize) -> Value {
    let mut buckets = Buckets::new();
    for part in prompt.parts() {
        add(&mut buckets, &part, part.tokens);
    }
    let last = events
        .iter()
        .rposition(|event| matches!(event, Event::Step(_)));
    let (mut steps, mut waiting, mut before) = (vec![], Vec::<&Part>::new(), None::<&Counted>);
    let (mut files, mut bytes, mut misses, mut spent) = (0, 0, 0, [0; 3]);
    for event in &events[..last.map_or(events.len(), |last| last + 1)] {
        let step = match event {
            Event::Part(part) => {
                files += u64::from(part.bytes.is_some());
                bytes += part.bytes.unwrap_or_default();
                waiting.push(part);
                continue;
            }
            Event::Step(step) => step,
        };
        let first = before.is_none_or(|before| before.model != step.model);
        let past = before.filter(|_| !first).map_or(0, Counted::prompt);
        let delta = step.prompt() as i64 - past as i64;
        if !first && delta < 0 {
            forget(&mut buckets, delta.unsigned_abs());
        }
        let guess = waiting.iter().map(|part| part.tokens).sum::<u64>();
        let ratio = delta as f64 / guess.max(1) as f64;
        // What the provider counted, unless something else changed too.
        let exact = !first && guess > 0 && (0.3..=3.0).contains(&ratio);
        let ratio = if exact { ratio } else { 1.0 };
        let costs = waiting
            .iter()
            .map(|part| (part.tokens as f64 * ratio).round() as u64);
        let costs = costs.collect::<Vec<_>>();
        for (part, cost) in waiting.iter().zip(&costs) {
            add(&mut buckets, part, *cost);
        }
        let (category, title) = heaviest(&costs, &waiting);
        let title = or(
            title,
            if first {
                "initial request"
            } else {
                "continuation"
            },
        );
        let mut shown = json!({"seq":step.seq,"messageID":step.message,"prompt":step.prompt(),"input":step.input,
            "output":step.output,"reasoning":step.reasoning,"cacheRead":step.read,"cacheWrite":step.write,"delta":delta,"label":title});
        if let Some(category) = category {
            shown["primary"] = json!(category);
        }
        steps.push(shown);
        for (sum, own) in spent.iter_mut().zip([step.input, step.read, step.write]) {
            *sum += own;
        }
        misses += u64::from(!first && step.read * 2 < step.prompt());
        waiting.clear();
        before = Some(step);
    }
    for part in waiting {
        add(&mut buckets, part, part.tokens);
    }
    let mut all = 0;
    let mut shown = Vec::new();
    for (id, mut bucket) in buckets {
        let side = |at: usize| bucket.items.iter().map(|item| item.tokens[at]).sum::<u64>();
        let sides = [side(0), side(1)];
        let total = sides[0] + sides[1];
        if total == 0 {
            continue;
        }
        all += total;
        let count = bucket.items.len();
        bucket
            .items
            .sort_by_key(|item| std::cmp::Reverse(item.total()));
        let items = bucket.items.iter().take(top).map(|item| {
            let mut own = json!({"id":item.id,"label":item.label,"tokens":item.total(),"chars":item.chars,"ref":item.origin});
            if id == "codemode" {
                own["inTok"] = json!(item.tokens[0]);
                own["outTok"] = json!(item.tokens[1]);
            }
            own
        });
        let items = items.collect::<Vec<_>>();
        let mut own = json!({"id":id,"tokens":total,"count":count,"items":items});
        if id == "codemode" {
            own["inTok"] = json!(sides[0]);
            own["outTok"] = json!(sides[1]);
        }
        shown.push((total, own));
    }
    shown.sort_by_key(|(total, _)| std::cmp::Reverse(*total));
    let now = before.map_or([0; 3], |step| [step.input, step.read, step.write]);
    let cache = |own: [u64; 3]| json!({"input":own[0],"cacheRead":own[1],"cacheWrite":own[2]});
    json!({
        "estimatedTotal":all,
        "window":{"measured":before.map_or(0, Counted::prompt),"limit":0,
            "lastOutput":before.map_or(0, |step| step.output),"lastReasoning":before.map_or(0, |step| step.reasoning)},
        "cache":{"last":cache(now),"session":cache(spent),"misses":misses},
        "media":{"count":files,"bytes":bytes},
        "buckets":shown.into_iter().map(|(_, own)| own).collect::<Vec<_>>(),
        "steps":steps.split_off(steps.len().saturating_sub(STEPS)),
    })
}

/// A conversation as it is now, with what goes before it.
struct Gathered {
    reading: Reading,
    prompt: Prompt,
    events: Vec<Event>,
    /// What the model reads at most, and when the conversation is summed up.
    window: Option<(u64, u64)>,
}

async fn gather(host: &Shared, sid: &str) -> Result<Gathered, Failure> {
    let owner = sid.to_owned();
    let found = host.read(move |db| {
        let reading = db.reading(&owner).map_err(|_| unavailable())?;
        let reading = reading.ok_or_else(|| missing(&owner))?;
        let told = db.baseline(&owner, guidance::render);
        Ok((reading, told.map_err(|_| unavailable())?))
    });
    let (reading, mut told) = found.await?;
    if told.is_empty() {
        let next = guidance::current(host, sid).await?;
        told = next.as_ref().map(Guidance::whole).unwrap_or_default();
    }
    told.sort_by_key(|(key, _)| guidance::place(key));
    let model = serde_json::from_value(reading.model.clone()).map_err(|_| invalid())?;
    // An account that is not connected any more leaves the conversation to read.
    let endpoint = generate::select(host, Some(model)).ok();
    let agent = host.setup.agents.find(&reading.agent);
    let home = host.tools.as_ref().and_then(|root| root.home.clone());
    let own = host.setup.instructions.directory.clone();
    let exact = reading.model["providerID"] == claude::ID;
    let mut prompt = Prompt {
        live: false,
        system: vec![],
        tools: vec![],
    };
    if let (Some(endpoint), Some(agent)) = (&endpoint, &agent) {
        let (tools, text) = interactive::kit(host, sid, endpoint, agent).await?;
        prompt.live = true;
        let role = agent.system.clone().filter(|text| !text.is_empty());
        let system = match role {
            Some(text) => Some((
                format!("agent/{}", agent.id),
                format!("Agent prompt: {}", agent.id),
                text,
            )),
            // Claude Code starts with its own, which it does not tell.
            None if exact => None,
            None => text.map(|text| ("core/system".into(), "Base harness prompt".into(), text)),
        };
        prompt
            .system
            .extend(system.map(|(source, label, text)| ("baseline", source, label, text)));
        prompt.tools = tools.definitions.iter().map(|tool| {
            let own = &tool["function"];
            let text = json!({"name":own["name"],"description":own["description"],"inputSchema":own["parameters"]});
            (word(own, "name").to_owned(), text.to_string())
        }).collect();
    }
    told.retain(|(key, _)| !(exact && super::claude::OWN.contains(&&**key)));
    for (key, text) in told {
        if key != guidance::FILES {
            let label = key.trim_start_matches("core/").trim_start_matches("api/");
            prompt
                .system
                .push((bucket(&key), key.to_string(), label.into(), text));
            continue;
        }
        let blocks = text.split(SPLIT).enumerate();
        for (index, block) in blocks {
            let block = match index {
                0 => block.to_owned(),
                _ => format!("{}{block}", SPLIT.trim_start()),
            };
            let file = block.lines().next().unwrap_or_default();
            let file = file.trim_start_matches(SPLIT.trim_start()).to_owned();
            let category = match everywhere(&file, home.as_deref(), own.as_deref()) {
                true => "agents_global",
                false => "agents_local",
            };
            prompt.system.push((category, key.to_string(), file, block));
        }
    }
    let window = endpoint.and_then(|endpoint| Some(endpoint.catalog.as_ref()?.window()));
    let window = window.filter(|window| *window > 0);
    let walk = Walk {
        events: vec![],
        sent: 0,
        home: home.as_deref(),
        own: own.as_deref(),
    };
    Ok(Gathered {
        events: walk.all(&reading),
        window: window.map(|window| (window, host.setup.compaction.ceiling(window))),
        reading,
        prompt,
    })
}

fn source(prompt: &Prompt) -> &'static str {
    if prompt.live { "live" } else { "estimated" }
}

pub async fn usage(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Query(asked): Query<Asked>,
) -> Reply {
    let top = asked.top.unwrap_or(12);
    if !(1..=50).contains(&top) {
        return Err(invalid());
    }
    let host = host.owner(&sid).await?;
    let found = gather(&host, &sid).await?;
    let (reading, prompt) = (&found.reading, &found.prompt);
    let mut shown = attribute(prompt, &found.events, top);
    shown["sessionID"] = json!(sid);
    shown["throughSeq"] = json!(reading.last);
    shown["compacted"] = json!(reading.compactions > 0);
    shown["compactionCount"] = json!(reading.compactions);
    if let Some((window, trigger)) = found.window {
        shown["window"]["limit"] = json!(window);
        shown["window"]["compactionTrigger"] = json!(trigger);
        shown["window"]["reserve"] = json!(window - trigger);
    }
    shown["window"]["model"] = reading.model.clone();
    let part = |source: &str, label: &str, text: &str, each: f64| {
        let size = chars(text);
        let mut own =
            json!({"label":label,"source":source,"chars":size,"tokens":tokens(size, each)});
        if asked.text == Some(true) {
            own["text"] = json!(text);
        }
        own
    };
    let system = prompt.system.iter();
    let system = system.map(|(_, source, label, text)| part(source, label, text, density(source)));
    let tools = prompt.tools.iter();
    let tools = tools.map(|(name, text)| part(&format!("tool/{name}"), name, text, DENSE));
    shown["prompt"] = json!({"source":source(prompt),"system":system.collect::<Vec<_>>(),"tools":tools.collect::<Vec<_>>()});
    Ok(Json(json!({"data":shown})))
}

/// The same in the order it is sent, without the texts of the messages.
pub async fn raw(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Query(asked): Query<Whole>,
) -> Reply {
    let host = host.owner(&sid).await?;
    let found = gather(&host, &sid).await?;
    let (mut parts, mut offset) = (Vec::new(), 0);
    let mut put = |part: &Part| {
        parts.push(part.show(parts.len(), offset));
        offset += part.tokens;
    };
    for mut part in found.prompt.parts() {
        part.text = part.text.filter(|_| asked.text == Some(true));
        put(&part);
    }
    let mut measured = 0;
    for event in &found.events {
        match event {
            Event::Part(part) => put(part),
            Event::Step(step) => measured = step.prompt(),
        }
    }
    Ok(Json(
        json!({"data":{"sessionID":sid,"throughSeq":found.reading.last,"source":source(&found.prompt),
        "model":found.reading.model,"measuredPrompt":measured,"parts":parts}}),
    ))
}
