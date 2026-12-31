//! Small stdio surface. Neither the personal vault nor conversation imports are exposed.
use memorypilot_core::{
    db::{Database, Memory, MemoryScope, NewMemory, RecallStore},
    embedding, secrets,
};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::time::{Duration, Instant};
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

fn safe_text(text: &str) -> bool {
    text.len() <= 4096 && !text.lines().any(|line| {
        let line = line.trim_start().to_lowercase();
        ["user:", "assistant:", "system:", "utilisateur :", "assistant :", "<conversation", "<background-result"]
            .iter().any(|marker| line.starts_with(marker))
    }) && secrets::findings(text).is_empty()
}

fn visible(note: &Memory) -> bool {
    note.project.as_deref() == Some("workspace")
        && !matches!(note.kind.as_str(), "credential" | "session" | "transcript" | "transcript_chunk" | "conversation")
        && !note.tags.iter().any(|tag| tag == "transcript" || tag.starts_with("role:"))
        && !note.metadata.as_ref().is_some_and(restricted)
        && secrets::findings(&json!(note).to_string()).is_empty()
        && note.expires_at.as_ref().is_none_or(|date| chrono::DateTime::parse_from_rfc3339(date).is_ok_and(|at| at > chrono::Utc::now()))
        && safe_text(&note.content)
}

fn notes(db: &Database, name: &str, args: &Value) -> Result<Value, String> {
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
            let (mut hits, confidence) = db.search_at(
                chrono::Utc::now(), query, 16, Some("workspace"), None, None, None,
            )?;
            if embedding::model_is_down() || confidence.degraded.is_some() {
                return Err("The project embedding model is unavailable".into());
            }
            if confidence.abstain {
                return Ok(json!([]));
            }
            let mut seen = std::collections::HashSet::new();
            hits.retain(|hit| {
                let note = &hit.memory;
                visible(note) && seen.insert(note.content.trim().to_owned())
            });
            hits.truncate(limit as usize);
            if details {
                return Ok(json!(hits));
            }
            Ok(Value::Array(
                hits.into_iter()
                    .map(|hit| json!({"memory":{"id":hit.memory.id,"content":hit.memory.content}}))
                    .collect(),
            ))
        }
        "add_memory" => {
            let content = field("content")?;
            if !safe_text(content) {
                return Err("Sensitive content or conversation text refused".into());
            }
            embedding::prefetch()?;
            let (note, _) = db.add_memory(&NewMemory {
                content,
                kind: "fact",
                project: Some("workspace"),
                tags: &[],
                source: "ArcCode",
                importance: 3,
                expires_at: None,
                metadata: None,
                scope: &MemoryScope::default(),
            })?;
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
        _ => Err("Unknown memory operation".into()),
    }
}

fn main() -> Result<(), String> {
    if matches!(std::env::args().nth(1).as_deref(), Some("--stage-project" | "--compare-project" | "--merge-project")) {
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
    let path = std::path::PathBuf::from(
        std::env::var_os("MEMORYPILOT_DB").ok_or("Missing project database")?,
    );
    let db = Database::open_at(&path)?;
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
            "tools/list" => json!({"tools":[
                {"name":"search_memory","description":"Search saved notes in this project only.",
                 "inputSchema":{"type":"object","properties":{"query":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":8,"default":3},"details":{"type":"boolean","description":"Include ranking and metadata."}},"required":["query"],"additionalProperties":false}},
                {"name":"add_memory","description":"Save a short project fact explicitly requested by the user. Never store transcripts or secrets.",
                 "inputSchema":{"type":"object","properties":{"content":{"type":"string"}},"required":["content"],"additionalProperties":false}}
            ]}),
            "tools/call" => {
                let value = notes(
                    &db,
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
