//! GitHub Copilot: the sign-in with a code, and the models an account opens. As
//! `packages/core/src/plugin/provider/github-copilot.ts` does, without its Auto model.
use super::{
    Shared,
    api::{Api, Vendor, Wire},
    catalog::{self, Model},
    chatgpt::Issuer,
    connect::{Access, rejected},
    generate::Endpoint,
    interactive::Kind,
    loopback::{Outcome, judge},
    remote::Traits,
    variants::Variant,
};
use opencode_ai::{Message, ToolResultContentPart, ToolResultValue, UserContentPart};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    sync::{Arc, PoisonError},
    time::Duration,
};

pub const ID: &str = "github-copilot";
pub const METHOD: &str = "device";
/// The other names of its token are for all of GitHub, and are often set without Copilot.
pub const VARIABLE: &str = "COPILOT_GITHUB_TOKEN";
const CLIENT: &str = "Ov23li8tweQw6odWQebz";
const VERSION: &str = "2026-08-01";
const USER_VERSION: &str = "2025-04-01";
/// Where the catalog says its models are. An account can have another place.
const USUAL: &str = "https://api.githubcopilot.com";
const AGENT: &str = concat!("opencode/arccode/", env!("CARGO_PKG_VERSION"), "/arccode");

pub fn method() -> Value {
    json!({"type":"oauth","id":METHOD,"label":"Login with GitHub Copilot","form":[
        {"type":"string","key":"deploymentType","title":"Select GitHub deployment type","required":true,
            "options":[{"label":"GitHub.com","value":"github.com","description":"Public"},
                {"label":"GitHub Enterprise","value":"enterprise","description":"Data residency or self-hosted"}]},
        {"type":"string","key":"enterpriseUrl","title":"Enter your GitHub Enterprise URL or domain",
            "placeholder":"company.ghe.com or https://company.ghe.com","required":true,
            "when":[{"key":"deploymentType","op":"eq","value":"enterprise"}]}]})
}

pub fn uses(account: &Value) -> bool {
    account["type"] == "oauth" && account["methodID"] == METHOD && token(account).is_some()
}

/// What an account asks with. It does not end.
pub fn token(account: &Value) -> Option<&str> {
    account["refresh"].as_str().filter(|own| !own.is_empty())
}

fn http() -> Result<reqwest::Client, String> {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(AGENT)
        .timeout(Duration::from_secs(15))
        .build();
    http.map_err(|_| "Requests are unavailable".into())
}

/// Which GitHub an account is from.
#[derive(Clone)]
struct Place {
    issuer: Issuer,
    /// Its domain, unless it is the public one.
    own: Option<String>,
}

impl Place {
    fn of(issuer: Issuer, account: Option<&Value>) -> Self {
        let own = account.and_then(|own| own["metadata"]["enterpriseUrl"].as_str());
        Self {
            issuer,
            own: own.and_then(domain),
        }
    }

    fn site(&self, path: &str) -> String {
        match (self.issuer.0, &self.own) {
            (Some(port), _) => format!("http://127.0.0.1:{port}{path}"),
            (None, Some(own)) => format!("https://{own}{path}"),
            (None, None) => format!("https://github.com{path}"),
        }
    }

    fn api(&self) -> String {
        let path = "/copilot_internal/user";
        match (self.issuer.0, &self.own) {
            (Some(port), _) => format!("http://127.0.0.1:{port}{path}"),
            (None, Some(own)) => format!("https://api.{own}{path}"),
            (None, None) => format!("https://api.github.com{path}"),
        }
    }

    /// Where its models are, as far as its name tells.
    fn usual(&self) -> String {
        let own = self.own.as_ref();
        own.map_or_else(|| USUAL.into(), |own| format!("https://copilot-api.{own}"))
    }

    /// An address GitHub gives. The token of the account goes there.
    fn trusted(&self, url: &str) -> Option<String> {
        let url = url.trim_end_matches('/');
        let own = url::Url::parse(url).ok()?;
        let near = self.issuer.0.is_some() && own.host_str() == Some("127.0.0.1");
        let plain = own.username().is_empty() && !url.contains(['?', '#', '@']);
        (plain && (own.scheme() == "https" || near)).then(|| url.into())
    }

