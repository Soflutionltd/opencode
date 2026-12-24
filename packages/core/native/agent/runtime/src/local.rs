//! Stateless local chat completions. Callers resolve the model from a private allowlist.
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
    let url = Url::parse(&format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .map_err(|_| Failure::Transport)?;
    let body = json!({"model":model,"messages":[{"role":"user","content":prompt}],"stream":false});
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
        .map(String::from)
        .ok_or(Failure::Format)
}
