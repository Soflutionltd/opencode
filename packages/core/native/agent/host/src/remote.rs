//! Direct provider connections. A key arrives over the private launch pipe and stays in memory, or
//! comes from an account the user connected.
use super::{
    Failure,
    api::{Api, Vendor, Wire, remembers},
    cloud,
    compaction::Size,
    connect::{Access, Plan},
    copilot, generate,
    interactive::{Frame, Kind, kind, refusal},
    live::{Kind as Block, Piece},
    own, usage, variants,
};
use arccode_agent_engine::provider::{self, Decision, Reconnect};
use arccode_server::{
    conversation::{Step, now},
    usage::Usage,
};
use axum::http::StatusCode;
use opencode_ai::transport::{HttpResponse, TransportError, middleware_fn};
use opencode_ai::{
    AiError, AiErrorReason, AssistantMessage, Capabilities, Client, Compatibility, FinishReason,
    HttpOptions, MediaAsset, MediaPart, Message, Model, ModelDefinition, NativeMetadata, Request,
    ReqwestTransport, Secret, StreamEvent, SystemPart, TextPart, Timeout, TimeoutConfig,
    ToolCallPart, ToolDefinition, ToolResultContentPart, ToolResultPart, ToolResultValue,
    UserContentPart,
};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

const RETRIES: u32 = 3;
/// The reply stopped before its end.
const INCOMPLETE: &str = "incomplete";
const LIMIT: usize = 4 * 1024 * 1024;