    async fn user(&self, token: &str) -> Option<User> {
        let request = http().ok()?.get(self.api()).bearer_auth(token);
        let request = request.header("x-github-api-version", USER_VERSION);
        let reply = request.header("accept", "application/json").send().await;
        let reply = reply.ok()?.error_for_status().ok()?;
        serde_json::from_slice(&reply.bytes().await.ok()?).ok()
    }
}

fn domain(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text.strip_prefix("https://").unwrap_or(text);
    let text = text.strip_prefix("http://").unwrap_or(text);
    let text = text.trim_end_matches('/');
    let known = |own: char| own.is_ascii_alphanumeric() || matches!(own, '-' | '.');
    (text.contains('.') && text.chars().all(known)).then(|| text.to_lowercase())
}

#[derive(Deserialize, Default)]
struct User {
    chat_enabled: Option<bool>,
    #[serde(default)]
    can_signup_for_limited: bool,
    #[serde(default)]
    endpoints: Endpoints,
}

#[derive(Deserialize, Default)]
struct Endpoints {
    api: Option<String>,
}

impl User {
    /// Any GitHub account can sign in, so only this tells whether it has Copilot.
    fn refused(&self) -> Option<&'static str> {
        if self.chat_enabled != Some(false) {
            return None;
        }
        Some(if self.can_signup_for_limited {
            "This GitHub account is not signed up for GitHub Copilot. Sign up for Copilot Free at https://github.com/features/copilot/plans and connect again."
        } else {
            "This GitHub account does not have GitHub Copilot access. It needs an active Copilot subscription or a seat assigned by an organization."
        })
    }
}

/// A sign-in waiting for the user.
pub struct SignIn {
    pub url: String,
    pub instructions: String,
    place: Place,
    device: String,
    interval: Duration,
}

impl SignIn {
    pub async fn start(issuer: Issuer, answer: &Value) -> Result<Self, String> {
        let own = match answer["deploymentType"].as_str() {
            Some("enterprise") => {
                let own = answer["enterpriseUrl"].as_str().unwrap_or_default();
                let own = domain(own).ok_or("The GitHub Enterprise address is not valid")?;
                Some(own).filter(|own| own != "github.com")
            }
            _ => None,
        };
        let place = Place { issuer, own };
        let body = json!({"client_id":CLIENT,"scope":"read:user"});
        let reply = ask(&place.site("/login/device/code"), &body).await?;
        let text = |name: &str| reply[name].as_str().map(str::to_owned);
        let missing = "GitHub did not return a device code";
        let url = text("verification_uri").ok_or(missing)?;
        // It is opened in the browser of the user.
        if !url.starts_with("https://") {
            return Err(missing.into());
        }
        Ok(Self {
            url,
            instructions: format!("Enter code: {}", text("user_code").ok_or(missing)?),
            device: text("device_code").ok_or(missing)?,
            interval: Duration::from_secs(reply["interval"].as_u64().unwrap_or(5).clamp(1, 60)),
            place,
        })
    }

    pub async fn run(self, limit: Duration, save: impl AsyncFnOnce(Outcome) -> Result<(), String>) {
        let outcome = tokio::time::timeout(limit, self.wait()).await;
        let _ = save(outcome.map_or(Outcome::Expired, judge)).await;
    }

