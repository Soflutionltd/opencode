//! Direct provider connections. A key arrives over the private launch pipe and stays in memory, or
//! comes from an account the user connected.
use super::{
    Failure,
    compaction::Size,
    connect::{Access, Plan},
    generate,
    interactive::{Frame, kind, refusal},
    usage,
};
use arccode_server::{conversation::Step, usage::Usage};
use axum::http::StatusCode;
use opencode_ai::transport::{TransportError, middleware_fn};
use opencode_ai::{
    AiError, AiErrorReason, AssistantMessage, Client, FinishReason, HttpOptions, MediaAsset,
    MediaPart, Message, Model, Request, ReqwestTransport, Secret, StreamEvent, SystemPart,
    TextPart, Timeout, TimeoutConfig, ToolCallPart, ToolDefinition, ToolResultContentPart,
    ToolResultPart, ToolResultValue, UserContentPart,
    providers::{
        anthropic::Anthropic, google::Google, openai::OpenAi, openai_compatible::OpenAiCompatible,
    },
};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

const RETRIES: u32 = 3;
const LIMIT: usize = 4 * 1024 * 1024;

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Api {
    Openai,
    Anthropic,
    Google,
    OpenaiCompatible,
}

/// Takes either a key or the integration whose account to use.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remote {
    api: Api,
    #[serde(rename = "baseURL")]
    base: Option<String>,
    #[serde(rename = "apiKey")]
    pub(super) key: Option<Secret>,
    pub(super) integration: Option<String>,
}

// Never follow a redirect: provider keys travel in headers reqwest does not strip.
static HTTP: LazyLock<Result<Arc<ReqwestTransport>, ()>> = LazyLock::new(|| {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(4)
        .build()
        .map_err(|_| ())?;
    Ok(Arc::new(ReqwestTransport::new(http)))
});
static CLIENT: LazyLock<Result<Client, ()>> = LazyLock::new(|| {
    Client::builder()
        .transport(HTTP.clone()?)
        .build()
        .map_err(|_| ())
});
// ChatGPT accounts refuse uncompressed requests over about 1 MiB.
static COMPRESSED: LazyLock<Result<Client, ()>> = LazyLock::new(|| {
    Client::builder()
        .transport(HTTP.clone()?)
        .middleware(middleware_fn(|mut request, next| async move {
            if let Some(body) = &request.body {
                let packed = zstd::bulk::compress(body, 3)
                    .map_err(|_| TransportError::new("Cannot compress the request"))?;
                request.body = Some(packed.into());
                request.set_header("content-encoding", "zstd");
            }
            next.run(request).await
        }))
        .build()
        .map_err(|_| ())
});
const CODEX: &str = "https://chatgpt.com/backend-api/codex";
/// Answers of a ChatGPT account that trying again cannot change.
const FINAL: [&str; 8] = [
    "usage_limit_exceeded",
    "usage_limit_reached",
    "subscription_sharing_user_not_eligible",
    "subscription_sharing_unsupported_capability",
    "subscription_sharing_route_not_supported",
    "subscription_sharing_invalid_user",
    "chatpass_v2_scope_not_authorized",
    "chatpass_v2_invalid_authorization_context",
];

impl Remote {
    pub fn valid(&self) -> bool {
        let source = match (&self.key, &self.integration) {
            (Some(key), None) => key.expose(),
            (None, Some(id)) => id,
            _ => return false,
        };
        let endpoint = match &self.base {
            None => self.api != Api::OpenaiCompatible,
            Some(base) => Url::parse(base).is_ok_and(|url| {
                url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && match url.scheme() {
                        "https" => url.host_str().is_some(),
                        "http" => url.host_str() == Some("127.0.0.1"),
                        _ => false,
                    }
            }),
        };
        endpoint && !source.trim().is_empty() && !source.chars().any(char::is_control)
    }

    pub fn connected(api: Api, base: String, integration: &str) -> Self {
        Self {
            api,
            base: Some(base),
            key: None,
            integration: Some(integration.into()),
        }
    }

    /// Speaks OpenAI's own API, the only one a ChatGPT account opens.
    pub fn responses(&self) -> bool {
        self.api == Api::Openai
    }

    fn model(&self, access: &Access, provider: &str, id: &str) -> Model {
        let codex = matches!(access.plan, Some(Plan::Codex(_))).then_some(CODEX);
        // The catalog names the address OpenAI keys use, which a Codex account does not.
        let own = self.base.as_deref();
        let own = own.filter(|base| codex.is_none() || *base != "https://api.openai.com/v1");
        let base = own.or(codex);
        macro_rules! build {
            ($handle:expr) => {{
                let handle = $handle.api_key(access.key.clone());
                match base {
                    Some(base) => handle.base_url(base),
                    None => handle,
                }
                .model(id)
            }};
        }
        match self.api {
            Api::Openai => build!(OpenAi::from_env()),
            Api::Anthropic => build!(Anthropic::from_env()),
            Api::Google => build!(Google::from_env()),
            Api::OpenaiCompatible => build!(OpenAiCompatible::with_id(
                provider,
                self.base.clone().unwrap_or_default()
            )),
        }
    }

