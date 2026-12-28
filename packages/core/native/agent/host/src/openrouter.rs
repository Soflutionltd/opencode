//! Accounts of OpenRouter: the sign-in that makes a key for ArcCode, and whether an account only has
//! the free models, as one without credit does.
use super::{
    Shared,
    chatgpt::Issuer,
    loopback::{self, Grant, Loopback, Outcome},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;

pub const ID: &str = "openrouter";
pub const METHOD: &str = "openrouter-browser";
/// How often an account is asked whether it has credit.
const EVERY: Duration = Duration::from_secs(10 * 60);

pub fn method() -> Value {
    json!({"type":"oauth","id":METHOD,"label":"Free account, in the browser"})
}

fn address(issuer: &Issuer, path: &str) -> String {
    match issuer.0 {
        Some(port) => format!("http://127.0.0.1:{port}/openrouter{path}"),
        None => format!("https://openrouter.ai{path}"),
    }
}

fn http() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| "Requests are unavailable".into())
}

pub struct SignIn {
    pub url: String,
    pub instructions: String,
    issuer: Issuer,
    verifier: String,
    loopback: Loopback,
}

impl SignIn {
    pub async fn start(issuer: Issuer) -> Result<Self, String> {
        let unavailable = |_| "Cannot listen for the browser".to_owned();
        let listener = loopback::bind(0).await.map_err(unavailable)?;
        let port = listener.local_addr().map_err(unavailable)?.port();
        let (state, verifier) = (loopback::random()?, loopback::random()?);
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("callback_url", &format!("http://localhost:{port}/callback"))
            .append_pair(
                "code_challenge",
                &URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier)),
            )
            .append_pair("code_challenge_method", "S256")
            .append_pair("key_label", "ArcCode")
            .append_pair("state", &state)
            .finish();
        Ok(Self {
            url: format!("{}?{query}", address(&issuer, "/auth")),
            instructions: "Sign in to OpenRouter or create an account in your browser. No card is needed for the free models.".into(),
            issuer,
            verifier,
            loopback: Loopback::new(listener, "/callback", "OpenRouter", &state),
        })
    }

    pub fn callback(&self) -> loopback::Callback {
        self.loopback.callback()
    }

    pub async fn run(self, limit: Duration, save: impl AsyncFnOnce(Outcome) -> Result<(), String>) {
        let (issuer, verifier) = (self.issuer, self.verifier);
        let trade = async |grant: Grant| trade(&issuer, &verifier, &grant.code).await;
        self.loopback.run(limit, trade, save).await;
    }
}

/// The key the user allowed, with what is known of its account.
async fn trade(issuer: &Issuer, verifier: &str, code: &str) -> Result<Value, String> {
    #[derive(Deserialize)]
    struct Made {
        key: String,
    }
    let failed = |_| "OpenRouter could not be reached".to_owned();
    let body = json!({"code":code,"code_verifier":verifier,"code_challenge_method":"S256"});
    let request = http()?.post(address(issuer, "/api/v1/auth/keys"));
    let reply = request.json(&body).send().await.map_err(failed)?;
    if reply.status() != StatusCode::OK {
        return Err("OpenRouter refused the sign-in".into());
    }
    let made = reply.json::<Made>().await;
    let made = made.map_err(|_| "OpenRouter gave an unknown answer")?;
    if made.key.is_empty() || made.key.chars().any(char::is_control) {
        return Err("OpenRouter gave an unusable key".into());
    }
    let free = free(issuer, &made.key).await;
    Ok(json!({"type":"key","key":made.key,"metadata":{"free":free.unwrap_or_default()}}))
}

/// Whether the account never had credit, when it says so.
async fn free(issuer: &Issuer, key: &str) -> Option<bool> {
    #[derive(Deserialize)]
    struct Own {
        is_free_tier: bool,
    }
    #[derive(Deserialize)]
    struct Page {
        data: Own,
    }
    let request = http().ok()?.get(address(issuer, "/api/v1/key"));
    let reply = request.bearer_auth(key).send().await.ok()?;
    let page = reply.error_for_status().ok()?.json::<Page>().await.ok()?;
    Some(page.data.is_free_tier)
}

/// Follows whether the account in use has credit, until the service stops.
pub async fn follow(host: Shared) {
    loop {
        if let Some((id, known, key)) = account(&host).await
            && let Some(now) = free(&host.accounts.issuer(), &key).await
            && host.accounts.tier(&id, now).unwrap_or(known) != now
        {
            host.listed();
        }
        tokio::select! {
            () = tokio::time::sleep(EVERY) => {}
            () = host.accounts.openrouter.notified() => {}
        }
    }
}

/// The account in use, what its sign-in said of it, and its key.
async fn account(host: &Shared) -> Option<(String, bool, String)> {
    let saved = super::connect::saved(host).await.ok()?;
    let own = saved.into_iter().rfind(|own| own.integration == ID)?;
    let key = own.value["key"].as_str()?.to_owned();
    Some((own.id, told(&own.value), key))
}

/// What the sign-in said of an account.
pub fn told(account: &Value) -> bool {
    account["metadata"]["free"] == true
}