/// What the catalog knows about a model that its provider reads in other ways than most.
#[derive(Deserialize, Serialize, Clone, Default)]
pub struct Traits {
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub compatibility: Compatibility,
    /// Its name for the provider, when it is another one.
    #[serde(default)]
    pub model: Option<String>,
    /// Added to its requests.
    #[serde(default)]
    pub body: Value,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    /// As the user configures them.
    #[serde(default)]
    pub settings: serde_json::Map<String, Value>,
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
    #[serde(skip)]
    pub(super) traits: Traits,
    /// Whether it can be asked without an account, as the user configured it.
    #[serde(skip)]
    pub(super) open: bool,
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
const REDIRECTED: &str = "the provider redirected the request";
fn refuse_redirect(response: HttpResponse) -> Result<HttpResponse, TransportError> {
    match response.status {
        300..400 => Err(TransportError::new(REDIRECTED)),
        _ => Ok(response),
    }
}
static CLIENT: LazyLock<Result<Client, ()>> = LazyLock::new(|| {
    Client::builder()
        .transport(HTTP.clone()?)
        .middleware(middleware_fn(|request, next| async move {
            refuse_redirect(next.run(request).await?)
        }))
        .build()
        .map_err(|_| ())
});
/// For files, which providers may keep elsewhere. The library follows their addresses itself, without
/// the key.
pub static FILES: LazyLock<Result<Client, ()>> = LazyLock::new(|| {
    let client = Client::builder().transport(HTTP.clone()?);
    client.build().map_err(|_| ())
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
            refuse_redirect(next.run(request).await?)
        }))
        .build()
        .map_err(|_| ())
});
pub const CODEX: &str = "https://chatgpt.com/backend-api/codex";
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
            None => !self.api.needs_address(),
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

    pub fn connected(api: Api, base: String, integration: &str, traits: Traits) -> Self {
        Self {
            traits,
            api,
            base: Some(base),
            key: None,
            integration: Some(integration.into()),
            open: false,
        }
    }

    /// A server of the user, which may want a key.
    pub fn open(base: String, key: Secret) -> Self {
        Self {
            traits: Traits::default(),
            api: Api::COMPATIBLE,
            base: Some(base),
            key: Some(key),
            integration: None,
            open: false,
        }
    }

    /// Where the user says it answers, and the key to use without an account.
    pub(super) fn own(&mut self, base: Option<String>, key: Option<Secret>) {
        self.base = base;
        self.key = key;
        self.open = true;
    }

    pub(super) fn reach(&self) -> (Api, Option<&str>) {
        (self.api, self.base.as_deref())
    }

    /// Speaks OpenAI's own API, the only one a ChatGPT account opens.
    pub fn responses(&self) -> bool {
        self.api == Api::OPENAI
    }

    fn model(&self, access: &Access, endpoint: &generate::Endpoint) -> Result<Model, Failure> {
        let codex = matches!(access.plan, Some(Plan::Codex(_))).then_some(CODEX);
        // The catalog names the address OpenAI keys use, which a Codex account does not.
        let own = access.base.as_deref().or(self.base.as_deref());
        let own = own.filter(|base| codex.is_none() || *base != "https://api.openai.com/v1");
        let provider = self.api.provider(
            &endpoint.provider,
            own.or(codex),
            &access.key,
            access.pass.as_ref(),
            &self.traits.settings,
        );
        let provider = provider.ok_or_else(|| rejected(endpoint, "provider"))?;
        let mut traits = self.traits.clone();
        if self.api.wire == Wire::Chat && remembers(&endpoint.provider) {
            traits.capabilities.affinity.get_or_insert(true);
        }
        // Others that speak as OpenAI does may refuse a field they do not know.
        let official = |base: &str| base.starts_with("https://api.openai.com/");
        if self.api.vendor == Vendor::Openai && !own.is_none_or(official) {
            traits.capabilities.store.get_or_insert(false);
        }
        let definition = ModelDefinition::api(self.api.wire.name())
            .capabilities(traits.capabilities)
            .compatibility(traits.compatibility);
        let name = cloud::name(self.api, own.unwrap_or_default(), self.name(endpoint));
        let model = provider.try_model_with(name, definition);
        model.map_err(|_| rejected(endpoint, "provider"))
    }

    /// How long to wait, as configured. False waits for ever.
    fn limit(&self, name: &str) -> Option<Timeout> {
        match self.traits.settings.get(name)? {
            Value::Bool(false) => Some(Timeout::Disabled),
            own => Some(Timeout::Duration(Duration::from_millis(
                own.as_u64().filter(|own| *own > 0)?,
            ))),
        }
    }

    /// What the provider calls the model.
    pub(super) fn name<'a>(&'a self, endpoint: &'a generate::Endpoint) -> &'a str {
        self.traits.model.as_deref().unwrap_or(&endpoint.id)
    }

    /// Whether a model is asked for short answers. Only OpenAI's own can be.
    fn brief(&self, id: &str) -> bool {
        let id = match self.api.vendor {
            Vendor::Openai => self.responses().then_some(id),
            Vendor::Vercel => id.strip_prefix("openai/"),
            _ => None,
        };
        id.is_some_and(variants::concise)
    }

    /// Whether the model can be shown a file. Not every connection carries recordings.
    fn takes(&self, endpoint: &generate::Endpoint, mime: &str) -> bool {
        let kind = kind(mime);
        let carried = match kind {
            "audio" => self.api.wire == Wire::Gemini || self.responses(),
            "video" => self.api.wire == Wire::Gemini,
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
        variant: Option<&str>,
    ) -> Result<String, Failure> {
        let request = Request::prompt(self.model(access, endpoint)?, prompt);
        let asked = variant.unwrap_or("default");
        let request = self.send(endpoint, access, request, asked, None, |_| {});
        Ok(request.await?.0.text())
    }

    /// One model step of a session.
    pub async fn step(
        &self,
        endpoint: &generate::Endpoint,
        access: &Access,
        step: &Step,
        frame: &Frame<'_>,
        emit: impl FnMut(Piece),
    ) -> Result<(AssistantMessage, Usage), Failure> {
        let prompt = frame.prompt;
        let system = prompt
            .into_iter()
            .chain(prompt.map(|_| step.guidance.as_str()));
        let system = system.filter(|text| !text.is_empty()).map(SystemPart::new);
        let request = Request::messages(
            self.model(access, endpoint)?,
            history(step, |mime| self.takes(endpoint, mime))
                .ok_or_else(|| rejected(endpoint, "invalid_history"))?,
        )
        .system_parts(system)
        .tools(frame.tools.definitions.iter().map(definition));
        let asked = step.model["variant"].as_str().unwrap_or("default");
        self.send(endpoint, access, request, asked, Some(frame), emit)
            .await
    }

    /// Asks again as long as `Reconnect` says, but not for an answer clients saw a part of.
    async fn send(
        &self,
        endpoint: &generate::Endpoint,
        access: &Access,
        request: Request,
        asked: &str,
        frame: Option<&Frame<'_>>,
        mut emit: impl FnMut(Piece),
    ) -> Result<(AssistantMessage, Usage), Failure> {
        let client = if access.plan.is_some() {
            &COMPRESSED
        } else {
            &CLIENT
        };
        let client = client
            .as_ref()
            .map_err(|_| rejected(endpoint, "provider"))?;
        // These can wait long before they start to answer.
        let family = endpoint.catalog.as_ref().and_then(|own| own.family());
        let slow =
            family.is_some_and(|own| own.starts_with("gemini") || own.starts_with("deepseek"));
        let patience = Timeout::Duration(Duration::from_secs(if slow { 600 } else { 300 }));
        let variant = endpoint.variant(asked);
        let mut options = HttpOptions::default().timeout(TimeoutConfig {
            total: self.limit("timeout"),
            headers: self.limit("headerTimeout").or(Some(patience)),
            // Some models send nothing for minutes while they think.
            chunk: self
                .limit("chunkTimeout")
                .or(Some(Timeout::Duration(Duration::from_secs(900)))),
        });
        // A provider of the user is not told more than the user says.
        let courtesy = self.api.courtesy(self.base.as_deref());
        for (name, value) in courtesy.iter().filter(|_| !self.open) {
            options = options.header(*name, *value);
        }
        for (name, value) in &self.traits.headers {
            options = options.header(name, value);
        }
        for (name, value) in variant.iter().flat_map(|own| &own.headers) {
            options = options.header(name, value);
        }
        // Before what an account needs, which must win.
        if let Some(extra) = frame.map(|frame| frame.request) {
            for (name, value) in &extra.headers {
                options = options.header(name, value);
            }
            options.body = (!extra.body.is_empty()).then(|| extra.body.clone().into());
        }
        let mut settings = self.traits.settings.clone();
        if let Some(own) = variant {
            own::merge(&mut settings, &own.settings);
        }
        cloud::strip(&mut settings, &endpoint.provider, self.api);
        if self.brief(self.name(endpoint)) && frame.is_some() {
            settings.entry("textVerbosity").or_insert(json!("low"));
        }
        let (request, rest) = variants::apply(request, self.api, &settings)
            .map_err(|_| rejected(endpoint, "invalid_request"))?;
        let request = if rest.is_empty() {
            request
        } else {
            let mut extra = HttpOptions::default();
            extra.body = Some(rest.into());
            request.http(extra)
        };
        let request = if self.traits.body.is_object() {
            let mut extra = HttpOptions::default();
            extra.body = Some(self.traits.body.clone());
            request.http(extra)
        } else {
            request
        };
        // What an agent adds comes over it.
        let request = match variant.filter(|own| !own.body.is_empty()) {
            Some(own) => {
                let mut extra = HttpOptions::default();
                extra.body = Some(own.body.clone().into());
                request.http(extra)
            }
            None => request,
        };
        for (name, value) in access.headers(&endpoint.provider) {
            options = options.header(name, value);
        }
        if endpoint.provider == copilot::ID {
            let kind = frame.map(|frame| frame.kind);
            for (name, value) in copilot::headers(&request.messages, kind, access) {
                options = options.header(name, value);
            }
        }
        let request = match &access.session {
            Some(own) => request.affinity(own.affinity()),
            None => request,
        };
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
        if let Some(limits) = endpoint
            .catalog
            .as_ref()
            .filter(|_| endpoint.provider != "openai" && access.plan.is_none())
        {
            request = request.max_tokens(room(limits, size).into());
        }
        // Only an answer is shown as it comes. Anything else can start over.
        let answering = frame.is_none_or(|frame| frame.kind == Kind::Answer);
        let mut again = if frame.is_some() {
            Reconnect::session()
        } else {
            Reconnect::default()
        };
        loop {
            let mut visible = false;
            let mut heard = |piece| {
                visible = true;
                emit(piece);
            };
            let mut resets = None;
            let trouble = match attempt_step(client, request.clone(), &mut heard).await {
                Ok((message, used)) => return Ok((message, usage::remote(endpoint, used))),
                Err(Stop::Rejected(INCOMPLETE)) => Trouble {
                    reason: INCOMPLETE,
                    retryable: true,
                    ..Trouble::default()
                },
                Err(Stop::Rejected(reason)) => return Err(rejected(endpoint, reason)),
                Err(Stop::Provider(error)) => {
                    let body = error.body().unwrap_or_default();
                    let after = error.retry_after().map(|after| after.as_millis() as i64);
                    resets = after.or_else(|| reset(body));
                    let refusal = FINAL
                        .iter()
                        .find(|code| access.plan.is_some() && body.contains(**code));
                    if let Some(code) = refusal {
                        let reason = if code.starts_with("usage_limit") {
                            "quota_exceeded"
                        } else {
                            "invalid_request"
                        };
                        let mut refused = rejected(endpoint, reason);
                        until(&mut refused, resets);
                        return Err(refused);
                    }
                    Trouble::new(&error)
                }
            };
            let mut refused = rejected(endpoint, trouble.reason);
            until(&mut refused, resets);
            if !trouble.retryable {
                return Err(refused);
            }
            if visible && answering {
                if frame.is_some() {
                    // Whoever keeps the conversation keeps what was said, then asks again.
                    refused.1["again"] = json!(trouble);
                }
                return Err(refused);
            }
            let next = trouble.wait(&mut again);
            // Something of its own is only tried a few times.
            let next = next.filter(|next| frame.is_some() || next.attempt <= RETRIES + 1);
            let Some(next) = next else {
                return Err(refused);
            };
            emit(Piece::Retry {
                attempt: next.attempt,
                at: now() + i64::from(next.delay),
                error: json!({"type":refused.1["_tag"],"message":refused.1["message"]}),
            });
            tokio::time::sleep(Duration::from_millis(next.delay.into())).await;
        }
    }
}