    /// Whether the model can be shown a file. Not every connection carries recordings.
    fn takes(&self, endpoint: &generate::Endpoint, mime: &str) -> bool {
        let kind = kind(mime);
        let carried = match kind {
            "audio" => matches!(self.api, Api::Google | Api::Openai),
            "video" => self.api == Api::Google,
            _ => true,
        };
        // xAI refuses the whole conversation for a GIF.
        let foreign = endpoint.provider == "xai" && mime == "image/gif";
        let known = endpoint.catalog.as_ref();
        carried && !foreign && known.is_some_and(|own| own.media.iter().any(|own| own == kind))
    }

    /// One stateless answer without tools or history.
    pub async fn text(
        &self,
        endpoint: &generate::Endpoint,
        access: &Access,
        prompt: String,
    ) -> Result<String, Failure> {
        let request = Request::prompt(self.model(access, &endpoint.provider, &endpoint.id), prompt);
        let request = self.send(endpoint, access, request, None, |_| {});
        Ok(request.await?.0.text())
    }

    /// One model step of a session.
    pub async fn step(
        &self,
        endpoint: &generate::Endpoint,
        access: &Access,
        step: &Step,
        frame: &Frame<'_>,
        emit: impl FnMut(&str),
    ) -> Result<(AssistantMessage, Usage), Failure> {
        let prompt = frame.prompt;
        let system = prompt
            .into_iter()
            .chain(prompt.map(|_| step.guidance.as_str()));
        let system = system.filter(|text| !text.is_empty()).map(SystemPart::new);
        let request = Request::messages(
            self.model(access, &endpoint.provider, &endpoint.id),
            history(step, |mime| self.takes(endpoint, mime))
                .ok_or_else(|| rejected(endpoint, "invalid_history"))?,
        )
        .system_parts(system)
        .tools(frame.tools.definitions.iter().map(definition));
        self.send(endpoint, access, request, Some(frame), emit)
            .await
    }

    /// Retries only before the first visible output.
    async fn send(
        &self,
        endpoint: &generate::Endpoint,
        access: &Access,
        request: Request,
        frame: Option<&Frame<'_>>,
        mut emit: impl FnMut(&str),
    ) -> Result<(AssistantMessage, Usage), Failure> {
        let client = if access.plan.is_some() {
            &COMPRESSED
        } else {
            &CLIENT
        };
        let client = client
            .as_ref()
            .map_err(|_| rejected(endpoint, "provider"))?;
        let mut options = HttpOptions::default().timeout(TimeoutConfig {
            total: None,
            headers: Some(Timeout::Duration(Duration::from_secs(120))),
            chunk: Some(Timeout::Duration(Duration::from_secs(300))),
        });
        // Before what an account needs, which must win.
        if let Some(extra) = frame.map(|frame| frame.request) {
            for (name, value) in &extra.headers {
                options = options.header(name, value);
            }
            options.body = (!extra.body.is_empty()).then(|| extra.body.clone().into());
        }
        // ChatGPT finds its prompt cache with these, as with its own client.
        let named: &[&str] = match &access.plan {
            None => &[],
            Some(Plan::Sharing) => &["session-id", "thread-id", "x-client-request-id"],
            Some(Plan::Codex(workspace)) => {
                options = options.header("originator", "opencode");
                if let Some(workspace) = workspace {
                    options = options.header("chatgpt-account-id", workspace);
                }
                &["session-id"]
            }
        };
        for name in named {
            if let Some(sid) = &access.session {
                options = options.header(*name, sid);
            }
        }
        // Measured before the request is built: the limit is part of it.
        let size = frame.and_then(|frame| frame.size).unwrap_or_else(|| {
            let body = serde_json::to_vec(&request.messages).map_or(0, |body| body.len());
            Size {
                measured: 0,
                estimated: body as u64 / 4,
            }
        });
        let mut request = request.http(options);
        // OpenAI counts a requested limit against rate limits, and ChatGPT refuses one.
        if let Some(limits) = endpoint.catalog.as_ref().filter(|_| !self.responses()) {
            request = request.max_tokens(room(limits, size).into());
        }
        let mut attempt = 0;
        loop {
            let mut visible = false;
            let error = match attempt_step(client, request.clone(), &mut |piece| {
                visible = true;
                emit(piece);
            })
            .await
            {
                Ok((message, used)) => return Ok((message, usage::remote(endpoint, used))),
                Err(Stop::Rejected(reason)) => return Err(rejected(endpoint, reason)),
                Err(Stop::Provider(error)) => error,
            };
            let body = error.body().unwrap_or_default();
            let refusal = FINAL
                .iter()
                .find(|code| access.plan.is_some() && body.contains(**code));
            if let Some(code) = refusal {
                let reason = if code.starts_with("usage_limit") {
                    "quota_exceeded"
                } else {
                    "invalid_request"
                };
                return Err(rejected(endpoint, reason));
            }
            let delay = error
                .retry_after()
                .unwrap_or(Duration::from_secs(1 << attempt));
            if visible
                || attempt == RETRIES
                || !error.is_retryable()
                || delay > Duration::from_secs(60)
            {
                return Err(rejected(endpoint, reason(&error)));
            }
            attempt += 1;
            tokio::time::sleep(delay).await;
        }
    }
}

