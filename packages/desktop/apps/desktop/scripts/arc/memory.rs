//! Small stdio surface. Neither the personal vault nor conversation imports are exposed.
use memorypilot_core::{
    db::{Database, Memory, MemoryScope, NewMemory, RecallStore},
    embedding, secrets,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};
mod sealed;
mod transfer;

fn restricted(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().any(restricted),
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            matches!(key.as_str(), "enc" | "session_id" | "thread_id" | "window_id" | "transcript_id" | "conversation_id" | "sessionID" | "conversationID") || restricted(value)
        }),
        Value::String(text) => !secrets::findings(text).is_empty(),
        _ => false,
    }
}

/// The longest note to save, and the longest one brought over.
const NEW: usize = 4096;
const KEPT: usize = 16 * 1024;
/// What a search gives of a note, unless its details are asked for.
const SHOWN: usize = 1500;
const ORIGIN: &str = "project:";

/// Whether it is a note rather than a part of a conversation.
fn noted(text: &str, most: usize) -> bool {
    text.len() <= most && !text.lines().any(|line| {
        let line = line.trim_start().to_lowercase();
        ["user:", "assistant:", "system:", "utilisateur :", "assistant :", "<conversation", "<background-result"]
            .iter().any(|marker| line.starts_with(marker))
    })
}

fn visible(note: &Memory) -> bool {
    note.project.as_deref() == Some("workspace")
        && !matches!(note.kind.as_str(), "credential" | "session" | "transcript" | "transcript_chunk" | "conversation")
        && !note.tags.iter().any(|tag| tag == "transcript" || tag.starts_with("role:"))
        && !note.metadata.as_ref().is_some_and(restricted)
        && secrets::findings(&json!(note).to_string()).is_empty()
        && note.expires_at.as_ref().is_none_or(|date| chrono::DateTime::parse_from_rfc3339(date).is_ok_and(|at| at > chrono::Utc::now()))
        && noted(&note.content, KEPT)
}

/// The notes of no project, which nothing opens for the folder of a client. The engine keeps one
/// database for each process, so another one answers for these.
struct Common {
    database: PathBuf,
    child: Option<(Child, BufReader<ChildStdout>)>,
}

impl Common {
    fn start(&self) -> io::Result<(Child, BufReader<ChildStdout>)> {
        let home = self.database.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let mut child = Command::new(std::env::current_exe()?)
            .env_remove("MEMORYPILOT_COMMON")
            .env("MEMORYPILOT_DB", &self.database)
            .env("MEMORYPILOT_HOME", home)
            .env("HOME", home)
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let output = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        Ok((child, BufReader::new(output)))
    }

    fn call(&mut self, name: &str, args: Value) -> Result<Value, String> {
        let broken = |error: io::Error| format!("The common notes are unavailable: {error}");
        if self.child.is_none() {
            self.child = Some(self.start().map_err(broken)?);
        }
        let (child, output) = self.child.as_mut().ok_or("No common notes")?;
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
        let mut line = String::new();
        let sent = child.stdin.as_mut().ok_or(io::ErrorKind::BrokenPipe.into());
        let sent = sent.and_then(|input| writeln!(input, "{request}"));
        let read = sent.and_then(|()| output.read_line(&mut line));
        if !matches!(read, Ok(1..)) {
            self.child = None;
            return Err(broken(read.err().unwrap_or(io::ErrorKind::UnexpectedEof.into())));
        }
        let reply: Value = serde_json::from_str(&line).map_err(|error| error.to_string())?;
        let result = &reply["result"];
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        if result["isError"] != false {
            return Err(text.to_owned());
        }
        serde_json::from_str(text).map_err(|error| error.to_string())
    }
}