/// How this machine says that it has no way to the provider.
const OFFLINE: [&str; 9] = [
    "connection reset by peer",
    "connection timed out",
    "network connection was lost",
    "failed to lookup address",
    "dns error",
    "network is unreachable",
    "network is down",
    "no route to host",
    "host is down",
];

/// A failure that may pass.
#[derive(Default, Deserialize, Serialize)]
pub struct Trouble {
    #[serde(skip)]
    reason: &'static str,
    offline: bool,
    timeout: bool,
    retryable: bool,
    /// When the provider wants to be asked again, in milliseconds.
    after: Option<f64>,
}

impl Trouble {
    /// There is no way to the provider for now.
    pub fn offline() -> Self {
        Self {
            reason: "network",
            offline: true,
            retryable: true,
            ..Self::default()
        }
    }

    pub fn new(error: &AiError) -> Self {
        let network = matches!(error.reason(), AiErrorReason::Network { .. });
        let text = error.to_string().to_lowercase();
        let own = |parts: &[&str]| network && parts.iter().any(|part| text.contains(part));
        Self {
            reason: reason(error),
            offline: own(&OFFLINE),
            timeout: matches!(error.reason(), AiErrorReason::Timeout { .. }),
            // Neither a certificate that is not trusted nor a redirect changes with time.
            retryable: error.is_retryable() && !own(&["certificate", REDIRECTED]),
            after: error.retry_after().map(|after| after.as_millis() as f64),
        }
    }

