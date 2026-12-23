//! Small stdio surface. Neither the personal vault nor conversation imports are exposed.
use memorypilot_core::{db::{Database, MemoryScope, NewMemory}, embedding, secrets};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

fn notes(db: &Database, name: &str, args: &Value) -> Result<Value, String> {
    let field = |key: &str| args[key].as_str().map(str::trim).filter(|v| !v.is_empty() && v.len() <= 4096)
        .ok_or_else(|| format!("Invalid {key}"));
    match name {
        "search_memory" => {
            embedding::prefetch()?;
            let hits = db.search(field("query")?, 8, None, None, None, None)?;
            Ok(json!(hits))
        }
        "add_memory" => {
            let content = field("content")?;
            if !secrets::findings(content).is_empty() { return Err("Sensitive content refused".into()); }
            embedding::embed_text(content)?;
            let (note, _) = db.add_memory(&NewMemory {
                content, kind: "fact", project: Some("workspace"), tags: &[], source: "ArcCode",
                importance: 3, expires_at: None, metadata: None, scope: &MemoryScope::default(),
            })?;
            db.backfill_embeddings()?;
            Ok(json!({ "id": note.id }))
        }
        _ => Err("Unknown memory operation".into()),
    }
}

fn main() -> Result<(), String> {
    std::env::set_var("MEMORYPILOT_CROSS_RERANK", "0");
    let path = std::path::PathBuf::from(std::env::var_os("MEMORYPILOT_DB").ok_or("Missing project database")?);
    let db = Database::open_at(&path)?;
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines().map_while(Result::ok) {
        let request: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        let Some(id) = request.get("id") else { continue };
        let params = &request["params"];
        let response = match request["method"].as_str().unwrap_or_default() {
            "initialize" => json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}},
                "serverInfo":{"name":"MemoryPilot","version":env!("CARGO_PKG_VERSION")}}),
            "ping" => json!({}),
            "tools/list" => json!({"tools":[
                {"name":"search_memory","description":"Search saved notes in this project only.",
                 "inputSchema":{"type":"object","properties":{"query":{"type":"string"}},"required":["query"],"additionalProperties":false}},
                {"name":"add_memory","description":"Save a short project fact explicitly requested by the user. Never store transcripts or secrets.",
                 "inputSchema":{"type":"object","properties":{"content":{"type":"string"}},"required":["content"],"additionalProperties":false}}
            ]}),
            "tools/call" => {
                let value = notes(&db, params["name"].as_str().unwrap_or_default(), &params["arguments"]);
                json!({"isError":value.is_err(),"content":[{"type":"text","text":value.map(|v|v.to_string()).unwrap_or_else(|e|e)}]})
            }
            "list" if std::env::args().nth(1).as_deref() == Some("--settings") => {
                let (rows, total) = db.list_memories(None, None, None, 100, params["offset"].as_u64().unwrap_or(0) as usize)?;
                json!({"items":rows.iter().map(|m| &m.content).collect::<Vec<_>>(), "total":total})
            }
            _ => {
                writeln!(output,"{}",json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unknown method"}})).map_err(|e|e.to_string())?;
                continue
            }
        };
        writeln!(output,"{}",json!({"jsonrpc":"2.0","id":id,"result":response})).map_err(|e|e.to_string())?;
        output.flush().map_err(|e| e.to_string())?;
    }
    Ok(())
}