fn notes(db: &Database, common: Option<&mut Common>, name: &str, args: &Value) -> Result<Value, String> {
    let field = |key: &str| {
        args[key]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty() && v.len() <= 4096)
            .ok_or_else(|| format!("Invalid {key}"))
    };
    match name {
        "search_memory" => {
            let query = field("query")?;
            let limit = match args.get("limit") {
                None => 3,
                Some(value) => value
                    .as_u64()
                    .filter(|n| (1..=8).contains(n))
                    .ok_or("Invalid limit")?,
            };
            let details = match args.get("details") {
                None => false,
                Some(value) => value.as_bool().ok_or("Invalid details")?,
            };
            // MemoryPilot keys cached query vectors by model and database.
            // Only a cache miss needs to verify and load the model weights.
            let (hits, confidence) = db.search_at(
                chrono::Utc::now(), query, 16, Some("workspace"), None, None, None,
            )?;
            if embedding::model_is_down() || confidence.degraded.is_some() {
                return Err("The project embedding model is unavailable".into());
            }
            let hits = hits.into_iter().filter(|hit| !confidence.abstain && visible(&hit.memory));
            let own = hits.map(|hit| json!(hit)).collect::<Vec<_>>();
            let mut shared = Vec::new();
            if let Some(common) = common {
                let args = json!({"query":query,"limit":8,"details":true});
                let others = common.call("search_memory", args)?;
                for mut hit in others.as_array().cloned().unwrap_or_default() {
                    let tags = hit["memory"]["tags"].as_array().into_iter().flatten();
                    let origin = tags.filter_map(Value::as_str).find_map(|tag| tag.strip_prefix(ORIGIN));
                    hit["from"] = json!(origin.unwrap_or("every project"));
                    shared.push(hit);
                }
            }
            // The scores of two databases do not compare: each gives its best in turn, the project first.
            let (mut own, mut shared) = (own.into_iter(), shared.into_iter());
            let mut found = Vec::new();
            loop {
                let pair = [own.next(), shared.next()];
                if pair.iter().all(Option::is_none) {
                    break;
                }
                found.extend(pair.into_iter().flatten());
            }
            let mut seen = HashSet::new();
            found.retain(|hit| {
                let text = hit["memory"]["content"].as_str().unwrap_or_default();
                seen.insert(text.trim().to_owned())
            });
            found.truncate(limit as usize);
            if details {
                return Ok(json!(found));
            }
            let short = found.iter().map(|hit| {
                let text = hit["memory"]["content"].as_str().unwrap_or_default();
                let mut content = text.chars().take(SHOWN).collect::<String>();
                if content.len() < text.len() {
                    content.push_str("… (cut: search again with details)");
                }
                let mut own = json!({"memory":{"id":hit["memory"]["id"],"content":content}});
                if sealed::marked(&hit["memory"]["tags"]) {
                    own["secret"] = json!("Masked. reveal_secret gives the value.");
                }
                if hit["from"].is_string() {
                    own["from"] = hit["from"].clone();
                }
                own
            });
            Ok(short.collect())
        }
        "add_memory" => {
            let content = field("content")?;
            if !noted(content, NEW) {
                return Err("Too long, or the text of a conversation".into());
            }
            let everywhere = match args.get("everywhere") {
                None => false,
                Some(value) => value.as_bool().ok_or("Invalid everywhere")?,
            };
            if everywhere {
                let common = common.ok_or("This project keeps its notes to itself")?;
                return common.call("add_memory", json!({"content":content}));
            }
            embedding::prefetch()?;
            // A secret is never written as it is: the note says what it is for, and its value is sealed.
            let hidden = sealed::hide(content)?;
            let shown = hidden.as_ref().map_or(content, |(shown, _)| shown);
            let tags = hidden.iter().map(|_| sealed::TAG.to_owned()).collect::<Vec<_>>();
            let (note, _) = db.add_memory(&NewMemory {
                content: shown,
                kind: "fact",
                project: Some("workspace"),
                tags: &tags,
                source: "ArcCode",
                importance: 3,
                expires_at: None,
                metadata: None,
                scope: &MemoryScope::default(),
            })?;
            if let Some((shown, value)) = &hidden {
                if note.content != *shown {
                    return Err("A similar note exists, so the secret was not saved. Say more precisely what it is for.".into());
                }
                sealed::keep(&note.id, value)?;
            }
            // add_memory already scheduled this row. Do not run a second, full
            // backfill that competes for the same inference session.
            let deadline = Instant::now() + Duration::from_secs(5);
            while !db.memory_vectors(&[&note.id]).contains_key(&note.id) {
                if embedding::model_is_down() || Instant::now() >= deadline {
                    return Ok(json!({
                        "id": note.id, "saved": true, "indexed": false,
                        "warning": "Note saved. Semantic indexing has not completed. Do not save it again."
                    }));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Ok(json!({ "id": note.id }))
        }
        "reveal_secret" => {
            let id = field("id")?;
            let found = sealed::open(id)?;
            match (found, common) {
                (Some(values), _) => Ok(json!({"id":id,"values":values})),
                (None, Some(common)) => common.call("reveal_secret", json!({"id":id})),
                (None, None) => Err("No secret is kept with this note".into()),
            }
        }
        _ => Err("Unknown memory operation".into()),
    }
}

fn main() -> Result<(), String> {
    if matches!(std::env::args().nth(1).as_deref(), Some("--stage-project" | "--stage-common" | "--compare-project" | "--merge-project")) {
        return transfer::stage().map_err(|error| error.to_string());
    }
    std::env::set_var("MEMORYPILOT_CROSS_RERANK", "0");
    std::env::set_var("MEMORYPILOT_EMBED_MODEL", "default");
    std::env::set_var("MEMORYPILOT_EMBED_POOL_SIZE", "1");
    if std::env::args().nth(1).as_deref() == Some(embedding::shared::WORKER) {
        return embedding::shared::serve().map_err(|error| error.to_string());
    }
    // Opening the database from Settings can also backfill missing vectors.
    embedding::shared::enable()?;
    let path = PathBuf::from(
        std::env::var_os("MEMORYPILOT_DB").ok_or("Missing project database")?,
    );
    let db = Database::open_at(&path)?;
    let common = std::env::var_os("MEMORYPILOT_COMMON").map(PathBuf::from);
    let mut common = common.map(|database| Common { database, child: None });
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines().map_while(Result::ok) {
        let request: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        let Some(id) = request.get("id") else {
            continue;
        };
        let params = &request["params"];
        let response = match request["method"].as_str().unwrap_or_default() {
            "initialize" => json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}},
                "serverInfo":{"name":"MemoryPilot","version":env!("CARGO_PKG_VERSION")}}),
            "ping" => json!({}),
            "tools/list" => {
                let scope = if common.is_some() {
                    "Search the saved notes of this project, and those that hold for every project."
                } else {
                    "Search saved notes in this project only."
                };
                let mut content = json!({"content":{"type":"string"}});
                if common.is_some() {
                    content["everywhere"] = json!({"type":"boolean","default":false,"description":"For what holds in every project, such as a preference of the user."});
                }
                json!({"tools":[
                {"name":"search_memory","description":scope,
                 "inputSchema":{"type":"object","properties":{"query":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":8,"default":3},"details":{"type":"boolean","description":"Include ranking and metadata."}},"required":["query"],"additionalProperties":false}},
                {"name":"add_memory","description":"Save a short fact that will still matter later: a decision, a preference, an identifier, a setup. A secret the user wants kept is encrypted, and searches only show what it is for: say so in the text, such as 'Staging admin password: …'. Never store transcripts.",
                 "inputSchema":{"type":"object","properties":content,"required":["content"],"additionalProperties":false}},
                {"name":"reveal_secret","description":"Give the value of a secret that a search showed masked, the latest first. Only when the task needs it: use it there, and never repeat it in a reply, a file or a note.",
                 "inputSchema":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"],"additionalProperties":false}}
            ]})},
            "tools/call" => {
                let value = notes(
                    &db,
                    common.as_mut(),
                    params["name"].as_str().unwrap_or_default(),
                    &params["arguments"],
                );
                json!({"isError":value.is_err(),"content":[{"type":"text","text":value.map(|v|v.to_string()).unwrap_or_else(|e|e)}]})
            }
            "list" if std::env::args().nth(1).as_deref() == Some("--settings") => {
                let (rows, total) = db.list_memories(
                    Some("workspace"),
                    None,
                    None,
                    100,
                    params["offset"].as_u64().unwrap_or(0) as usize,
                )?;
                let items = rows.iter().map(|note| {
                    if visible(note) { note.content.as_str() } else { "🔒" }
                }).collect::<Vec<_>>();
                json!({"items":items, "total":total})
            }
            _ => {
                writeln!(output,"{}",json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unknown method"}})).map_err(|e|e.to_string())?;
                continue;
            }
        };
        writeln!(
            output,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"result":response})
        )
        .map_err(|e| e.to_string())?;
        output.flush().map_err(|e| e.to_string())?;
    }
    Ok(())
}