    /// Asks until the user typed the code on the page of GitHub.
    async fn wait(self) -> Result<Value, String> {
        // GitHub slows down those that ask a little too early.
        let margin = match self.place.issuer.0 {
            Some(_) => Duration::ZERO,
            None => Duration::from_secs(3),
        };
        let body = json!({"client_id":CLIENT,"device_code":self.device,
            "grant_type":"urn:ietf:params:oauth:grant-type:device_code"});
        let url = self.place.site("/login/oauth/access_token");
        let mut wait = self.interval;
        loop {
            tokio::time::sleep(wait + margin).await;
            let reply = ask(&url, &body).await?;
            if let Some(token) = reply["access_token"].as_str().filter(|own| !own.is_empty()) {
                return self.account(token).await;
            }
            match reply["error"].as_str() {
                Some("authorization_pending") => {}
                Some("slow_down") => {
                    let next = reply["interval"].as_u64().filter(|own| *own > 0);
                    wait = next.map_or(wait + Duration::from_secs(5), Duration::from_secs);
                }
                Some("access_denied") => return Err("Authorization was refused".into()),
                Some("expired_token") => return Err("The code expired. Connect again.".into()),
                _ => return Err("Device authorization failed".into()),
            }
        }
    }

    async fn account(&self, token: &str) -> Result<Value, String> {
        // Without an answer the account may well have Copilot.
        let user = self.place.user(token).await.unwrap_or_default();
        if let Some(reason) = user.refused() {
            return Err(reason.into());
        }
        let mut metadata = json!({});
        if let Some(own) = &self.place.own {
            metadata["enterpriseUrl"] = json!(own);
        }
        let api = user.endpoints.api.as_deref();
        if let Some(own) = api.and_then(|own| self.place.trusted(own)) {
            metadata["apiEndpoint"] = json!(own);
        }
        Ok(
            json!({"type":"oauth","methodID":METHOD,"access":token,"refresh":token,"expires":0,
                "metadata":metadata}),
        )
    }
}

async fn ask(url: &str, body: &Value) -> Result<Value, String> {
    let request = http()?.post(url).header("accept", "application/json");
    let request = request
        .header("content-type", "application/json")
        .body(body.to_string());
    let reply = request
        .send()
        .await
        .map_err(|_| "GitHub cannot be reached")?;
    if !reply.status().is_success() {
        return Err(format!("Request failed: {}", reply.status().as_u16()));
    }
    let body = reply
        .bytes()
        .await
        .map_err(|_| "GitHub stopped answering")?;
    serde_json::from_slice(&body)
        .map_err(|_| "GitHub gave an answer that cannot be read".to_owned())
}

/// The address of a model for an account, whose models are not always at the usual place.
pub fn address(issuer: &Issuer, base: &str, account: Option<&Value>) -> Option<String> {
    let rest = base.strip_prefix(USUAL)?;
    let place = Place::of(issuer.clone(), account);
    let own = account.and_then(|own| own["metadata"]["apiEndpoint"].as_str());
    let own = own.and_then(|own| place.trusted(own));
    Some(format!("{}{rest}", own.unwrap_or_else(|| place.usual())))
}

/// What Copilot wants to know of each request. One the user did not ask for is not counted as theirs.
pub fn headers(
    messages: &[Message],
    kind: Option<Kind>,
    access: &Access,
) -> Vec<(&'static str, String)> {
    let child = access.session.as_ref().is_some_and(|own| own.child());
    let interaction = match kind {
        Some(Kind::Answer) if child => "conversation-subagent",
        Some(Kind::Answer) => "conversation-agent",
        Some(Kind::Branch) => "conversation-compaction",
        Some(Kind::Aside) | None => "conversation-background",
    };
    let mut last = messages.iter().rev();
    let last = last.find(|own| !matches!(own, Message::System(_)));
    let user = interaction == "conversation-agent" && matches!(last, Some(Message::User(_)));
    let mut headers = vec![
        ("user-agent", AGENT.into()),
        ("openai-intent", "conversation-edits".into()),
        ("x-github-api-version", VERSION.into()),
        ("x-interaction-type", interaction.into()),
        ("x-initiator", if user { "user" } else { "agent" }.into()),
    ];
    if let Some(own) = &access.session {
        headers.push(("x-interaction-id", own.affinity().into()));
    }
    if messages.iter().any(sees) {
        headers.push(("copilot-vision-request", "true".into()));
    }
    headers
}

