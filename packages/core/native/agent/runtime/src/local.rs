//! Local chat completions. Callers resolve the model from a private allowlist.
use reqwest::Url;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Debug)]
pub enum Failure {
    Status(u16),
    ContentFilter,
    Transport,
    Format,
}

pub async fn generate(port: u16, model: &str, prompt: &str) -> Result<String, Failure> {
    let turns = [json!({"role":"user","content":prompt})];
    match complete(port, model, &turns, &[]).await?.0 {
        Answer::Text(text) => Ok(text),
        Answer::Call { .. } => Err(Failure::Format),
    }
}

pub enum Answer {
    Text(String),
    Call {
        id: String,
        name: String,
        input: Value,
    },
}

/// The answer, and what the server says it consumed.
pub async fn complete(
    port: u16,
    model: &str,
    messages: &[Value],
    tools: &[Value],
) -> Result<(Answer, Value), Failure> {
    let mut response = request(port, model, messages, tools, false).await?;
    decode(&mut response, tools).await
}

async fn request(
    port: u16,
    model: &str,
    messages: &[Value],
    tools: &[Value],
    stream: bool,
) -> Result<reqwest::Response, Failure> {
    let url = Url::parse(&format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .map_err(|_| Failure::Transport)?;
    let mut body = json!({"model":model,"messages":messages,"stream":stream});
    if stream {
        body["stream_options"] = json!({"include_usage":true});
    }
    if !tools.is_empty() {
        body["tools"] = json!(tools);
        body["parallel_tool_calls"] = json!(false);
    }
    let response = crate::client(&url)
        .map_err(|_| Failure::Transport)?
        .post(url)
        .header("content-type", "application/json")
        .body(body.to_string())
        .timeout(Duration::from_secs(120))
        .send()
        .await
        .map_err(|_| Failure::Transport)?;
    if !response.status().is_success() {
        return Err(Failure::Status(response.status().as_u16()));
    }
    Ok(response)
}

async fn decode(
    response: &mut reqwest::Response,
    tools: &[Value],
) -> Result<(Answer, Value), Failure> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Transport)? {
        if bytes.len() + chunk.len() > 4 * 1024 * 1024 {
            return Err(Failure::Format);
        }
        bytes.extend_from_slice(&chunk);
    }
    let mut payload: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Format)?;
    let usage = payload["usage"].take();
    let choice = &payload["choices"][0];
    if choice["finish_reason"] == "content_filter" {
        return Err(Failure::ContentFilter);
    }
    if !tools.is_empty()
        && choice["finish_reason"] == "tool_calls"
        && choice["message"]["role"] == "assistant"
    {
        let [call] = choice["message"]["tool_calls"]
            .as_array()
            .ok_or(Failure::Format)?
            .as_slice()
        else {
            return Err(Failure::Format);
        };
        let name = call["function"]["name"].as_str().ok_or(Failure::Format)?;
        let id = call["id"].as_str().ok_or(Failure::Format)?;
        let input: Value = serde_json::from_str(
            call["function"]["arguments"]
                .as_str()
                .ok_or(Failure::Format)?,
        )
        .map_err(|_| Failure::Format)?;
        if !input.is_object()
            || id.is_empty()
            || id.len() > 256
            || call["type"] != "function"
            || !tools.iter().any(|tool| tool["function"]["name"] == name)
        {
            return Err(Failure::Format);
        }
        let call = Answer::Call {
            id: id.into(),
            name: name.into(),
            input,
        };
        return Ok((call, usage));
    }
    if choice["finish_reason"] == "tool_calls"
        || choice["finish_reason"] == "function_call"
        || choice["message"]["tool_calls"]
            .as_array()
            .is_some_and(|tools| !tools.is_empty())
        || !choice["message"]["function_call"].is_null()
        || choice["message"]["role"] != "assistant"
    {
        return Err(Failure::Format);
    }
    choice["message"]["content"]
        .as_str()
        .map(|s| (Answer::Text(s.to_owned()), usage))
        .ok_or(Failure::Format)
}

/// Emit provisional text, committing only a complete, explicitly stopped response.
pub async fn stream_text(
    port: u16,
    model: &str,
    messages: &[Value],
    mut emit: impl FnMut(&str),
) -> Result<(String, Value), Failure> {
    let mut response = request(port, model, messages, &[], true).await?;
    let mut frames = crate::frames::Frames::default();
    let mut total = 0;
    let mut text = String::new();
    let mut usage = Value::Null;
    let mut stopped = false;
    let mut packet = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Transport)? {
        total += chunk.len();
        if total > 4 * 1024 * 1024 {
            return Err(Failure::Format);
        }
        for part in chunk.chunks(8192) {
            let (lines, oversized) = frames.push(part, 1024 * 1024);
            if oversized {
                return Err(Failure::Format);
            }
            for line in lines {
                let line = line.strip_suffix(b"\r").unwrap_or(&line);
                if let Some(bytes) = line.strip_prefix(b"data:") {
                    packet.extend_from_slice(bytes.trim_ascii_start());
                    packet.push(b'\n');
                    continue;
                }
                if !line.is_empty() || packet.is_empty() {
                    continue;
                }
                if packet.trim_ascii() == b"[DONE]" {
                    return if stopped {
                        Ok((text, usage))
                    } else {
                        Err(Failure::Format)
                    };
                }
                let mut payload: Value =
                    serde_json::from_slice(&packet).map_err(|_| Failure::Format)?;
                packet.clear();
                let counted = payload["usage"].is_object();
                if counted {
                    usage = payload["usage"].take();
                }
                let choices = payload["choices"].as_array().ok_or(Failure::Format)?;
                if choices.is_empty() && counted {
                    continue;
                }
                let [choice] = choices.as_slice() else {
                    return Err(Failure::Format);
                };
                let delta = &choice["delta"];
                if stopped
                    || !delta.is_object()
                    || (!choice["index"].is_null() && choice["index"] != 0)
                    || (!delta["role"].is_null() && delta["role"] != "assistant")
                    || !delta["tool_calls"].is_null()
                    || !delta["function_call"].is_null()
                {
                    return Err(Failure::Format);
                }
                match &choice["finish_reason"] {
                    Value::Null => (),
                    reason if reason == "stop" => stopped = true,
                    reason if reason == "content_filter" => return Err(Failure::ContentFilter),
                    _ => return Err(Failure::Format),
                }
                if !delta["content"].is_null() {
                    let piece = delta["content"].as_str().ok_or(Failure::Format)?;
                    if !piece.is_empty() {
                        text.push_str(piece);
                        emit(piece)
                    }
                }
            }
        }
    }
    Err(Failure::Format)
}