    /// How long to wait before asking again, unless it is no use any more.
    pub fn wait(&self, again: &mut Reconnect) -> Option<Decision> {
        let mut bytes = [0; 4];
        // Without chance every client comes back at the same time, which still works.
        let random = getrandom::fill(&mut bytes).map_or(0.5, |()| {
            f64::from(u32::from_le_bytes(bytes)) / f64::from(u32::MAX)
        });
        let next = again.next(
            provider::Failure {
                now: now() as f64,
                offline: self.offline,
                timeout: self.timeout,
                retryable: self.retryable,
                retry_after: self.after,
            },
            random,
        );
        next.filter(|next| next.retry)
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
    emit: &mut impl FnMut(Piece),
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
                emit(Piece::Say(Block::Text, delta.text));
            }
            StreamEvent::TextEnd(end) => {
                emit(Piece::End(Block::Text, end.text, phase(end.native)));
            }
            StreamEvent::ReasoningDelta(delta) if !delta.text.is_empty() => {
                size += delta.text.len();
                if size > LIMIT {
                    return Err(Stop::Rejected("output_limit"));
                }
                emit(Piece::Say(Block::Reasoning, delta.text));
            }
            StreamEvent::ReasoningEnd(end) => {
                emit(Piece::End(Block::Reasoning, end.text, None));
            }
            StreamEvent::ToolInputStart(call) if call.provider_executed != Some(true) => {
                let (id, name) = (call.id, call.name);
                emit(Piece::Tool { id, name });
            }
            StreamEvent::ToolInputDelta(more) => {
                let (id, text) = (more.id, more.text);
                emit(Piece::Input { id, text });
            }
            // A malformed call must never reach a tool with guessed arguments.
            StreamEvent::ToolInputError(_) => return Err(Stop::Rejected("invalid_tool_call")),
            StreamEvent::Finish(finish) => end = Some(finish),
            _ => {}
        }
    }
    let finish = end.ok_or(Stop::Rejected(INCOMPLETE))?;
    let message = finish.message.ok_or(Stop::Rejected(INCOMPLETE))?;
    match finish.finish.reason {
        FinishReason::Stop | FinishReason::ToolCalls => Ok((message, finish.usage)),
        FinishReason::ContentFilter => Err(Stop::Rejected("content_filter")),
        FinishReason::Length => Err(Stop::Rejected("output_limit")),
        _ => Err(Stop::Rejected("no_answer")),
    }
}

