//! Runs the calls models make to MCP servers, once they are approved.
use super::{
    Offer, Servers,
    content::{self, Part},
    hosted,
};
use crate::{
    Failure, Shared,
    access::Wanted,
    attach,
    builtin::{Halt, approve},
    interactive::{Call, skipped},
    unavailable,
};
use arccode_tools::media::Media;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

const LIST: &str = "opencode_list_mcp_resources";
const READ: &str = "opencode_read_mcp_resource";

/// Offered when a server has resources.
pub fn resource_tools() -> [Value; 2] {
    let tool = |name: &str, description: &str, parameters: Value| json!({"type":"function","function":{"name":name,"description":description,"parameters":parameters}});
    [
        tool(
            LIST,
            "List documents, records, and other data exposed by MCP servers. Use this when the user refers to something that is not a local file, such as a URI with a custom scheme, then load a match with opencode_read_mcp_resource. Each entry names the server to read it from. Templates are resources addressed by a parameter such as a record ID; fill in the uriTemplate placeholders before reading.",
            json!({"type":"object","properties":{"server":{"type":"string","description":"MCP server name as configured. Omit to list every server."}}}),
        ),
        tool(
            READ,
            "Read one MCP resource by server and URI. Not for local files. Oversized output is truncated automatically and the full content is saved to a file you can read.",
            json!({"type":"object","properties":{"server":{"type":"string","description":"The server field of the discovered resource."},"uri":{"type":"string","description":"Exact resource URI from discovery, an expanded uriTemplate, or the user."}},"required":["server","uri"]}),
        ),
    ]
}

#[derive(Deserialize)]
struct Which {
    server: Option<String>,
}

#[derive(Deserialize)]
struct Resource {
    server: String,
    uri: String,
}

fn parse<'a, T: Deserialize<'a>>(input: &'a Value) -> Result<T, Halt> {
    T::deserialize(input).map_err(|error| Halt::Refused(format!("Invalid tool input: {error}")))
}

/// The recorded state of a call, or nothing when it is not for an MCP server.
pub async fn execute(
    host: &Shared,
    sid: &str,
    mid: &str,
    offer: &Offer,
    call: &Call,
) -> Option<Result<Value, Failure>> {
    let servers = host.mcp.as_ref()?;
    let outcome = match offer.find(&call.name) {
        Some((server, tool)) => run(host, sid, mid, servers, call, server, tool).await,
        None if offer.resources && call.name == LIST => {
            let found = list(host, sid, mid, servers, call).await;
            found.map(|text| (text, vec![]))
        }
        None if offer.resources && call.name == READ => read(host, sid, mid, servers, call).await,
        None => return None,
    };
    let (text, media) = match outcome {
        Ok(found) => found,
        Err(Halt::Refused(reason)) => return Some(Ok(skipped(&call.input, &reason))),
        Err(Halt::Ended(failure)) => return Some(Err(failure)),
    };
    let shared = host.clone();
    let shown = tokio::task::spawn_blocking(move || shared.shells.show(text)).await;
    let shown = match shown {
        Ok(Ok(shown)) => shown,
        Ok(Err(error)) => {
            let reason = format!("The result could not be saved: {error}");
            return Some(Ok(skipped(&call.input, &reason)));
        }
        Err(_) => return Some(Err(unavailable())),
    };
    let (shown, file) = shown;
    let mut metadata = json!({"truncated":shown.truncated});
    if let Some(file) = file {
        metadata["outputPath"] = json!(file);
    }
    let text = (!shown.text.is_empty()).then(|| json!({"type":"text","text":shown.text}));
    let content = text.into_iter().chain(media.iter().map(attach::shown));
    let content = content.collect::<Vec<_>>();
    Some(Ok(
        json!({"status":"completed","input":call.input,"metadata":metadata,"content":content}),
    ))
}

