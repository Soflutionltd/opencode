//! ChatGPT accounts: the Codex sign-ins, Sign in with ChatGPT, their tokens and renewal.
use arccode_agent_runtime::auth::Exchange;
use axum::{
    Router,
    extract::{RawQuery, State},
    http::StatusCode,
    response::{Html, IntoResponse, Response},
    routing::get,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{net::TcpListener, sync::oneshot};

pub const EXPIRED: &str = "This ChatGPT sign-in has expired or was revoked. Connect again.";
const ISSUER: &str = "https://auth.openai.com";
const RESOURCE: &str = "https://api.openai.com/v1";
const SCOPE: &str = "chatgpt.tokens.use.direct";
/// OpenAI issues a client of its own on the first sign-in and returns it on the callback.
const REGISTRATION: &str = "dynamic_agent_client";
/// The client of OpenAI's own Codex, known beforehand, so nobody has to name a connection.
const CODEX: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
/// The only addresses OpenAI sends Codex sign-ins back to.
const PORTS: [u16; 2] = [1455, 1457];
const LIMIT: Duration = Duration::from_secs(30);

/// How an account signed in, in the order they are offered.
#[derive(Clone, Copy, PartialEq)]
pub enum Method {
    Browser,
    Device,
    Sharing,
}

impl Method {
    pub const ALL: [Self; 3] = [Self::Browser, Self::Device, Self::Sharing];

    pub fn id(self) -> &'static str {
        match self {
            Self::Browser => "chatgpt-browser",
            Self::Device => "chatgpt-headless",
            Self::Sharing => "chatgpt-token-sharing",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Browser => "Codex browser",
            Self::Device => "Codex device code",
            Self::Sharing => "Sign in with ChatGPT",
        }
    }

    pub fn find(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|method| method.id() == id)
    }

    pub fn of(account: &Value) -> Option<Self> {
        Self::find(account["methodID"].as_str()?)
    }

    fn token(self) -> &'static str {
        match self {
            Self::Sharing => "/api/accounts/oauth/token",
            _ => "/oauth/token",
        }
    }
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn random() -> Result<String, String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| "Random numbers are unavailable")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Where sign-in requests go. Only fixtures replace OpenAI, with a port of this computer.
#[derive(Clone, Default)]
pub struct Issuer(pub Option<std::num::NonZeroU16>);

impl Issuer {
    fn url(&self, path: &str) -> String {
        match self.0 {
            Some(port) => format!("http://127.0.0.1:{port}{path}"),
            None => format!("{ISSUER}{path}"),
        }
    }

    async fn post(&self, path: &str, form: &[(&str, &str)]) -> Result<(u16, Value), String> {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        self.send(path, "application/x-www-form-urlencoded", body)
            .await
    }

    async fn send(&self, path: &str, kind: &str, body: String) -> Result<(u16, Value), String> {
        let agent = concat!("opencode/arccode/", env!("CARGO_PKG_VERSION"), "/arccode");
        let exchange = Exchange::default();
        let url = self.url(path);
        let request = exchange.post(&url, agent, kind, body);
        let reply = tokio::time::timeout(LIMIT, request)
            .await
            .map_err(|_| "Authorization request timed out")??;
        Ok((
            reply.status,
            serde_json::from_slice(&reply.body).unwrap_or_default(),
        ))
    }
}

/// A sign-in waiting for the user.
pub struct SignIn {
    pub url: String,
    pub instructions: String,
    /// Takes the final address when the browser cannot reach this computer.
    pub callback: Option<Callback>,
    flow: Flow,
}

enum Flow {
    Browser {
        pending: Box<Pending>,
        listener: TcpListener,
        callback: Callback,
        received: oneshot::Receiver<Received>,
    },
    Device {
        issuer: Issuer,
        id: String,
        code: String,
        interval: Duration,
    },
}

pub enum Outcome {
    Account(Value),
    Failed(String),
    Expired,
}

/// What the browser brought back, and where its page waits for the outcome.
struct Received {
    answer: Result<Grant, String>,
    page: Option<oneshot::Sender<Result<(), String>>>,
}

struct Grant {
    code: String,
    client: Option<String>,
}

