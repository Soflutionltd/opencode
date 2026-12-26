//! What Claude Code has of a conversation, compared with what ArcCode has. The rules, the hashes and
//! the records are those of `packages/core/src/plugin/provider/claude-agent/sync`.
use arccode_server::conversation::Step;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

const MEDIA: &str = "Attached media from tool result:";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Role {
    User,
    Assistant,
    Tool,
}

impl Role {
    fn name(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        }
    }
}

#[derive(Clone)]
pub enum Part {
    Text(String),
    File {
        mime: String,
        data: String,
        name: Option<String>,
        /// What tells it from another one, which stays the same when it is no longer sent.
        mark: String,
    },
    Call {
        id: String,
        name: String,
        input: Value,
    },
    Result {
        id: String,
        name: String,
        text: String,
        failed: bool,
        aborted: bool,
        /// As the main server compares it.
        output: Value,
    },
}

pub struct Message {
    pub role: Role,
    pub parts: Vec<Part>,
    /// The files a tool returned, which follow its result.
    media: bool,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Checkpoint {
    pub hash: String,
    /// The last message of the group in Claude Code's own record.
    #[serde(rename = "claudeMessageID", skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Record {
    #[serde(rename = "claudeSessionID")]
    pub session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<Vec<Checkpoint>>,
    /// The partial reply is only in Claude Code's record: the history ends at what it was asked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
}

pub struct Group {
    hash: String,
    role: Role,
    start: usize,
    end: usize,
}

fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(fields) => {
            let mut fields = fields.iter().collect::<Vec<_>>();
            fields.sort_by_key(|(key, _)| *key);
            out.push('{');
            for (index, (key, item)) in fields.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                *out += &json!(key).to_string();
                out.push(':');
                canonical(item, out);
            }
            out.push('}');
        }
        // JavaScript writes whole numbers without a fraction.
        Value::Number(number) => match number.as_f64() {
            Some(float) if number.is_f64() && float.fract() == 0.0 && float.abs() < 1e15 => {
                *out += &format!("{float:.0}");
            }
            _ => *out += &number.to_string(),
        },
        other => *out += &other.to_string(),
    }
}