async fn run(
    host: &Shared,
    sid: &str,
    mid: &str,
    servers: &Arc<Servers>,
    call: &Call,
    server: &str,
    tool: &str,
) -> Result<(String, Vec<Media>), Halt> {
    let about = json!({"input":call.input,"arcMcp":format!("{server}.{tool}")});
    let every = ["*".to_owned()];
    let wanted = Wanted {
        action: &call.name,
        resources: &every,
        save: &every,
        metadata: &about,
    };
    approve(host, sid, mid, call, &wanted).await?;
    let configured = servers.find(server).is_some();
    let (owner, client, limit) = match servers.clients.owner(server, tool, configured) {
        Some(client) => ("client", client, hosted::EXECUTION),
        None => {
            let (entry, client) = servers.ready(server).await.map_err(Halt::Refused)?;
            ("server", client, servers.limits(&entry).execution())
        }
    };
    let result = client.call(tool, &call.input, sid, limit).await;
    let result = result.map_err(|error| {
        Halt::Refused(format!(
            "MCP tool \"{tool}\" on {owner} \"{server}\" failed: {error}"
        ))
    })?;
    let structured = result.structured_content.as_ref();
    let mut parts = Vec::new();
    for block in &result.content {
        let block = serde_json::to_value(block).map_err(|_| unavailable())?;
        parts.extend(content::block(&host.shells, &block).map_err(Halt::Refused)?);
    }
    let (text, media) = content::split(parts);
    let text = match structured {
        Some(value) if text.trim().is_empty() => value.to_string(),
        _ => text,
    };
    let empty = text.trim().is_empty();
    if result.is_error == Some(true) {
        let reason = "MCP tool returned an error";
        return Err(Halt::Refused(if empty { reason.into() } else { text }));
    }
    let nothing = empty && media.is_empty();
    let text = if nothing { "(no output)".into() } else { text };
    Ok((text, media))
}

async fn list(
    host: &Shared,
    sid: &str,
    mid: &str,
    servers: &Arc<Servers>,
    call: &Call,
) -> Result<String, Halt> {
    let Which { server } = parse(&call.input)?;
    // Every name is checked, so rules for one server still apply.
    let names = match &server {
        Some(server) => vec![server.clone()],
        None => servers.all().iter().map(|item| item.name.clone()).collect(),
    };
    let wanted = Wanted {
        action: LIST,
        resources: &names,
        save: &names,
        metadata: &json!({}),
    };
    approve(host, sid, mid, call, &wanted).await?;
    let mut found = servers
        .catalog(server.as_deref())
        .await
        .map_err(Halt::Refused)?;
    // Views are for a client to draw, not for the model.
    for (list, key) in [("resources", "uri"), ("templates", "uriTemplate")] {
        if let Some(items) = found[list].as_array_mut() {
            items.retain(|item| {
                !item[key]
                    .as_str()
                    .is_some_and(|uri| uri.starts_with("ui://"))
            });
        }
    }
    Ok(found.to_string())
}

async fn read(
    host: &Shared,
    sid: &str,
    mid: &str,
    servers: &Arc<Servers>,
    call: &Call,
) -> Result<(String, Vec<Media>), Halt> {
    let Resource { server, uri } = parse(&call.input)?;
    let about = json!({"server":server,"uri":uri});
    let resources = [format!("{server}:{uri}")];
    let wanted = Wanted {
        action: READ,
        resources: &resources,
        save: &[format!("{server}:*")],
        metadata: &about,
    };
    approve(host, sid, mid, call, &wanted).await?;
    let failed = |error: String| {
        Halt::Refused(format!(
            "Unable to read MCP resource {server}:{uri}: {error}"
        ))
    };
    let (entry, client) = servers.ready(&server).await.map_err(failed)?;
    if !client.resources {
        return Err(failed("the server does not expose resources".into()));
    }
    let limit = servers.limits(&entry).execution();
    let result = client.read(&uri, limit).await.map_err(failed)?;
    let mut parts = Vec::new();
    for part in result["contents"].as_array().into_iter().flatten() {
        let own = part["uri"].as_str().unwrap_or(&uri);
        if let Some(text) = part["text"].as_str() {
            parts.push(Part::Text(format!("[Resource {own}]\n{text}")));
        } else if let Some(data) = part["blob"].as_str() {
            let kind = part["mimeType"].as_str();
            let kind = kind.unwrap_or("application/octet-stream");
            let text = content::media(&host.shells, data, kind, Some(own));
            parts.push(text.map_err(failed)?);
        }
    }
    if parts.is_empty() {
        parts.push(Part::Text("(no output)".into()));
    }
    Ok(content::split(parts))
}