/// Whether a message shows an image.
fn sees(message: &Message) -> bool {
    match message {
        Message::User(own) => own.content.iter().any(|own| match own {
            UserContentPart::Media(own) => own.media.media_type.starts_with("image/"),
            _ => false,
        }),
        Message::Tool(own) => own.content.iter().any(|own| match &own.result {
            ToolResultValue::Content { value } => value.iter().any(|own| {
                matches!(own, ToolResultContentPart::File { mime, .. } if mime.starts_with("image/"))
            }),
            _ => false,
        }),
        _ => false,
    }
}

#[derive(Deserialize)]
struct Listed {
    id: String,
    name: String,
    version: String,
    model_picker_enabled: bool,
    #[serde(default)]
    supported_endpoints: Option<Vec<String>>,
    #[serde(default)]
    policy: Policy,
    #[serde(default)]
    billing: Option<Billing>,
    capabilities: Can,
}
#[derive(Deserialize, Default)]
struct Policy {
    state: Option<String>,
}
#[derive(Deserialize)]
struct Billing {
    token_prices: Option<Prices>,
}
#[derive(Deserialize)]
struct Prices {
    batch_size: f64,
    default: Price,
}
#[derive(Deserialize)]
struct Price {
    #[serde(alias = "cache_price")]
    cache_read_price: Option<f64>,
    input_price: f64,
    output_price: f64,
}
#[derive(Deserialize)]
struct Can {
    #[serde(rename = "type")]
    kind: Option<String>,
    family: String,
    limits: Option<Limits>,
    supports: Supports,
}
#[derive(Deserialize)]
struct Limits {
    max_context_window_tokens: Option<u32>,
    max_output_tokens: Option<u32>,
    max_prompt_tokens: Option<u32>,
    vision: Option<Vision>,
}
#[derive(Deserialize)]
struct Vision {
    #[serde(default)]
    supported_media_types: Vec<String>,
}
#[derive(Deserialize)]
struct Supports {
    #[serde(default)]
    adaptive_thinking: bool,
    max_thinking_budget: Option<u64>,
    #[serde(default)]
    reasoning_effort: Vec<String>,
    tool_calls: Option<bool>,
    #[serde(default)]
    vision: bool,
}

/// In which language a model is asked. GPT 5 and later, Grok and MAI Code are not told by older plans.
fn wire(id: &str, told: Option<&[String]>) -> Wire {
    let has = |own: &str| told.is_some_and(|all| all.iter().any(|known| known == own));
    if has("/v1/messages") {
        return Wire::Messages;
    }
    if has("/responses") {
        return Wire::Responses;
    }
    if has("/chat/completions") {
        return Wire::Chat;
    }
    let version = id.strip_prefix("gpt-");
    let version = version.and_then(|own| own.split(|c: char| !c.is_ascii_digit()).next());
    let version = version.and_then(|own| own.parse::<u32>().ok());
    let recent = version.is_some_and(|own| own >= 5) && !id.starts_with("gpt-5-mini");
    if recent || id.starts_with("grok-") || id.starts_with("mai-code-") {
        Wire::Responses
    } else {
        Wire::Chat
    }
}

fn api(wire: Wire) -> Api {
    let vendor = match wire {
        Wire::Messages => Vendor::Anthropic,
        _ => Vendor::OpenaiCompatible,
    };
    Api { vendor, wire }
}