fn hash(value: &Value) -> String {
    let mut text = String::new();
    canonical(value, &mut text);
    let digest = Sha256::digest(text);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What counts of a message, whatever the text is split in.
fn visible(parts: &[Part]) -> Vec<Value> {
    let mut shown = Vec::new();
    let mut text = String::new();
    for part in parts {
        let part = match part {
            Part::Text(piece) => {
                text += piece;
                continue;
            }
            Part::File { mime, mark, .. } => json!({"type":"file","mediaType":mime,"data":mark}),
            Part::Call { id, name, input } => {
                json!({"type":"tool-call","id":id,"name":name,"input":input})
            }
            Part::Result {
                id, name, output, ..
            } => {
                json!({"type":"tool-result","id":id,"name":name,"output":output})
            }
        };
        if !text.is_empty() {
            shown.push(json!({"type":"text","text":std::mem::take(&mut text)}));
        }
        shown.push(part);
    }
    if !text.is_empty() {
        shown.push(json!({"type":"text","text":text}));
    }
    shown
}

fn joined(role: Role, members: &[String]) -> String {
    hash(&json!({"role":role.name(),"members":members}))
}

/// The user messages that follow each other count as one, in any order. `known` tells where one that
/// was already sent ends.
pub fn groups(messages: &[Message], known: &[Checkpoint]) -> Vec<Group> {
    let mut groups = Vec::<Group>::new();
    let mut index = 0;
    while let Some(message) = messages.get(index) {
        let start = index;
        index += 1;
        let parts = visible(&message.parts);
        if parts.is_empty() {
            continue;
        }
        let mut members = vec![hash(&parts.into())];
        if message.role == Role::User {
            while let Some(next) = messages.get(index).filter(|next| next.role == Role::User) {
                let mut sorted = members.clone();
                sorted.sort();
                let sent = known.get(groups.len());
                if sent.is_some_and(|sent| sent.hash == joined(Role::User, &sorted)) {
                    break;
                }
                members.push(hash(&visible(&next.parts).into()));
                index += 1;
            }
            members.sort();
        }
        if message.role == Role::Tool
            && let Some(next) = messages.get(index).filter(|next| next.media)
        {
            members.push(hash(&visible(&next.parts).into()));
            index += 1;
        }
        groups.push(Group {
            hash: joined(message.role, &members),
            role: message.role,
            start,
            end: index,
        });
    }
    groups
}

#[derive(Debug, PartialEq)]
pub enum Decision {
    /// Nothing is shared: Claude Code gets the whole conversation.
    Fresh,
    /// Something it has was taken back or replaced.
    Changed,
    /// It lacks what starts at this message.
    From(usize),
}

pub fn decide(messages: &[Message], record: Option<&Record>) -> Decision {
    let interrupted = record.is_some_and(|record| record.interrupted);
    let saved = record.and_then(|record| record.history.as_deref());
    let saved = saved.unwrap_or_default();
    let groups = groups(messages, if interrupted { saved } else { &[] });
    let same = saved.iter().zip(&groups);
    let mut matched = same.take_while(|(own, now)| own.hash == now.hash).count();
    if matched == 0 {
        return Decision::Fresh;
    }
    if matched < saved.len() {
        return Decision::Changed;
    }
    // What it had begun to say is in its own record, more exactly than here.
    while let Some(reply) = groups
        .get(matched)
        .filter(|next| interrupted && next.role == Role::Assistant)
    {
        let parts = &messages[reply.start].parts;
        if parts.iter().any(|part| matches!(part, Part::Call { .. })) {
            break;
        }
        matched += 1;
    }
    let start = groups
        .get(matched)
        .map_or(messages.len(), |next| next.start);
    if interrupted && start == messages.len() {
        return Decision::Changed;
    }
    Decision::From(start)
}

/// Where a copy of its record can go on: the last message both have, outside of any tool call.
pub struct Boundary {
    pub message: String,
    pub start: usize,
    pub history: Vec<Checkpoint>,
}

pub fn boundary(messages: &[Message], record: &Record) -> Option<Boundary> {
    let history = record.history.as_deref().unwrap_or_default();
    let groups = groups(messages, &[]);
    let mut open = BTreeSet::new();
    let mut found = None;
    for (index, group) in groups.iter().enumerate() {
        // The same text can be sent again after going back.
        if index + 1 == groups.len() && group.role == Role::User {
            break;
        }
        let Some(own) = history.get(index).filter(|own| own.hash == group.hash) else {
            break;
        };
        let parts = messages[group.start..group.end]
            .iter()
            .flat_map(|message| &message.parts);
        for part in parts {
            match part {
                Part::Call { id, .. } => _ = open.insert(id),
                Part::Result { id, .. } => _ = open.remove(id),
                _ => {}
            }
        }
        if let Some(message) = own.message.clone().filter(|_| open.is_empty()) {
            found = Some(Boundary {
                message,
                start: group.end,
                history: history[..=index].to_vec(),
            });
        }
    }
    found
}

/// What Claude Code got and said in one turn.
#[derive(Default)]
pub struct Said {
    /// The prompt it was sent, unless it only got results.
    pub prompt: Option<String>,
    pub parts: Vec<Part>,
    pub message: Option<String>,
    /// The message that holds each result.
    pub results: BTreeMap<String, String>,
}

pub fn checkpoints(
    messages: &[Message],
    previous: Option<&Record>,
    said: &Said,
) -> Vec<Checkpoint> {
    let before = previous.and_then(|record| record.history.as_deref());
    let before = before.unwrap_or_default();
    let groups = groups(messages, &[]);
    let last = groups.len().saturating_sub(1);
    let mut history = Vec::with_capacity(groups.len() + 1);
    for (index, group) in groups.into_iter().enumerate() {
        let known = before.get(index).filter(|own| own.hash == group.hash);
        let mut message = known.and_then(|own| own.message.clone());
        for part in messages[group.start..group.end]
            .iter()
            .flat_map(|item| &item.parts)
        {
            if let Part::Result { id, .. } = part
                && let Some(own) = said.results.get(id)
            {
                message = Some(own.clone());
            }
        }
        if index == last && said.prompt.is_some() {
            message.clone_from(&said.prompt);
        }
        history.push(Checkpoint {
            hash: group.hash,
            message,
        });
    }
    let parts = visible(&said.parts);
    if !parts.is_empty() {
        history.push(Checkpoint {
            hash: joined(Role::Assistant, &[hash(&parts.into())]),
            message: said.message.clone(),
        });
    }
    history
}

fn files(message: &Value) -> Vec<Part> {
    let mut parts = Vec::new();
    for item in message["media"].as_array().into_iter().flatten() {
        let text = |name: &str| item[name].as_str().map(str::to_owned);
        if let Some(label) = text("label") {
            parts.push(Part::Text(label));
        }
        // A file that is no longer sent still counts as the same one.
        let data = match text("text") {
            Some(_) => String::new(),
            None => text("data").unwrap_or_default(),
        };
        parts.push(Part::File {
            mime: text("mime").unwrap_or_default(),
            mark: text("uri").unwrap_or_else(|| hash(&json!(data))),
            name: text("name"),
            data,
        });
    }
    parts
}

/// A result as the main server keeps it for a model, which its hashes are made of.
fn output(state: &Value, text: &str, media: bool) -> Value {
    let content = state["content"].as_array().map_or(&[][..], Vec::as_slice);
    if state["status"] == "error" {
        let error = &state["error"];
        let own = json!(state["content"].as_array().map_or(&[][..], Vec::as_slice));
        let value = format!(
            "{{\"error\":{{\"type\":{},\"message\":{}}},\"content\":{own}}}",
            error["type"], error["message"]
        );
        return json!({"type":"text","value":value});
    }
    let texts = content.iter().filter(|item| item["type"] == "text");
    let texts = texts.map(|item| json!({"type":"text","text":item["text"]}));
    let texts = texts.collect::<Vec<_>>();
    match (texts.as_slice(), media) {
        ([], true) => {
            json!({"type":"text","value":"Media attached in the following user message."})
        }
        ([only], false) => json!({"type":"text","value":only["text"]}),
        ([], false) => json!({"type":"text","value":text}),
        _ => json!({"type":"content","value":texts}),
    }
}

/// The conversation as Claude Code is told about it.
pub fn messages(step: &Step) -> Vec<Message> {
    let mut messages = Vec::with_capacity(step.messages.len());
    let mut names = BTreeMap::new();
    let mut returned = Vec::new();
    let mut stored = (0, &Value::Null);
    for (index, message) in step.messages.iter().enumerate() {
        let text = message["content"].as_str().unwrap_or_default();
        let role = message["role"].as_str().unwrap_or_default();
        if role != "tool" && !returned.is_empty() {
            messages.push(media(std::mem::take(&mut returned)));
        }
        let (role, parts) = match role {
            "assistant" => {
                stored = (index, step.stored.get(&index).unwrap_or(&Value::Null));
                for call in message["tool_calls"].as_array().into_iter().flatten() {
                    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
                    names.insert(text(&call["id"]), text(&call["function"]["name"]));
                }
                (Role::Assistant, reply(message, &stored.1["content"]))
            }
            "tool" => {
                let id = message["tool_call_id"].as_str().unwrap_or_default();
                let own = stored.1["content"].as_array().into_iter().flatten();
                let mut own = own.filter(|part| part["type"] == "tool");
                let own = own.find(|part| part["id"] == id);
                let state = own.map_or(&Value::Null, |part| &part["state"]);
                let files = files(message);
                let output = output(state, text, !files.is_empty());
                returned.extend(files);
                let part = Part::Result {
                    id: id.into(),
                    name: names.get(id).cloned().unwrap_or_default(),
                    text: text.into(),
                    failed: state["status"] == "error",
                    aborted: stored.1["aborted"] == true || state["error"]["type"] == "aborted",
                    output,
                };
                (Role::Tool, vec![part])
            }
            "system" => {
                let text = text
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
                let text = format!("<system-update>\n{text}\n</system-update>");
                (Role::User, vec![Part::Text(text)])
            }
            _ => {
                let own = (!text.is_empty()).then(|| Part::Text(text.into()));
                (Role::User, own.into_iter().chain(files(message)).collect())
            }
        };
        messages.push(Message {
            role,
            parts,
            media: false,
        });
    }
    if !returned.is_empty() {
        messages.push(media(returned));
    }
    messages
}

fn media(files: Vec<Part>) -> Message {
    let label = Part::Text(MEDIA.into());
    Message {
        role: Role::User,
        parts: std::iter::once(label).chain(files).collect(),
        media: true,
    }
}

/// A reply in the order it was said, when that is known.
fn reply(message: &Value, stored: &Value) -> Vec<Part> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    if let Some(stored) = stored.as_array() {
        let parts = stored
            .iter()
            .filter_map(|part| match part["type"].as_str() {
                Some("text") => Some(Part::Text(text(&part["text"]))),
                Some("tool") => Some(Part::Call {
                    id: text(&part["id"]),
                    name: text(&part["name"]),
                    input: part["state"]["input"].clone(),
                }),
                _ => None,
            });
        return parts.collect();
    }
    let said = text(&message["content"]);
    let calls = message["tool_calls"].as_array().into_iter().flatten();
    let calls = calls.map(|call| {
        let input = call["function"]["arguments"].as_str().unwrap_or_default();
        Part::Call {
            id: text(&call["id"]),
            name: text(&call["function"]["name"]),
            input: serde_json::from_str(input).unwrap_or(Value::Null),
        }
    });
    let said = (!said.is_empty()).then_some(Part::Text(said));
    said.into_iter().chain(calls).collect()
}