/// The reply a model may write: many share one window between the prompt and the reply.
fn room(limits: &super::desktop::Catalog, prompt: Size) -> u32 {
    // Guesses run low for some languages and tokenizers.
    let taken = prompt.measured + (prompt.estimated * 115).div_ceil(100);
    let left = u64::from(limits.context.get()).saturating_sub(taken);
    limits.reply().min(left.max(1024)) as u32
}

enum Stop {
    Provider(Box<AiError>),
    Rejected(&'static str),
}

async fn attempt_step(
    client: &Client,
    request: Request,
    emit: &mut impl FnMut(&str),
) -> Result<(AssistantMessage, Option<opencode_ai::Usage>), Stop> {
    let failed = |error| Stop::Provider(Box::new(error));
    let mut stream = client.stream(request).await.map_err(failed)?;
    let mut size = 0;
    let mut end = None;
    while let Some(event) = stream.next().await {
        match event.map_err(failed)? {
            StreamEvent::TextDelta(delta) if !delta.text.is_empty() => {
                size += delta.text.len();
                if size > LIMIT {
                    return Err(Stop::Rejected("output_limit"));
                }
                emit(&delta.text);
            }
            // A malformed call must never reach a tool with guessed arguments.
            StreamEvent::ToolInputError(_) => return Err(Stop::Rejected("invalid_tool_call")),
            StreamEvent::Finish(finish) => end = Some(finish),
            _ => {}
        }
    }
    let finish = end.ok_or(Stop::Rejected("incomplete"))?;
    let message = finish.message.ok_or(Stop::Rejected("incomplete"))?;
    match finish.finish.reason {
        FinishReason::Stop | FinishReason::ToolCalls => Ok((message, finish.usage)),
        FinishReason::ContentFilter => Err(Stop::Rejected("content_filter")),
        FinishReason::Length => Err(Stop::Rejected("output_limit")),
        _ => Err(Stop::Rejected("incomplete")),
    }
}

fn definition(tool: &Value) -> ToolDefinition {
    let function = &tool["function"];
    ToolDefinition::new(
        function["name"].as_str().unwrap_or_default(),
        function["description"].as_str().unwrap_or_default(),
        function["parameters"].clone(),
    )
}

/// Rebuild history, replaying the provider's own message where one was stored.
fn history(step: &Step, takes: impl Fn(&str) -> bool) -> Option<Vec<Message>> {
    let mut names = std::collections::BTreeMap::new();
    let mut messages = Vec::with_capacity(step.messages.len());
    // The files of a message, each with what stands for it when the model is not shown it.
    let media = |message: &Value| {
        let media = message["media"].as_array().cloned().unwrap_or_default();
        let shown = media.into_iter().map(|item| {
            let mime = item["mime"].as_str().unwrap_or_default();
            let refused = refusal(&item, takes(mime));
            (item, refused)
        });
        shown.collect::<Vec<_>>()
    };
    for (index, message) in step.messages.iter().enumerate() {
        match message["role"].as_str()? {
            "user" => {
                let text = message["content"].as_str()?;
                let mut parts = Vec::new();
                let files = media(message);
                if !text.is_empty() || files.is_empty() {
                    parts.push(text.into());
                }
                for (item, refused) in files {
                    if let Some(label) = item["label"].as_str() {
                        parts.push(label.into());
                    }
                    parts.push(match refused {
                        Some(text) => text.into(),
                        None => {
                            let asset = MediaAsset::from_base64(
                                item["data"].as_str()?,
                                item["mime"].as_str()?,
                            );
                            let mut part = MediaPart::new(asset);
                            part.filename = item["name"].as_str().map(String::from);
                            UserContentPart::Media(part)
                        }
                    });
                }
                messages.push(Message::user_parts(parts));
            }
            "system" => messages.push(Message::system(message["content"].as_str()?)),
            "assistant" => {
                let assistant = match step.replay.get(&index) {
                    Some(stored) => serde_json::from_value(stored.clone()).ok()?,
                    None => assistant(message)?,
                };
                for call in assistant.tool_calls() {
                    names.insert(call.id.clone(), call.name.clone());
                }
                messages.push(Message::Assistant(assistant));
            }
            "tool" => {
                let id = message["tool_call_id"].as_str()?;
                let text = message["content"].as_str()?;
                let mut content = Vec::new();
                for (item, refused) in media(message) {
                    content.push(match refused {
                        Some(text) => ToolResultContentPart::Text { text },
                        None => {
                            let mime = item["mime"].as_str()?;
                            let data = item["data"].as_str()?;
                            ToolResultContentPart::File {
                                uri: Some(format!("data:{mime};base64,{data}")),
                                data: None,
                                mime: mime.into(),
                                filename: item["name"].as_str().map(String::from),
                            }
                        }
                    });
                }
                let result = if content.is_empty() {
                    ToolResultValue::text(text)
                } else {
                    if !text.is_empty() {
                        let text = text.into();
                        content.insert(0, ToolResultContentPart::Text { text });
                    }
                    ToolResultValue::Content { value: content }
                };
                messages.push(Message::tool(ToolResultPart::new(
                    id,
                    names.get(id)?,
                    result,
                )));
            }
            _ => return None,
        }
    }
    Some(messages)
}

fn assistant(message: &Value) -> Option<AssistantMessage> {
    use opencode_ai::AssistantContentPart::{Text, ToolCall};
    let mut content = Vec::new();
    if let Some(text) = message["content"].as_str().filter(|text| !text.is_empty()) {
        content.push(Text(TextPart::new(text)));
    }
    for call in message["tool_calls"].as_array().into_iter().flatten() {
        content.push(ToolCall(ToolCallPart::new(
            call["id"].as_str()?,
            call["function"]["name"].as_str()?,
            serde_json::from_str(call["function"]["arguments"].as_str()?).ok()?,
        )));
    }
    Some(AssistantMessage::new(content))
}

fn reason(error: &AiError) -> &'static str {
    match error.reason() {
        AiErrorReason::Authentication | AiErrorReason::ProviderConfiguration { .. } => {
            "authentication"
        }
        AiErrorReason::RateLimit { .. } => "rate_limit",
        AiErrorReason::QuotaExceeded { .. } => "quota_exceeded",
        AiErrorReason::ContextOverflow | AiErrorReason::PayloadTooLarge => "context_overflow",
        AiErrorReason::ContentFilter => "content_filter",
        AiErrorReason::InvalidRequest { .. } | AiErrorReason::Unsupported { .. } => {
            "invalid_request"
        }
        AiErrorReason::Timeout { .. } => "timeout",
        AiErrorReason::Network { .. } => "network",
        _ => "provider",
    }
}