impl Listed {
    /// As pickers show it, with what the catalog knows of it.
    fn model(self, root: &str, known: Option<Model>) -> Option<Model> {
        let limits = self.capabilities.limits?;
        let supports = self.capabilities.supports;
        if self.policy.state.as_deref() == Some("disabled")
            || !self.model_picker_enabled
            || self.capabilities.kind.as_deref() == Some("image")
        {
            return None;
        }
        let (tools, input) = (supports.tool_calls?, limits.max_prompt_tokens?);
        let output = limits.max_output_tokens?;
        let wire = wire(&self.id, self.supported_endpoints.as_deref());
        let shown = limits.vision.map(|own| own.supported_media_types);
        let shown = shown.unwrap_or_default();
        let mut media = Vec::new();
        if supports.vision || shown.iter().any(|own| own.starts_with("image/")) {
            media.push("image".to_owned());
        }
        // Copilot lists documents for models it only shows images.
        let document = shown.iter().any(|own| own == "application/pdf");
        if document && supports.vision && wire != Wire::Chat {
            media.push("pdf".into());
        }
        let efforts = &supports.reasoning_effort;
        let messages = wire == Wire::Messages;
        let variants = if !efforts.is_empty() && !messages {
            let each = |own: &String| {
                let own = own.as_str();
                Variant::new(
                    own,
                    json!({"reasoningEffort":own,"reasoningSummary":"auto","include":["reasoning.encrypted_content"]}),
                )
            };
            efforts.iter().map(each).collect()
        } else if !efforts.is_empty() && supports.adaptive_thinking {
            let thinking = json!({"type":"adaptive","display":"summarized"});
            let each = |own: &String| Variant::new(own, json!({"thinking":thinking,"effort":own}));
            efforts.iter().map(each).collect()
        } else if let Some(most) = supports.max_thinking_budget.filter(|_| messages) {
            let budget = |id: &str, tokens: u64| {
                let thinking = json!({"type":"enabled","budgetTokens":tokens});
                Variant::new(id, json!({"thinking":thinking}))
            };
            vec![
                budget("high", most / 2),
                budget("max", most.saturating_sub(1)),
            ]
        } else {
            vec![]
        };
        // Copilot says what a batch costs in its own unit, a hundredth of a dollar.
        let prices = self.billing.and_then(|own| own.token_prices);
        let price = prices.filter(|own| own.batch_size > 0.0).map(|own| {
            let scaled = |price: f64| price * 10_000.0 / own.batch_size;
            let read = own.default.cache_read_price.unwrap_or_default();
            json!({"input":scaled(own.default.input_price),"output":scaled(own.default.output_price),
                "cache":{"read":scaled(read),"write":0}})
        });
        let none = || json!({"input":0,"output":0,"cache":{"read":0,"write":0}});
        let version = self.version.strip_prefix(&format!("{}-", self.id));
        let day = catalog::released(version.unwrap_or(&self.version));
        let (name, family, released, traits) = match known {
            Some(own) => (own.name, own.family, own.released, own.traits),
            None => (self.name, None, 0, Traits::default()),
        };
        Some(Model {
            base: match wire {
                Wire::Messages => format!("{root}/v1"),
                _ => root.into(),
            },
            api: api(wire),
            name,
            family: family.or(Some(self.capabilities.family)),
            released: if released == 0 { day } else { released },
            context: limits.max_context_window_tokens.unwrap_or(input).max(1),
            input,
            media,
            output,
            tools,
            status: "active".into(),
            cost: vec![price.unwrap_or_else(none)],
            free: false,
            variants,
            preferred: None,
            traits,
            id: self.id,
        })
    }
}

/// How often an account is asked what it opens.
const EVERY: Duration = Duration::from_secs(10 * 60);

/// Keeps the models of the Copilot account current until the service stops. Those of the catalog
/// stand in until it answers.
pub async fn follow(host: Shared) {
    let mut before = None;
    let mut last = String::new();
    loop {
        let own = account(&host).await;
        let found = match &own {
            Some((_, value)) => listed(&host, value).await,
            None => None,
        };
        let own = own.map(|(id, _)| id);
        // A passing failure changes nothing for the same account.
        if found.is_some() || own != before {
            let (text, found) = found.unzip();
            let text = text.unwrap_or_default();
            if text != last {
                last = text;
                let known = &host.models.copilot;
                *known.write().unwrap_or_else(PoisonError::into_inner) = found;
                host.listed();
            }
        }
        before = own;
        tokio::select! {
            () = tokio::time::sleep(EVERY) => {}
            () = host.accounts.copilot.notified() => {}
        }
    }
}

/// The account in use, or the one of the environment.
async fn account(host: &Shared) -> Option<(String, Value)> {
    let saved = super::connect::saved(host).await.ok()?;
    let own = saved.into_iter().rfind(|own| own.integration == ID);
    if let Some(own) = own {
        let usable = uses(&own.value) && !rejected(&own.value);
        return usable.then_some((own.id, own.value));
    }
    let token = std::env::var(VARIABLE).ok();
    let token = token.filter(|own| !own.trim().is_empty())?;
    Some((VARIABLE.into(), json!({"refresh":token})))
}