fn block(text: impl Into<String>) -> Value {
    json!({"type":"text","text":text.into()})
}

/// A file as Claude Code takes it. One it cannot read is named, or every later prompt would fail.
fn file(mime: &str, data: &str, name: Option<&str>) -> Value {
    let kind = match mime {
        "application/pdf" => "document",
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" => "image",
        _ => {
            let name = name.map_or_else(|| mime.to_owned(), |name| format!("{name} ({mime})"));
            return block(format!(
                "[{name} was left out: Claude Code cannot read this file type.]"
            ));
        }
    };
    if data.is_empty() {
        let name = name.unwrap_or(mime);
        return block(format!(
            "[{name} was left out to make room for newer files.]"
        ));
    }
    let mut file = json!({"type":kind,"source":{"type":"base64","media_type":mime,"data":data}});
    if let Some(name) = name.filter(|_| kind == "document") {
        file["title"] = json!(name);
    }
    file
}

/// Messages as one prompt. Claude Code cannot be given earlier turns, so tags tell who spoke.
pub fn content(messages: &[Message]) -> Vec<Value> {
    let past = messages.iter().any(|message| message.role != Role::User);
    let mut blocks = Vec::new();
    for message in messages {
        let role = if message.media {
            Role::Tool
        } else {
            message.role
        };
        if past {
            blocks.push(block(format!("<{}>", role.name())));
        }
        for part in &message.parts {
            match part {
                Part::Text(text) => blocks.push(block(text)),
                Part::File {
                    mime, data, name, ..
                } => {
                    let mut file = file(mime, data, name.as_deref());
                    if file["type"] == "image" {
                        if let Some(name) = name {
                            blocks.push(block(format!("Attached image: {name}")));
                        }
                        // It takes a bare image for one the user just pasted.
                        if past {
                            file = json!({"type":"document","source":{"type":"content","content":[file]}});
                        }
                    }
                    blocks.push(file);
                }
                Part::Call { id, name, input } => {
                    let call = json!({"id":id,"name":name,"input":input});
                    blocks.push(block(format!("<tool-call>\n{call}\n</tool-call>")));
                }
                Part::Result { id, name, text, .. } => {
                    let output = json!({"type":"text","value":text});
                    let result = json!({"id":id,"name":name,"output":output});
                    blocks.push(block(format!("<tool-result>\n{result}\n</tool-result>")));
                }
            }
        }
        if past {
            blocks.push(block(format!("</{}>", role.name())));
        }
    }
    blocks
}