/// Takes one redirect, from the browser or pasted by the user.
#[derive(Clone)]
pub struct Callback {
    state: Arc<str>,
    send: Arc<Mutex<Option<oneshot::Sender<Received>>>>,
}

impl Callback {
    /// A redirect of another sign-in is refused without ending this one.
    fn read(&self, query: &str) -> Result<Result<Grant, String>, &'static str> {
        let mut fields: HashMap<_, _> = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        if fields.remove("state").as_deref() != Some(&*self.state) {
            return Err("This URL belongs to a different sign-in");
        }
        let error = fields.remove("error");
        if let Some(error) = fields.remove("error_description").or(error) {
            return Ok(Err(error));
        }
        let code = fields.remove("code").filter(|code| !code.is_empty());
        Ok(Ok(Grant {
            code: code.ok_or("The URL does not contain an authorization code")?,
            client: fields.remove("client_id"),
        }))
    }

    fn deliver(&self, received: Received) -> bool {
        let sender = self
            .send
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        sender.is_some_and(|sender| sender.send(received).is_ok())
    }

    pub fn paste(&self, text: &str) -> Result<(), &'static str> {
        let url = url::Url::parse(text.trim())
            .map_err(|_| "Paste the full URL from the browser's address bar")?;
        let answer = self.read(url.query().unwrap_or_default())?;
        self.deliver(Received { answer, page: None });
        Ok(())
    }
}

async fn redirected(State(callback): State<Callback>, RawQuery(query): RawQuery) -> Response {
    let answer = match callback.read(query.as_deref().unwrap_or_default()) {
        Ok(answer) => answer,
        Err(reason) => return page(Some(reason)),
    };
    let (page_sender, outcome) = oneshot::channel();
    if !callback.deliver(Received {
        answer,
        page: Some(page_sender),
    }) {
        return (StatusCode::CONFLICT, "Sign-in already received").into_response();
    }
    match outcome.await {
        Ok(Ok(())) => page(None),
        Ok(Err(reason)) => page(Some(&reason)),
        Err(_) => page(Some("The sign-in was cancelled")),
    }
}

fn page(error: Option<&str>) -> Response {
    let (status, title, text) = match error {
        None => (
            StatusCode::OK,
            "Signed in",
            "ArcCode is now connected to ChatGPT. You can close this window.".to_owned(),
        ),
        Some(reason) => (
            StatusCode::BAD_REQUEST,
            "Sign-in failed",
            format!("{reason}. Close this window and try again from ArcCode."),
        ),
    };
    let text = text
        .replace("..", ".")
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let body = format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>{title} · ArcCode</title>
<style>:root{{color-scheme:light dark}}body{{font:16px/1.5 system-ui;margin:0;min-height:100vh;display:grid;place-items:center;text-align:center}}main{{max-width:28rem;padding:2rem}}h1{{font-size:1.25rem;font-weight:600}}p{{opacity:.7}}</style>
<main role="status"><h1>{title}</h1><p>{text}</p></main></html>"#
    );
    let headers = [
        (
            "content-security-policy",
            "default-src 'none'; style-src 'unsafe-inline'",
        ),
        ("cache-control", "no-store"),
        ("referrer-policy", "no-referrer"),
    ];
    (status, headers, Html(body)).into_response()
}

async fn bind(port: u16) -> Result<TcpListener, std::io::Error> {
    TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await
}

