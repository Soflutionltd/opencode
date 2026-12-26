//! What a tool or resource returned, as text and media a model can read.
use super::super::shell::Shells;
use arccode_tools::media::{Media, open};
use base64::{Engine, prelude::BASE64_STANDARD};
use serde_json::Value;

fn textual(mime: &str) -> bool {
    mime.starts_with("text/")
        || mime.ends_with("+json")
        || mime.ends_with("+xml")
        || matches!(
            mime,
            "application/json" | "application/xml" | "application/javascript" | "application/yaml"
        )
}

fn extension(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "application/pdf" => "pdf",
        "application/zip" => "zip",
        "audio/mpeg" => "mp3",
        "audio/wav" => "wav",
        _ => "bin",
    }
}

pub enum Part {
    Text(String),
    Media(Media),
}

/// Text stays text and media is shown. Anything else becomes a file the model's tools can open.
pub fn media(shells: &Shells, data: &str, kind: &str, uri: Option<&str>) -> Result<Part, String> {
    let label = uri.unwrap_or("content");
    let mime = kind.split(';').next().unwrap_or(kind).trim();
    let mime = mime.to_ascii_lowercase();
    let bytes = BASE64_STANDARD
        .decode(data)
        .map_err(|_| format!("The server returned invalid data for {label}"))?;
    if textual(&mime) {
        let text = String::from_utf8_lossy(&bytes);
        return Ok(Part::Text(format!("[Resource {label} ({kind})]\n{text}")));
    }
    // One that cannot be read is still a file.
    if let Ok(Some(media)) = open(bytes.clone(), uri.unwrap_or("MCP content")) {
        return Ok(Part::Media(media));
    }
    let file = shells
        .save(&bytes, extension(&mime))
        .map_err(|error| format!("Could not save {label}: {error}"))?;
    Ok(Part::Text(format!(
        "[Binary resource {label} ({kind}, {} bytes) saved to {}]",
        bytes.len(),
        file.display()
    )))
}

/// One block of a result.
pub fn block(shells: &Shells, block: &Value) -> Result<Option<Part>, String> {
    let text = |value: &Value| value.as_str().map(String::from);
    let kind = |value: &Value| text(&value["mimeType"]);
    let said = match block["type"].as_str() {
        Some("text") => text(&block["text"]),
        Some("image" | "audio") => {
            let data = block["data"].as_str().unwrap_or_default();
            let kind = kind(block).unwrap_or_default();
            return media(shells, data, &kind, None).map(Some);
        }
        Some("resource_link") => text(&block["uri"]),
        Some("resource") => {
            let resource = &block["resource"];
            match (text(&resource["text"]), &resource["blob"], kind(resource)) {
                (Some(text), ..) => Some(text),
                (None, Value::String(data), Some(kind)) => {
                    return media(shells, data, &kind, resource["uri"].as_str()).map(Some);
                }
                _ => text(&resource["uri"]),
            }
        }
        _ => None,
    };
    Ok(said.map(Part::Text))
}

/// The text of a result, and its media.
pub fn split(parts: Vec<Part>) -> (String, Vec<Media>) {
    let (mut texts, mut media) = (Vec::new(), Vec::new());
    for part in parts {
        match part {
            Part::Text(text) => texts.push(text),
            Part::Media(own) => media.push(own),
        }
    }
    (join(&texts), media)
}

/// Parts on lines of their own.
fn join(parts: &[String]) -> String {
    parts.iter().fold(String::new(), |mut joined, part| {
        if !joined.is_empty() && !joined.ends_with('\n') {
            joined.push('\n');
        }
        joined + part
    })
}
