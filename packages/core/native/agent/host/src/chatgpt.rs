//! Sign in with ChatGPT: the browser sign-in, its tokens and their renewal.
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

pub const METHOD: &str = "chatgpt-token-sharing";
pub const EXPIRED: &str = "This ChatGPT sign-in has expired or was revoked. Connect again.";
const ISSUER: &str = "https://auth.openai.com";
const RESOURCE: &str = "https://api.openai.com/v1";
const SCOPE: &str = "chatgpt.tokens.use.direct";
/// OpenAI issues a client of its own on the first sign-in and returns it on the callback.
const REGISTRATION: &str = "dynamic_agent_client";
const LIMIT: Duration = Duration::from_secs(30);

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

    async fn post(&self, path: &str, form: &[(&str, &str)]) -> Result<(u16, Vec<u8>), String> {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let agent = concat!("opencode/arccode/", env!("CARGO_PKG_VERSION"), "/arccode");
        let exchange = Exchange::default();
        let url = self.url(path);
        let request = exchange.post(&url, agent, "application/x-www-form-urlencoded", body);
        let reply = tokio::time::timeout(LIMIT, request)
            .await
            .map_err(|_| "Authorization request timed out")??;
        Ok((reply.status, reply.body))
    }
}

/// A sign-in the browser is about to finish.
pub struct SignIn {
    pub url: String,
    pub callback: Callback,
    pub received: oneshot::Receiver<Received>,
    listener: TcpListener,
    issuer: Issuer,
    client: Option<String>,
    redirect: String,
    verifier: String,
    nonce: String,
}

/// What the browser brought back, and where its page waits for the outcome.
pub struct Received {
    pub answer: Result<Grant, String>,
    pub page: Option<oneshot::Sender<Result<(), String>>>,
}

pub struct Grant {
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

impl SignIn {
    /// `expired` is the account to reconnect. Any other sign-in adds one, with a client of its own.
    pub async fn start(
        issuer: Issuer,
        computer: &str,
        expired: Option<&Value>,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| "Cannot listen for the browser")?;
        let port = listener.local_addr().map_err(|_| "Cannot listen")?.port();
        let redirect = format!("http://127.0.0.1:{port}/auth/callback");
        let (state, nonce, verifier) = (random()?, random()?, random()?);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
        let field = |name: &str| expired.and_then(|value| value["metadata"][name].as_str());
        let client = field("clientID").map(str::to_owned);
        let scope = format!("openid profile email offline_access resource.invoke {SCOPE}");
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("client_id", client.as_deref().unwrap_or(REGISTRATION));
        if client.is_none() {
            query.append_pair("agent_name_hint", "OpenCode");
        }
        query.append_pair("ext_agent_host_id", computer);
        if let Some(email) = field("email") {
            query.append_pair("login_hint", email);
        }
        for (name, value) in [
            ("response_type", "code"),
            ("redirect_uri", &redirect),
            ("scope", &scope),
            ("resource", RESOURCE),
            ("state", &state),
            ("nonce", &nonce),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
        ] {
            query.append_pair(name, value);
        }
        let path = format!("/api/accounts/authorize?{}", query.finish());
        let (send, received) = oneshot::channel();
        Ok(Self {
            url: issuer.url(&path),
            callback: Callback {
                state: state.into(),
                send: Arc::new(Mutex::new(Some(send))),
            },
            received,
            listener,
            issuer,
            client,
            redirect,
            verifier,
            nonce,
        })
    }

    /// Serves the browser until `finish` has settled the sign-in and its page is delivered.
    pub async fn serve(self, finish: impl AsyncFnOnce(Pending, oneshot::Receiver<Received>)) {
        let app = Router::new()
            .route("/auth/callback", get(redirected))
            .with_state(self.callback);
        let (done, stop) = oneshot::channel::<()>();
        let serving = std::future::IntoFuture::into_future(
            axum::serve(self.listener, app).with_graceful_shutdown(async move {
                let _ = stop.await;
            }),
        );
        let pending = Pending {
            issuer: self.issuer,
            client: self.client,
            redirect: self.redirect,
            verifier: self.verifier,
            nonce: self.nonce,
        };
        let settle = async move {
            finish(pending, self.received).await;
            let _ = done.send(());
            tokio::time::sleep(Duration::from_secs(5)).await;
        };
        tokio::select! { _=serving=>{}, ()=settle=>{} }
    }
}