/// Another Codex sign-in may hold the port: it is asked to give up first, as Codex does.
async fn codex_listener() -> Result<TcpListener, String> {
    for port in PORTS {
        for attempt in 0..10 {
            match bind(port).await {
                Ok(listener) => return Ok(listener),
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {}
                Err(_) => return Err("Cannot listen for the browser".into()),
            }
            if attempt == 0 && port == PORTS[0] {
                let cancel = reqwest::Client::new()
                    .get(format!("http://localhost:{port}/cancel"))
                    .timeout(Duration::from_secs(2));
                let _ = cancel.send().await;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    Err("OpenAI browser login needs local port 1455 or 1457, but both are already in use. Stop the processes using those ports or choose Codex device code, then try again.".into())
}

impl SignIn {
    /// `expired` is the account to reconnect. Any other sign-in adds one.
    pub async fn start(
        issuer: Issuer,
        method: Method,
        computer: &str,
        expired: Option<&Value>,
    ) -> Result<Self, String> {
        if method == Method::Device {
            return Self::device(issuer).await;
        }
        let codex = method == Method::Browser;
        let listener = if codex && issuer.0.is_none() {
            codex_listener().await?
        } else {
            bind(0).await.map_err(|_| "Cannot listen for the browser")?
        };
        let port = listener.local_addr().map_err(|_| "Cannot listen")?.port();
        let name = if codex { "localhost" } else { "127.0.0.1" };
        let redirect = format!("http://{name}:{port}/auth/callback");
        let (state, nonce, verifier) = (random()?, random()?, random()?);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
        let expired = expired.filter(|value| Method::of(value) == Some(method));
        let field = |name: &str| expired.and_then(|value| value["metadata"][name].as_str());
        let client = if codex {
            Some(CODEX.to_owned())
        } else {
            field("clientID").map(str::to_owned)
        };
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("client_id", client.as_deref().unwrap_or(REGISTRATION));
        query.extend_pairs([
            ("response_type", "code"),
            ("redirect_uri", &redirect),
            ("state", &state),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
        ]);
        let identity = "openid profile email offline_access";
        if codex {
            query.extend_pairs([
                ("scope", identity),
                ("id_token_add_organizations", "true"),
                ("codex_cli_simplified_flow", "true"),
                ("originator", "opencode"),
            ]);
        } else {
            let scope = format!("{identity} resource.invoke {SCOPE}");
            query.extend_pairs([
                ("scope", scope.as_str()),
                ("resource", RESOURCE),
                ("nonce", &nonce),
                ("ext_agent_host_id", computer),
            ]);
            if client.is_none() {
                query.append_pair("agent_name_hint", "ArcCode");
            }
            if let Some(email) = field("email") {
                query.append_pair("login_hint", email);
            }
        }
        let path = if codex {
            "/oauth/authorize"
        } else {
            "/api/accounts/authorize"
        };
        let url = issuer.url(&format!("{path}?{}", query.finish()));
        let (send, received) = oneshot::channel();
        let callback = Callback {
            state: state.into(),
            send: Arc::new(Mutex::new(Some(send))),
        };
        Ok(Self {
            url,
            instructions:
                "Complete authorization in your browser. This window will close automatically."
                    .into(),
            callback: Some(callback.clone()),
            flow: Flow::Browser {
                pending: Box::new(Pending {
                    issuer,
                    method,
                    client,
                    redirect,
                    verifier,
                    nonce,
                }),
                listener,
                callback,
                received,
            },
        })
    }

    async fn device(issuer: Issuer) -> Result<Self, String> {
        let body = json!({"client_id":CODEX}).to_string();
        let path = "/api/accounts/deviceauth/usercode";
        let (status, reply) = issuer.send(path, "application/json", body).await?;
        if status != 200 {
            return Err(format!("Request failed: {status}"));
        }
        let text = |name: &str| reply[name].as_str().map(str::to_owned);
        let missing = "OpenAI did not return a device code";
        let code = text("user_code").ok_or(missing)?;
        let interval = &reply["interval"];
        let seconds = interval
            .as_u64()
            .or_else(|| interval.as_str()?.parse().ok())
            .unwrap_or(5);
        Ok(Self {
            url: issuer.url("/codex/device"),
            instructions: format!("Enter code: {code}"),
            callback: None,
            flow: Flow::Device {
                id: text("device_auth_id").ok_or(missing)?,
                code,
                interval: Duration::from_secs(seconds.clamp(1, 60)),
                issuer,
            },
        })
    }

    /// Waits for the user, gives the account to `save` and shows its result in the browser.
    pub async fn run(self, limit: Duration, save: impl AsyncFnOnce(Outcome) -> Result<(), String>) {
        let judge = |result| match result {
            Ok(value) => Outcome::Account(value),
            Err(reason) => Outcome::Failed(reason),
        };
        match self.flow {
            Flow::Device {
                issuer,
                id,
                code,
                interval,
            } => {
                let outcome = tokio::time::timeout(limit, poll(issuer, &id, &code, interval)).await;
                let _ = save(outcome.map_or(Outcome::Expired, judge)).await;
            }
            Flow::Browser {
                pending,
                listener,
                callback,
                received,
            } => {
                let app = Router::new()
                    .route("/auth/callback", get(redirected))
                    .with_state(callback);
                let (done, stop) = oneshot::channel::<()>();
                let serving = std::future::IntoFuture::into_future(
                    axum::serve(listener, app).with_graceful_shutdown(async move {
                        let _ = stop.await;
                    }),
                );
                let settle = async move {
                    match tokio::time::timeout(limit, received).await {
                        Ok(Ok(Received { answer, page })) => {
                            let value = match answer {
                                Ok(grant) => pending.exchange(grant).await,
                                Err(reason) => Err(reason),
                            };
                            let result = save(judge(value)).await;
                            if let Some(page) = page {
                                let _ = page.send(result);
                            }
                        }
                        Ok(Err(_)) => {
                            let _ = save(Outcome::Failed("Authorization failed".into())).await;
                        }
                        Err(_) => {
                            let _ = save(Outcome::Expired).await;
                        }
                    }
                    let _ = done.send(());
                    // Time for the page to reach the browser.
                    tokio::time::sleep(Duration::from_secs(5)).await;
                };
                tokio::select! { _=serving=>{}, ()=settle=>{} }
            }
        }
    }
}

/// Asks until the user typed the code on OpenAI's page.
async fn poll(issuer: Issuer, id: &str, code: &str, interval: Duration) -> Result<Value, String> {
    let body = json!({"device_auth_id":id,"user_code":code}).to_string();
    let path = "/api/accounts/deviceauth/token";
    loop {
        let (status, reply) = issuer.send(path, "application/json", body.clone()).await?;
        match status {
            200 => {
                let text = |name: &str| reply[name].as_str().map(str::to_owned);
                let missing = "OpenAI did not return an authorization";
                let pending = Pending {
                    redirect: issuer.url("/deviceauth/callback"),
                    issuer,
                    method: Method::Device,
                    client: Some(CODEX.into()),
                    verifier: text("code_verifier").ok_or(missing)?,
                    nonce: String::new(),
                };
                let code = text("authorization_code").ok_or(missing)?;
                return pending.exchange(Grant { code, client: None }).await;
            }
            403 | 404 => tokio::time::sleep(interval + Duration::from_secs(3)).await,
            _ => return Err(format!("Device authorization failed: {status}")),
        }
    }
}

struct Pending {
    issuer: Issuer,
    method: Method,
    client: Option<String>,
    redirect: String,
    verifier: String,
    nonce: String,
}

impl Pending {
    /// Trades what the browser brought back for an account.
    async fn exchange(&self, grant: Grant) -> Result<Value, String> {
        // A repeated consent may omit the client.
        if let (Some(saved), Some(returned)) = (&self.client, &grant.client)
            && saved != returned
        {
            return Err(
                "ChatGPT returned a different client than this connection. Connect again.".into(),
            );
        }
        let client = self
            .client
            .clone()
            .or(grant.client)
            .ok_or("ChatGPT sign-in did not return a client ID. Connect again.")?;
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("client_id", &client),
            ("code", &grant.code),
            ("code_verifier", &self.verifier),
            ("redirect_uri", &self.redirect),
        ];
        if self.method == Method::Sharing {
            form.push(("resource", RESOURCE));
        }
        let (status, tokens) = self.issuer.post(self.method.token(), &form).await?;
        if status != 200 {
            return Err(format!("Request failed: {status}"));
        }
        let metadata = if self.method == Method::Sharing {
            self.identity(&tokens, &client).await?
        } else {
            json!({})
        };
        account(&tokens, self.method, metadata, None)
            .ok_or_else(|| "ChatGPT sign-in did not return its tokens.".into())
    }

    async fn identity(&self, tokens: &Value, client: &str) -> Result<Value, String> {
        let scopes = tokens["scope"].as_str().unwrap_or_default();
        if !scopes.split(' ').any(|scope| scope == SCOPE) {
            return Err("ChatGPT sign-in finished without token sharing. Sign in again and allow token sharing, or connect OpenAI with an API key.".into());
        }
        let token = tokens["id_token"]
            .as_str()
            .ok_or("ChatGPT sign-in did not return an ID token.")?;
        let email = self
            .verify(token, client)
            .await
            .ok_or("ChatGPT sign-in returned an invalid ID token.")?;
        let mut metadata = json!({"clientID":client});
        if let Some(email) = email {
            metadata["email"] = json!(email);
        }
        Ok(metadata)
    }

    async fn verify(&self, token: &str, client: &str) -> Option<Option<String>> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(LIMIT)
            .build()
            .ok()?;
        let url = self.issuer.url("/.well-known/jwks.json");
        let reply = http.get(url).send().await.ok()?.error_for_status().ok()?;
        let keys: Value = serde_json::from_slice(&reply.bytes().await.ok()?).ok()?;
        let claims = signed(token, &keys)?;
        valid(&claims, client, &self.nonce, now() / 1000)
            .then(|| claims["email"].as_str().map(str::to_owned))
    }
}

/// The claims of a token signed by one of `keys`.
fn signed(token: &str, keys: &Value) -> Option<Value> {
    let (content, signature) = token.rsplit_once('.')?;
    let (header, claims) = content.split_once('.')?;
    let decode = |text: &str| URL_SAFE_NO_PAD.decode(text).ok();
    let header: Value = serde_json::from_slice(&decode(header)?).ok()?;
    if header["alg"] != "RS256" || !header["crit"].is_null() {
        return None;
    }
    let signature = decode(signature)?;
    keys["keys"].as_array()?.iter().find(|key| {
        let matches = key["kty"] == "RSA"
            && (header["kid"].is_null() || key["kid"] == header["kid"])
            && (key["alg"].is_null() || key["alg"] == "RS256")
            && (key["use"].is_null() || key["use"] == "sig");
        let part = |name: &str| key[name].as_str().and_then(decode);
        let (true, Some(n), Some(e)) = (matches, part("n"), part("e")) else {
            return false;
        };
        ring::signature::RsaPublicKeyComponents { n, e }
            .verify(
                &ring::signature::RSA_PKCS1_2048_8192_SHA256,
                content.as_bytes(),
                &signature,
            )
            .is_ok()
    })?;
    serde_json::from_slice(&decode(claims)?).ok()
}

fn valid(claims: &Value, client: &str, nonce: &str, now: i64) -> bool {
    let audience = match &claims["aud"] {
        Value::Array(list) => list.iter().any(|item| item == client),
        single => single == client,
    };
    let subject = claims["sub"].as_str().unwrap_or_default();
    audience
        && claims["iss"] == ISSUER
        && claims["nonce"] == nonce
        && !subject.trim().is_empty()
        && claims["exp"].as_f64().is_some_and(|end| end > now as f64)
        && (claims["nbf"].is_null() || claims["nbf"].as_f64().is_some_and(|at| at <= now as f64))
}

/// The ChatGPT workspace a Codex token is for. It only routes requests, so it is read unchecked.
fn workspace(tokens: &Value) -> Option<String> {
    ["id_token", "access_token"].iter().find_map(|name| {
        let part = tokens[name].as_str()?.split('.').nth(1)?;
        let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).ok()?).ok()?;
        [
            &claims["chatgpt_account_id"],
            &claims["https://api.openai.com/auth"]["chatgpt_account_id"],
            &claims["organizations"][0]["id"],
        ]
        .into_iter()
        .find_map(|id| id.as_str().map(str::to_owned))
    })
}

