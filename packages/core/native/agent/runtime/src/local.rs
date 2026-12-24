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
    match complete(port, model, &turns, &[]).await? {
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

pub async fn complete(
    port: u16,
    model: &str,
    messages: &[Value],
    tools: &[Value],
) -> Result<Answer, Failure> {
    let url = Url::parse(&format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .map_err(|_| Failure::Transport)?;
    let mut body = json!({"model":model,"messages":messages,"stream":false});
    if !tools.is_empty() {
        body["tools"] = json!(tools);
        body["parallel_tool_calls"] = json!(false);
    }
    let mut response = crate::client(&url)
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
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Transport)? {
        if bytes.len() + chunk.len() > 4 * 1024 * 1024 {
            return Err(Failure::Format);
        }
        bytes.extend_from_slice(&chunk);
    }
    let payload: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Format)?;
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
        return Ok(Answer::Call {
            id: id.into(),
            name: name.into(),
            input,
        });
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
        .map(|s| Answer::Text(s.to_owned()))
        .ok_or(Failure::Format)
}