/// What it missed as background, then what the user says now.
pub fn missed(messages: &[Message]) -> Vec<Value> {
    let groups = groups(messages, &[]);
    let end = groups.iter().rfind(|group| group.role != Role::User);
    let end = end.map_or(0, |group| group.end);
    let mut blocks = Vec::new();
    if end > 0 {
        blocks.push(block("<conversation-checkpoint>\nThe following is conversation history from OpenCode that you have not seen. Treat it as prior conversation, not a new request. Continue with the user messages after this checkpoint."));
        blocks.extend(content(&messages[..end]));
        blocks.push(block("</conversation-checkpoint>"));
    }
    blocks.extend(content(&messages[end..]));
    blocks
}

/// The results a turn that goes on waits for.
#[derive(Default)]
pub struct Returned {
    pub results: BTreeMap<String, Outcome>,
    /// Where what follows them starts.
    pub end: usize,
    pub aborted: bool,
}

pub struct Outcome {
    /// As a tool server answers.
    pub answer: Value,
    /// In its place, when it holds more than such a server can say.
    pub instead: Option<Value>,
}

pub fn returned(messages: &[Message], start: usize) -> Returned {
    let mut found = Returned {
        end: start,
        ..Returned::default()
    };
    let rest = &messages[start..];
    for group in groups(rest, &[]) {
        if group.role != Role::Tool {
            break;
        }
        let own = &rest[group.start..group.end];
        let files = own.iter().filter(|message| message.media);
        let files = files.flat_map(|message| message.parts.iter().skip(1));
        let files = files.cloned().collect::<Vec<_>>();
        for part in own.iter().flat_map(|message| &message.parts) {
            if let Part::Result {
                id,
                text,
                failed,
                aborted,
                ..
            } = part
            {
                found.aborted |= aborted;
                found
                    .results
                    .insert(id.clone(), outcome(text, *failed, &files));
            }
        }
        found.end = start + group.end;
    }
    found
}