fn account(
    tokens: &Value,
    method: Method,
    mut metadata: Value,
    previous: Option<&str>,
) -> Option<Value> {
    let text = |name: &str| tokens[name].as_str().filter(|text| !text.is_empty());
    let lifetime = tokens["expires_in"].as_i64().unwrap_or(3600).max(0);
    if method != Method::Sharing {
        if let Some(id) = workspace(tokens) {
            metadata["accountID"] = json!(id);
        }
    } else if let Some(scope) = tokens["scope"].as_str() {
        metadata["scopes"] = scope.split(' ').filter(|item| !item.is_empty()).collect();
    }
    Some(
        json!({"type":"oauth","methodID":method.id(),"access":text("access_token")?,
        "refresh":text("refresh_token").or(previous)?,"expires":now()+lifetime*1000,"metadata":metadata}),
    )
}

pub enum Renewal {
    Renewed(Value),
    /// OpenAI ended the sign-in: only a new one helps.
    Refused,
    Failed(String),
}

/// Codex refuses a finished sign-in with one of these instead of `invalid_grant`.
const ENDED: [&str; 3] = [
    "refresh_token_expired",
    "refresh_token_reused",
    "refresh_token_invalidated",
];

/// Sends the renewal once: its token works a single time, so a lost answer is never asked again.
pub async fn renew(issuer: &Issuer, method: Method, value: &Value) -> Renewal {
    let refresh = value["refresh"].as_str().unwrap_or_default();
    let sharing = method == Method::Sharing;
    let client = if sharing {
        value["metadata"]["clientID"].as_str()
    } else {
        Some(CODEX)
    };
    let Some(client) = client else {
        return Renewal::Refused;
    };
    let mut form = vec![
        ("grant_type", "refresh_token"),
        ("client_id", client),
        ("refresh_token", refresh),
    ];
    if sharing {
        form.push(("resource", RESOURCE));
    }
    let (status, body) = match issuer.post(method.token(), &form).await {
        Ok(reply) => reply,
        Err(reason) => return Renewal::Failed(reason),
    };
    if status != 200 {
        let code = body["error"]["code"].as_str().unwrap_or_default();
        return if body["error"] == "invalid_grant" || ENDED.contains(&code) {
            Renewal::Refused
        } else {
            Renewal::Failed(format!("Request failed: {status}"))
        };
    }
    let metadata = value["metadata"].as_object().cloned().unwrap_or_default();
    account(&body, method, metadata.into(), Some(refresh)).map_or_else(
        || Renewal::Failed("ChatGPT did not return its tokens".into()),
        Renewal::Renewed,
    )
}