/// What a text is for, where the provider says so. The rest of what it says is only for itself.
fn phase(native: Option<NativeMetadata>) -> Option<Value> {
    let native = serde_json::to_value(native?).ok()?;
    let mut own = native.as_object()?.values();
    let phase = own.find_map(|own| own.get("phase"))?;
    Some(json!({"phase":phase}))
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
                if let Some(text) = message[super::recall::KEY].as_str() {
                    messages.push(Message::user(text));
                }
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
                let result = if message["failed"] == true && content.is_empty() {
                    ToolResultValue::Error { value: text.into() }
                } else if content.is_empty() {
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

pub fn reason(error: &AiError) -> &'static str {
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

fn until(refused: &mut Failure, resets: Option<i64>) {
    if let Some(resets) = resets {
        refused.1["retryAfterMs"] = json!(resets);
    }
}

/// When a reached limit ends, in milliseconds, as ChatGPT tells it in the body of its refusal.
fn reset(body: &str) -> Option<i64> {
    let body: Value = serde_json::from_str(body).ok()?;
    [&body["error"], &body].into_iter().find_map(|own| {
        let at = own["resets_at"]
            .as_i64()
            .and_then(|at| at.checked_mul(1000));
        let after = own["resets_in_seconds"].as_i64();
        let after = after.and_then(|after| after.checked_mul(1000));
        at.map(|at| at - now()).or(after).map(|after| after.max(0))
    })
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