/// What an account opens, after the answer it was read from.
async fn listed(host: &Shared, account: &Value) -> Option<(String, Vec<Arc<Endpoint>>)> {
    let token = token(account)?;
    let place = Place::of(host.accounts.issuer(), Some(account));
    // It changes with the plan of the account.
    let user = place.user(token).await.unwrap_or_default();
    let root = user.endpoints.api.and_then(|own| place.trusted(&own));
    let root = root.or_else(|| address(&place.issuer, USUAL, Some(account)))?;
    let request = http().ok()?.get(format!("{root}/models"));
    let request = request.header("x-github-api-version", VERSION);
    let reply = request.bearer_auth(token).send().await.ok()?;
    let reply = reply.error_for_status().ok()?;
    let body = serde_json::from_slice::<Value>(&reply.bytes().await.ok()?).ok()?;
    let catalog = host.models.catalog.current();
    let models = body["data"].as_array()?.iter().filter_map(|own| {
        // One that cannot be read is left out, not all of them.
        let own = Listed::deserialize(own).ok()?;
        let mut known = catalog.models.iter().filter(|own| own.provider == ID);
        let known = known.find(|known| known.id == own.id);
        own.model(&root, known.and_then(|own| own.known()))
    });
    let mut models = models.collect::<Vec<_>>();
    models.sort_by_key(|own| std::cmp::Reverse(own.released));
    let models = models.into_iter();
    let models = models.map(|own| Arc::new(Endpoint::listed(ID, own.capped(ID, false))));
    Some((format!("{root} {body}"), models.collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enterprise_addresses_are_domains() {
        assert_eq!(
            domain("https://Company.ghe.com/").as_deref(),
            Some("company.ghe.com")
        );
        for wrong in ["", "company", "a.b/c", "a@b.c", "a.b:80"] {
            assert_eq!(domain(wrong), None, "{wrong}");
        }
        let account = json!({"metadata":{"enterpriseUrl":"company.ghe.com"}});
        let own = |base: &str, account| address(&Issuer(None), base, account);
        assert_eq!(
            own("https://api.githubcopilot.com/v1", Some(&account)).as_deref(),
            Some("https://copilot-api.company.ghe.com/v1")
        );
        let account = json!({"metadata":{"apiEndpoint":"http://evil.example"}});
        assert_eq!(own(USUAL, Some(&account)).as_deref(), Some(USUAL));
        assert_eq!(own("https://other.example", None), None);
    }

    #[test]
    fn models_are_asked_as_copilot_says() {
        let all = ["/chat/completions".to_owned(), "/v1/messages".to_owned()];
        assert!(wire("claude", Some(&all)) == Wire::Messages);
        assert!(wire("gpt-6-sol", None) == Wire::Responses);
        assert!(wire("gpt-5-mini", None) == Wire::Chat);
        assert!(wire("gpt-4o", None) == Wire::Chat);
        let own = json!({"id":"m","name":"M","version":"m-2026-05-01","model_picker_enabled":true,
            "supported_endpoints":["/v1/messages"],
            "billing":{"token_prices":{"batch_size":1_000_000,"default":{"cache_price":10,"input_price":100,"output_price":500}}},
            "capabilities":{"family":"f","limits":{"max_output_tokens":10,"max_prompt_tokens":90},
                "supports":{"tool_calls":true,"vision":true,"max_thinking_budget":4000}}});
        let own = Listed::deserialize(own)
            .unwrap()
            .model("https://a", None)
            .unwrap();
        assert_eq!(own.base, "https://a/v1");
        assert_eq!(own.cost[0]["output"], 5.0);
        assert_eq!(own.released, catalog::released("2026-05-01"));
        assert_eq!(own.variants[1].settings["thinking"]["budgetTokens"], 3999);
    }
}
