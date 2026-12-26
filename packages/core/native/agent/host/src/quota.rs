//! Tells whether an e-mail address is that of the account in use, so that clients show the limits of
//! the right subscription. The address itself is never given.
use super::{Failure, Reply, Shared, chatgpt::Method, claude, connect, extensions, unavailable};
use axum::Json;
use serde::Deserialize;
use serde_json::{Value, json};

pub const CHATGPT: &str = "arccode.chatgpt";
pub const CLAUDE: &str = "arccode.claude";

#[derive(Deserialize)]
struct Asked {
    #[serde(rename = "credentialID")]
    credential: String,
    email: String,
    #[serde(rename = "modelID")]
    model: Option<String>,
}

fn plain(email: &str) -> String {
    email.trim().to_lowercase()
}

fn address(email: &str) -> bool {
    let parts = email.split_once('@');
    parts.is_some_and(|(name, place)| !name.is_empty() && !place.is_empty() && !place.contains('@'))
        && !email.contains(char::is_whitespace)
}

pub async fn call(host: &Shared, rpc: &str, method: &str, input: Value) -> Reply {
    if method != "matches" {
        let text = format!("Unknown RPC method: {rpc}.{method}");
        return Err(extensions::refused("rpc.method_not_found", &text));
    }
    let wrong = |text: &str| extensions::refused("rpc.invalid_input", text);
    let asked = serde_json::from_value::<Asked>(input);
    let asked = asked.map_err(|error| wrong(&error.to_string()))?;
    if asked.email.encode_utf16().count() > 254 {
        return Err(wrong("The address is too long"));
    }
    let email = plain(&asked.email);
    let same = match (rpc, &asked.model) {
        (CLAUDE, None) => return Err(wrong("Missing key\n  at [\"modelID\"]")),
        _ if !address(&email) => false,
        (CLAUDE, Some(model)) => subscriber(host, &asked.credential, model, &email).await?,
        _ => sharer(host, &asked.credential, &email).await?,
    };
    Ok(Json(json!({"output":same})))
}

/// Labels can be edited, and two sign-ins with the same address may be for different workspaces.
async fn sharer(host: &Shared, credential: &str, email: &str) -> Result<bool, Failure> {
    let saved = host.persist(|db| db.credentials().map_err(|_| unavailable()));
    let saved = saved.await?;
    let mut own = saved.iter().filter(|item| item.integration == "openai");
    let active = own.next_back().filter(|item| {
        item.id == credential
            && !connect::rejected(&item.value)
            && !host.setup.policies.integration("openai", Some(&item.value))
    });
    let same = saved.iter().filter(|item| {
        item.integration == "openai"
            && Method::of(&item.value) == Some(Method::Sharing)
            && !connect::rejected(&item.value)
            && item.value["metadata"]["email"]
                .as_str()
                .is_some_and(|own| plain(own) == email)
    });
    let same = same.map(|item| &item.id).collect::<Vec<_>>();
    Ok(active.is_some_and(|active| same == [&active.id]))
}

/// The program can change accounts without telling, so it is asked each time.
async fn subscriber(
    host: &Shared,
    credential: &str,
    model: &str,
    email: &str,
) -> Result<bool, Failure> {
    let Some(claude) = host.models.claude.as_ref() else {
        return Ok(false);
    };
    let active = connect::active(host, claude::ID).await;
    if active.as_deref() != Some(credential)
        || !claude::connected(host).await?
        || claude.problem().is_some()
        || !claude.models().iter().any(|own| own.id == model)
    {
        return Ok(false);
    }
    let account = claude.account().await;
    Ok(account.is_some_and(|account| {
        account["apiProvider"] == "firstParty"
            && account["apiKeySource"].as_str().is_none_or(str::is_empty)
            && account["subscriptionType"]
                .as_str()
                .is_some_and(|kind| !kind.is_empty())
            && account["tokenSource"] != "none"
            && account["email"]
                .as_str()
                .is_some_and(|own| plain(own) == email)
    }))
}