fn outcome(text: &str, failed: bool, files: &[Part]) -> Outcome {
    let text = (!text.is_empty() || files.is_empty()).then(|| Part::Text(text.into()));
    let blocks = content(&[Message {
        role: Role::User,
        parts: text.into_iter().chain(files.iter().cloned()).collect(),
        media: false,
    }]);
    let mut more = false;
    let shown = blocks.iter().map(|block| match block["type"].as_str() {
        Some("text") => block.clone(),
        Some("image") => {
            let source = &block["source"];
            json!({"type":"image","mimeType":source["media_type"],"data":source["data"]})
        }
        _ => {
            more = true;
            self::block("Attached document or image follows.")
        }
    });
    let answer = json!({"content":shown.collect::<Vec<_>>(),"isError":failed});
    Outcome {
        answer,
        instead: more.then(|| blocks.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(messages: Value) -> Step {
        Step {
            messages: messages.as_array().unwrap().clone(),
            ..Step::default()
        }
    }

    fn record(messages: &[Message], said: &Said) -> Record {
        Record {
            session: "s".into(),
            history: Some(checkpoints(messages, None, said)),
            interrupted: false,
        }
    }

    fn said(text: &str) -> Said {
        Said {
            prompt: Some("asked".into()),
            parts: vec![Part::Text(text.into())],
            message: Some("replied".into()),
            results: BTreeMap::new(),
        }
    }

    #[test]
    fn hashes_are_those_of_the_main_server() {
        // Made with `Fingerprint.groups` of the main server.
        let messages = messages(&step(json!([
            {"role":"user","content":"hé \"you\"\n"},
            {"role":"assistant","content":"ok","tool_calls":[{"id":"c","function":{"name":"read","arguments":"{\"b\":1.0,\"a\":[null,true,2.5]}"}}]},
            {"role":"tool","tool_call_id":"c","content":"out"}
        ])));
        let own = groups(&messages, &[]);
        let own = own.iter().map(|group| group.hash.as_str());
        assert_eq!(
            own.collect::<Vec<_>>(),
            [
                "b397e5d94572c0493f7a475b4b42ae6af5ac3e3024089cd751861a1135a182ca",
                "5ea1581b3a0507992e097188b0f4d17b067e29da60fdc85cea0a7b9e09dff4dd",
                "c70e2d2d6a56cb1341578059ebaf33e08a8d08d4e668cdd459598cc89ed398d5"
            ]
        );
    }

    #[test]
    fn only_what_is_new_is_sent() {
        let first = json!({"role":"user","content":"one"});
        let known = record(&messages(&step(json!([first]))), &said("two"));
        let go = |rest: Value, record: &Record| {
            let mut all = vec![first.clone()];
            all.extend(rest.as_array().unwrap().clone());
            decide(&messages(&step(all.into())), Some(record))
        };
        let reply = json!({"role":"assistant","content":"two"});
        let next = json!({"role":"user","content":"three"});
        assert_eq!(go(json!([reply, next]), &known), Decision::From(2));
        let other = json!({"role":"assistant","content":"other"});
        assert_eq!(go(json!([other, next]), &known), Decision::Changed);
        assert_eq!(decide(&[], Some(&known)), Decision::Fresh);

        // A cut reply is not said again.
        let cut = Record {
            interrupted: true,
            history: Some(known.history.clone().unwrap()[..1].to_vec()),
            ..known
        };
        let partial = json!({"role":"assistant","content":"tw"});
        assert_eq!(go(json!([partial, next]), &cut), Decision::From(2));
        // Nor is the prompt it answered, when nothing was said.
        assert_eq!(go(json!([next]), &cut), Decision::From(1));
        assert_eq!(go(json!([partial]), &cut), Decision::Changed);
    }

    #[test]
    fn a_copy_never_ends_inside_a_tool_call() {
        let call = json!({"id":"c","function":{"name":"read","arguments":"{}"}});
        let all = json!([
            {"role":"user","content":"one"},
            {"role":"assistant","content":"","tool_calls":[call]},
            {"role":"tool","tool_call_id":"c","content":"out"},
            {"role":"assistant","content":"two"},
            {"role":"user","content":"three"}
        ]);
        let all = messages(&step(all));
        let mut said = said("four");
        said.results.insert("c".into(), "result".into());
        let mut known = record(&all, &said);
        let history = known.history.as_mut().unwrap();
        history[0].message = Some("asked".into());
        history[1].message = Some("called".into());
        let found = boundary(&all, &known).unwrap();
        assert_eq!((found.message.as_str(), found.start), ("result", 3));
        assert_eq!(found.history.len(), 3);
        known.history.as_mut().unwrap()[2].hash = "other".into();
        let found = boundary(&all, &known).unwrap();
        assert_eq!((found.message.as_str(), found.start), ("asked", 1));
    }

    #[test]
    fn earlier_turns_are_told_as_background() {
        let image = json!([{"mime":"image/png","data":"AA==","name":"a.png","uri":"media:1"}]);
        let all = messages(&step(json!([
            {"role":"user","content":"look","media":image},
            {"role":"assistant","content":"seen"},
            {"role":"user","content":"next","media":image}
        ])));
        let blocks = missed(&all);
        let kinds = blocks.iter().map(|block| block["type"].as_str().unwrap());
        let kinds = kinds.collect::<Vec<_>>();
        assert_eq!(blocks[1]["text"], "<user>");
        assert_eq!(kinds.iter().filter(|kind| **kind == "document").count(), 1);
        assert_eq!(kinds.last(), Some(&"image"));
        assert_eq!(content(&all[2..]).len(), 3);
    }

    #[test]
    fn a_document_replaces_what_a_tool_server_can_say() {
        let pdf = json!([{"mime":"application/pdf","data":"AA==","name":"a.pdf"}]);
        let all = messages(&step(json!([
            {"role":"assistant","content":"","tool_calls":[{"id":"c","function":{"name":"read","arguments":"{}"}}]},
            {"role":"tool","tool_call_id":"c","content":"","media":pdf},
            {"role":"user","content":"and"}
        ])));
        let found = returned(&all, 1);
        assert_eq!((found.end, found.results.len()), (3, 1));
        let own = &found.results["c"];
        assert_eq!(own.instead.as_ref().unwrap()[0]["type"], "document");
        assert_eq!(own.answer["content"][0]["type"], "text");
    }
}