// Provider messages can quote the prompt or the key. Only the category leaves this module.
fn rejected(endpoint: &generate::Endpoint, reason: &str) -> Failure {
    Failure(
        StatusCode::BAD_GATEWAY,
        json!({"_tag":"ProviderRequestError","providerID":endpoint.provider,"reason":reason,"message":format!("Provider request failed: {reason}")}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(api: &str, base: Option<&str>, key: &str) -> bool {
        serde_json::from_value::<Remote>(json!({"api":api,"baseURL":base,"apiKey":key}))
            .unwrap()
            .valid()
    }

    #[test]
    fn a_connection_has_one_source_of_access() {
        let valid = |value: Value| serde_json::from_value::<Remote>(value).unwrap().valid();
        assert!(valid(json!({"api":"openai","integration":"openai"})));
        assert!(!valid(json!({"api":"openai"})));
        assert!(!valid(json!({"api":"openai","integration":" "})));
        assert!(!valid(
            json!({"api":"openai","integration":"openai","apiKey":"key"})
        ));
    }

    #[test]
    fn keys_only_travel_to_encrypted_or_loopback_endpoints() {
        assert!(remote("anthropic", None, "key"));
        assert!(remote("openai", Some("https://gateway.example/v1"), "key"));
        assert!(remote("google", Some("http://127.0.0.1:9000/v1"), "key"));
        assert!(!remote("openai-compatible", None, "key"));
        assert!(!remote("openai", None, " "));
        assert!(!remote("openai", None, "a\nb"));
        for base in [
            "http://gateway.example/v1",
            "http://localhost:9000",
            "https://user:pass@gateway.example",
            "https://gateway.example/v1?key=a",
            "file:///tmp",
        ] {
            assert!(!remote("openai", Some(base), "key"), "{base}");
        }
    }
}