/// Ends the sign-in at OpenAI. The account is removed here whatever the answer.
pub async fn revoke(issuer: &Issuer, value: &Value) {
    let (Some(client), Some(token)) = (
        value["metadata"]["clientID"].as_str(),
        value["refresh"].as_str().filter(|token| !token.is_empty()),
    ) else {
        return;
    };
    let form = [
        ("token", token),
        ("token_type_hint", "refresh_token"),
        ("client_id", client),
    ];
    let request = issuer.post("/api/accounts/oauth/revoke", &form);
    let answer = tokio::time::timeout(Duration::from_secs(5), request).await;
    if !matches!(answer, Ok(Ok((200, _)))) {
        eprintln!("ChatGPT sign-out was not confirmed. The account was removed from ArcCode.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_identity_must_be_for_this_client_this_attempt_and_still_valid() {
        let good = json!({"iss":ISSUER,"aud":"app","nonce":"n","sub":"user","exp":100});
        assert!(valid(&good, "app", "n", 99));
        assert!(!valid(&good, "app", "n", 100));
        assert!(!valid(&good, "other", "n", 99));
        assert!(!valid(&good, "app", "other", 99));
        for (name, value) in [
            ("iss", json!("https://someone-else.example")),
            ("sub", json!(" ")),
            ("sub", Value::Null),
            ("exp", Value::Null),
            ("aud", json!(["other"])),
            ("nbf", json!(200)),
        ] {
            let mut claims = good.clone();
            claims[name] = value;
            assert!(!valid(&claims, "app", "n", 99), "{claims}");
        }
    }

    #[tokio::test]
    async fn a_redirect_counts_once_and_only_for_its_own_sign_in() {
        let sign_in = SignIn::start(Issuer::default(), Method::Sharing, "urn:uuid:a", None)
            .await
            .unwrap();
        let url = url::Url::parse(&sign_in.url).unwrap();
        let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(url.host_str(), Some("auth.openai.com"));
        assert_eq!(query["client_id"], REGISTRATION);
        let redirect = &query["redirect_uri"];
        let callback = sign_in.callback.unwrap();
        assert!(callback.paste("code").is_err());
        let other = format!("{redirect}?state=other&code=a");
        assert!(callback.paste(&other).is_err());
        let own = format!("{redirect}?state={}", query["state"]);
        assert!(callback.paste(&own).is_err());
        callback
            .paste(&format!("{own}&code=a&client_id=b"))
            .unwrap();
        let Flow::Browser { received, .. } = sign_in.flow else {
            unreachable!()
        };
        let grant = received.await.unwrap().answer.ok().unwrap();
        assert_eq!((&*grant.code, grant.client.as_deref()), ("a", Some("b")));
    }
}
