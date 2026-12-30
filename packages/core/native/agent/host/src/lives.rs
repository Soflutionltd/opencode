//! What the lock screens of the paired phones follow. The relay and Apple learn how far a
//! conversation is, never what it says: its line is sealed with a key only the phone and this
//! computer have.
use super::{Failure, Reply, Shared, invalid, phones, unavailable};
use aws_lc_rs::aead::{AES_256_GCM, Aad, RandomizedNonceKey};
use axum::{Json, body::Body, http::Request};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::Weak,
    time::{Duration, Instant},
};
use tokio::sync::broadcast::error::RecvError;

/// Apple holds back what comes more often.
const EVERY: Duration = Duration::from_secs(30);
/// Said again before the phone calls it old.
const AGAIN: Duration = Duration::from_secs(8 * 60);
/// How long what ended stays there, in seconds.
const STAYS: u64 = 15 * 60;
const LONGEST: usize = 160;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Live {
    pub session: String,
    /// Where Apple updates it. Without one, the phone stopped following.
    #[serde(default)]
    token: String,
    #[serde(default)]
    key: String,
    #[serde(default)]
    sandbox: bool,
}

fn key(text: &str) -> Option<RandomizedNonceKey> {
    let bytes = BASE64.decode(text).ok()?;
    RandomizedNonceKey::new(&AES_256_GCM, &bytes).ok()
}

/// As `AES.GCM.SealedBox(combined:)` reads it.
fn seal(live: &Live, line: &str) -> Option<String> {
    let mut bytes = line.as_bytes().to_vec();
    let nonce = key(&live.key)?.seal_in_place_append_tag(Aad::empty(), &mut bytes);
    let whole = [nonce.ok()?.as_ref().as_slice(), &bytes].concat();
    Some(BASE64.encode(whole))
}

pub async fn follow(host: &Shared, id: &str, req: Request<Body>) -> Reply {
    let body = axum::body::to_bytes(req.into_body(), 4096).await;
    let live = body.ok().and_then(|own| serde_json::from_slice(&own).ok());
    let live: Live = live.ok_or_else(invalid)?;
    let good = live.session.starts_with("ses_") && live.session.len() < 100;
    let known = (32..=512).contains(&live.token.len())
        && live.token.bytes().all(|own| own.is_ascii_hexdigit())
        && key(&live.key).is_some();
    if !good || !live.token.is_empty() && !known {
        return Err(invalid());
    }
    let session = live.session.clone();
    phones::relive(host, id, &session, known.then_some(live))?;
    host.phones.followed.notify_one();
    Ok(Json(json!({})))
}

/// How far a conversation is, and the line that says it.
fn state(own: &Value) -> (&'static str, String) {
    let asked = &own["waiting"][0];
    let phase = match asked["kind"].as_str() {
        Some("permission") => "approval",
        Some(_) => "question",
        None if own["running"] == true => "working",
        None => "done",
    };
    let line = match asked["text"].as_str() {
        Some(text) => text,
        None => own["preview"]["text"].as_str().unwrap_or_default(),
    };
    (phase, line.chars().take(LONGEST).collect())
}

struct Shown {
    token: String,
    phase: &'static str,
    line: String,
    at: Instant,
}

/// Tells one what changed, and gives how it is shown now.
async fn tell(
    host: &Shared,
    http: &reqwest::Client,
    (phone, live): &(String, Live),
    session: Option<&Value>,
    before: Option<&Shown>,
) -> Result<Option<Shown>, Failure> {
    let (phase, line) = session.map_or(("done", String::new()), state);
    let before = before.filter(|own| own.token == live.token);
    let due = before.is_none_or(|own| {
        let rest = own.at.elapsed();
        own.phase != phase || own.line != line && rest >= EVERY || rest >= AGAIN
    });
    if !due {
        return Ok(None);
    }
    let sealed = seal(live, &line).ok_or_else(unavailable)?;
    let ends = phase == "done";
    let urgent = before.is_none_or(|own| own.phase != phase);
    let mut asked = json!({"live":if ends {"end"} else {"update"},"token":live.token,
        "sandbox":live.sandbox,"urgent":urgent,"state":{"phase":phase,"line":sealed}});
    if ends {
        // One that is gone leaves at once.
        asked["stays"] = json!(if session.is_some() { STAYS } else { 0 });
    }
    let told = phones::show_live(host, http, &asked).await;
    if told == phones::Told::No {
        return Ok(None);
    }
    if ends && told == phones::Told::Yes || told == phones::Told::Gone {
        phones::relive(host, phone, &live.session, None)?;
    }
    Ok(Some(Shown {
        token: live.token.clone(),
        phase,
        line,
        at: Instant::now(),
    }))
}

