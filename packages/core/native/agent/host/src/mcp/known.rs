//! How a server is shown: its name and its picture. Both are kept, so that a conversation still shows
//! them once the server is gone.
use super::{Config, client::Client};
use crate::{Reply, Shared, library, unavailable};
use arccode_server::{conversation::now, looks::Look};
use axum::{Json, extract::State};
use base64::{Engine, prelude::BASE64_STANDARD};
use serde_json::json;
use std::time::Duration;

/// A picture larger than this is no icon.
const WEIGHT: usize = 256 * 1024;
const TITLE: usize = 40;
const PATIENCE: Duration = Duration::from_secs(10);
/// What was found is looked for again after this.
const FRESH: i64 = 7 * 24 * 60 * 60 * 1000;

/// A server says its name in full, such as "GitHub MCP Server".
fn short(title: &str) -> Option<String> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut own = &*title;
    for end in [" server", " mcp"] {
        let at = own.len().saturating_sub(end.len());
        if own
            .get(at..)
            .is_some_and(|tail| tail.eq_ignore_ascii_case(end))
        {
            own = &own[..at];
        }
    }
    let own = own.chars().filter(|letter| !letter.is_control());
    let own = own.take(TITLE).collect::<String>();
    (!own.is_empty()).then_some(own)
}

/// The name in the settings, such as `google-play`, as a name is written.
pub(super) fn capital(name: &str) -> String {
    const INITIALS: [&str; 7] = ["ai", "api", "cf", "mcp", "pdf", "sql", "ui"];
    if name.contains(char::is_uppercase) {
        return name.to_owned();
    }
    let words = name.split(['-', '_', ' ']).filter(|word| !word.is_empty());
    let words = words.map(|word| {
        if INITIALS.contains(&word) {
            return word.to_uppercase();
        }
        let mut letters = word.chars();
        let first = letters.next().into_iter().flat_map(char::to_uppercase);
        first.chain(letters).collect()
    });
    words.collect::<Vec<String>>().join(" ")
}

/// The kind of a picture, by its first bytes.
fn kind(bytes: &[u8]) -> Option<&'static str> {
    let head = &bytes[..bytes.len().min(1024)];
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, ..] => Some("image/jpeg"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ if head.windows(4).any(|own| own == b"<svg") => Some("image/svg+xml"),
        _ => None,
    }
}

async fn fetch(address: &str) -> Option<Vec<u8>> {
    // An address inside a network would let a server look around there.
    let outside = |url: &url::Url| {
        let named = matches!(url.host(), Some(url::Host::Domain(name)) if name.contains('.') && !name.ends_with(".local"));
        url.scheme() == "https" && named
    };
    let url = url::Url::parse(address).ok().filter(outside)?;
    let follow = reqwest::redirect::Policy::custom(move |next| {
        if next.previous().len() < 4 && outside(next.url()) {
            next.follow()
        } else {
            next.stop()
        }
    });
    let web = reqwest::Client::builder()
        .user_agent("arccode")
        .redirect(follow)
        .timeout(PATIENCE)
        .build()
        .ok()?;
    let mut reply = web.get(url).send().await.ok()?;
    if !reply.status().is_success() {
        return None;
    }
    let mut body = Vec::new();
    while let Some(part) = reply.chunk().await.ok()? {
        if body.len() + part.len() > WEIGHT {
            return None;
        }
        body.extend_from_slice(&part);
    }
    Some(body)
}

/// A picture as clients get it, whatever its address said it was.
async fn picture(address: &str) -> Option<String> {
    let bytes = match address.strip_prefix("data:") {
        Some(own) => {
            let (about, own) = own.split_once(',')?;
            if own.len() > WEIGHT * 2 {
                return None;
            }
            match about.ends_with(";base64") {
                true => BASE64_STANDARD.decode(own.trim()).ok()?,
                false => {
                    let own = own.replace('+', "%2B");
                    url::form_urlencoded::parse(own.as_bytes())
                        .next()?
                        .0
                        .into_owned()
                        .into_bytes()
                }
            }
        }
        None => fetch(address).await?,
    };
    let kind = kind(&bytes).filter(|_| bytes.len() <= WEIGHT)?;
    Some(format!(
        "data:{kind};base64,{}",
        BASE64_STANDARD.encode(bytes)
    ))
}

/// Keeps how a server that just connected is shown: as it says, else as the library does.
pub async fn learn(host: &Shared, name: &str, config: &Config, client: &Client) {
    let key = super::plain(name);
    let own = key.clone();
    let Ok(before) = host
        .read(move |db| db.look(&own).map_err(|_| unavailable()))
        .await
    else {
        return;
    };
    let said = client.title.as_deref().and_then(short);
    let same = before.as_ref().is_some_and(|own| {
        own.name == name && own.said == said && now().saturating_sub(own.at) < FRESH
    });
    if same {
        return;
    }
    let (url, command) = match config {
        Config::Local { command, .. } => (None, &command[..]),
        Config::Remote { url, .. } => (Some(&**url), &[][..]),
    };
    let listed = library::shown(host, name, url, command).await;
    let (title, drawn) = listed.unwrap_or_default();
    let mut icon = None;
    for address in client.icons.iter().chain(&drawn) {
        icon = picture(address).await;
        if icon.is_some() {
            break;
        }
    }
    // Without a network, the picture of before stays.
    let icon = icon.or_else(|| {
        let before = before.filter(|own| own.name == name);
        before.and_then(|own| own.icon)
    });
    let look = Look {
        title: said.clone().or(title).unwrap_or_else(|| capital(name)),
        name: name.to_owned(),
        said,
        icon,
        at: now(),
    };
    let kept = host
        .persist(move |db| db.set_look(&key, &look).map_err(|_| unavailable()))
        .await;
    if kept.is_ok() {
        host.feed.send("mcp.looks.changed", &json!({}));
    }
}

pub async fn list(State(host): State<Shared>) -> Reply {
    let looks = host
        .read(|db| db.looks().map_err(|_| unavailable()))
        .await?;
    let looks = looks
        .into_iter()
        .map(|(key, own)| json!({"key":key,"name":own.name,"title":own.title,"icon":own.icon}));
    Ok(Json(json!({"data":looks.collect::<Vec<_>>()})))
}