pub struct Pending {
    issuer: Issuer,
    client: Option<String>,
    redirect: String,
    verifier: String,
    nonce: String,
}

impl Pending {
    /// Trades what the browser brought back for an account.
    pub async fn exchange(&self, grant: Grant) -> Result<Value, String> {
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
        let form = [
            ("grant_type", "authorization_code"),
            ("client_id", &client),
            ("code", &grant.code),
            ("code_verifier", &self.verifier),
            ("redirect_uri", &self.redirect),
            ("resource", RESOURCE),
        ];
        let (status, body) = self.issuer.post("/api/accounts/oauth/token", &form).await?;
        if status != 200 {
            return Err(format!("Request failed: {status}"));
        }
        let tokens: Value =
            serde_json::from_slice(&body).map_err(|_| "ChatGPT sign-in was not understood")?;
        let scopes = tokens["scope"].as_str().unwrap_or_default();
        if !scopes.split(' ').any(|scope| scope == SCOPE) {
            return Err("ChatGPT sign-in finished without token sharing. Sign in again and allow token sharing, or connect OpenAI with an API key.".into());
        }
        let token = tokens["id_token"]
            .as_str()
            .ok_or("ChatGPT sign-in did not return an ID token.")?;
        let email = self
            .verify(token, &client)
            .await
            .ok_or("ChatGPT sign-in returned an invalid ID token.")?;
        let mut metadata = json!({"clientID":client});
        if let Some(email) = email {
            metadata["email"] = json!(email);
        }
        account(&tokens, metadata, None)
            .ok_or_else(|| "ChatGPT sign-in did not return its tokens.".into())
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

fn account(tokens: &Value, mut metadata: Value, previous: Option<&str>) -> Option<Value> {
    let text = |name: &str| tokens[name].as_str().filter(|text| !text.is_empty());
    let lifetime = tokens["expires_in"].as_i64().unwrap_or(3600).max(0);
    if let Some(scope) = tokens["scope"].as_str() {
        metadata["scopes"] = scope.split(' ').filter(|item| !item.is_empty()).collect();
    }
    Some(
        json!({"type":"oauth","methodID":METHOD,"access":text("access_token")?,
        "refresh":text("refresh_token").or(previous)?,"expires":now()+lifetime*1000,"metadata":metadata}),
    )
}

pub enum Renewal {
    Renewed(Value),
    /// OpenAI ended the sign-in: only a new one helps.
    Refused,
    Failed(String),
}

/// Sends the renewal once: its token works a single time, so a lost answer is never asked again.
pub async fn renew(issuer: &Issuer, value: &Value) -> Renewal {
    let refresh = value["refresh"].as_str().unwrap_or_default();
    let Some(client) = value["metadata"]["clientID"].as_str() else {
        return Renewal::Refused;
    };
    let form = [
        ("grant_type", "refresh_token"),
        ("client_id", client),
        ("refresh_token", refresh),
        ("resource", RESOURCE),
    ];
    let (status, body) = match issuer.post("/api/accounts/oauth/token", &form).await {
        Ok(reply) => reply,
        Err(reason) => return Renewal::Failed(reason),
    };
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    if status != 200 {
        return if body["error"] == "invalid_grant" {
            Renewal::Refused
        } else {
            Renewal::Failed(format!("Request failed: {status}"))
        };
    }
    account(&body, value["metadata"].clone(), Some(refresh)).map_or_else(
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
        let sign_in = SignIn::start(Issuer::default(), "urn:uuid:a", None)
            .await
            .unwrap();
        let url = url::Url::parse(&sign_in.url).unwrap();
        let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(url.host_str(), Some("auth.openai.com"));
        assert_eq!(query["client_id"], REGISTRATION);
        let redirect = &query["redirect_uri"];
        assert!(sign_in.callback.paste("code").is_err());
        assert!(
            sign_in
                .callback
                .paste(&format!("{redirect}?state=other&code=a"))
                .is_err()
        );
        let own = format!("{redirect}?state={}", query["state"]);
        assert!(sign_in.callback.paste(&own).is_err());
        sign_in
            .callback
            .paste(&format!("{own}&code=a&client_id=b"))
            .unwrap();
        let grant = sign_in.received.await.unwrap().answer.unwrap();
        assert_eq!((&*grant.code, grant.client.as_deref()), ("a", Some("b")));
    }
}