pub async fn show(host: Weak<super::Host>, mut events: phones::Events) {
    let http = reqwest::Client::builder()
        .user_agent(concat!("arccode/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(20))
        .build();
    let Ok(http) = http else { return };
    let mut shown = HashMap::<(String, String), Shown>::new();
    let mut retries = HashMap::<(String, String), Instant>::new();
    loop {
        let Some(own) = host.upgrade() else { return };
        let lives = phones::lives(&own);
        retries.retain(|(phone, session), at| {
            at.elapsed() < EVERY
                && lives
                    .iter()
                    .any(|(id, live)| id == phone && live.session == *session)
        });
        shown.retain(|(phone, session), _| {
            let mut lives = lives.iter();
            lives.any(|(id, live)| id == phone && live.session == *session)
        });
        if !lives.is_empty()
            && let Ok(said) = phones::overview(&own, phones::PREVIEWS, None).await
        {
            for one in &lives {
                let key = (one.0.clone(), one.1.session.clone());
                if retries.contains_key(&key) {
                    continue;
                }
                let sessions = said["sessions"].as_array();
                let session = sessions
                    .into_iter()
                    .flatten()
                    .find(|own| own["id"] == *key.1);
                let previous = shown.get(&key);
                let phase = session.map_or("done", |own| state(own).0);
                match tell(&own, &http, one, session, previous).await {
                    Ok(Some(now)) => {
                        shown.insert(key, now);
                    }
                    Ok(None)
                        if previous
                            .is_none_or(|old| old.phase != phase || old.token != one.1.token) =>
                    {
                        retries.insert(key, Instant::now());
                    }
                    Ok(None) => {}
                    Err(Failure(_, why)) => eprintln!("ArcCode cannot tell a phone: {why}"),
                }
            }
        }
        let phones = own.phones.clone();
        drop(own);
        let changed = async {
            loop {
                match events.recv().await {
                    Ok((kind, _)) if !super::notices::matters(kind) => {}
                    Err(RecvError::Closed) => return false,
                    _ => return true,
                }
            }
        };
        // Nothing is read while nobody follows.
        let rest = async {
            match lives.is_empty() {
                true => std::future::pending().await,
                false => tokio::time::sleep(EVERY).await,
            }
        };
        let more = tokio::select! {
            more = changed => more,
            () = phones.followed.notified() => true,
            () = rest => true,
        };
        if !more {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_lock_screen_says_is_sealed() {
        let live = Live {
            session: "ses_a".into(),
            token: String::new(),
            key: BASE64.encode([7; 32]),
            sandbox: false,
        };
        let sealed = BASE64
            .decode(seal(&live, "Runs the tests").unwrap())
            .unwrap();
        assert_eq!(sealed.len(), 12 + 14 + 16);
        let (nonce, rest) = sealed.split_at(12);
        let nonce = aws_lc_rs::aead::Nonce::try_assume_unique_for_key(nonce).unwrap();
        let mut rest = rest.to_vec();
        let open = key(&live.key).unwrap();
        let open = open.open_in_place(nonce, Aad::empty(), &mut rest).unwrap();
        assert_eq!(open, b"Runs the tests");
        assert!(
            seal(
                &Live {
                    key: "short".into(),
                    ..live
                },
                "x"
            )
            .is_none()
        );
    }

    #[test]
    fn what_waits_comes_before_what_is_done() {
        let own = json!({"waiting":[{"kind":"permission","text":"npm test"}],"running":true});
        assert_eq!(state(&own), ("approval", "npm test".into()));
        let own = json!({"waiting":[],"running":true,"preview":{"text":"é".repeat(300)}});
        assert_eq!(state(&own), ("working", "é".repeat(160)));
        let own = json!({"waiting":[],"running":false,"preview":null});
        assert_eq!(state(&own), ("done", String::new()));
    }
}
