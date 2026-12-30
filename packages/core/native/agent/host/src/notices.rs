//! Tells the paired phones, by a notification, what waits for the user: an agent that needs an
//! answer, or a reply nobody has read. The relay passes it on to Apple. It learns which phone and
//! which of the fixed sentences, never a title, a command or a reply.
use super::phones;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::Weak,
    time::{Duration, Instant},
};
use tokio::sync::broadcast::error::RecvError;

/// What is answered or read on the computer before this is not told.
const PAUSE: Duration = Duration::from_secs(15);
/// A reply finished longer ago is old news, as after a night with the computer asleep.
const NEWS: u64 = 10 * 60 * 1000;
/// How many at once, when many agents end together.
const ONCE: usize = 5;

struct Notice {
    sentence: &'static str,
    session: String,
    known: Instant,
    told: bool,
}

pub async fn follow(host: Weak<super::Host>, mut events: phones::Events) {
    let http = reqwest::Client::builder()
        .user_agent(concat!("arccode/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(20))
        .build();
    let Ok(http) = http else {
        eprintln!("ArcCode cannot notify phones");
        return;
    };
    let mut known = HashMap::<String, Notice>::new();
    // What waits when the service starts was told by the one before.
    let mut first = true;
    loop {
        let Some(own) = host.upgrade() else { return };
        if let Ok(said) = phones::overview(&own, 0, None).await {
            let now = waiting(&said);
            known.retain(|key, _| now.iter().any(|(own, ..)| own == key));
            for (key, sentence, session) in now {
                known.entry(key).or_insert(Notice {
                    sentence,
                    session,
                    known: Instant::now(),
                    told: first,
                });
            }
            first = false;
            let due = known
                .values_mut()
                .filter(|own| !own.told && own.known.elapsed() >= PAUSE);
            for (at, notice) in due.enumerate() {
                notice.told = true;
                if at < ONCE {
                    phones::notify(&own, &http, notice.sentence, &notice.session).await;
                }
            }
        }
        drop(own);
        let next = known.values().filter(|own| !own.told);
        let next = next.map(|own| own.known + PAUSE).min();
        let changed = async {
            loop {
                match events.recv().await {
                    Ok((kind, _)) if !matters(kind) => {}
                    Err(RecvError::Closed) => return false,
                    _ => return true,
                }
            }
        };
        match next {
            None => {
                if !changed.await {
                    return;
                }
            }
            Some(next) => tokio::select! {
                () = tokio::time::sleep_until(next.into()) => {}
                more = changed => if !more { return },
            },
        }
    }
}

pub fn matters(kind: &str) -> bool {
    kind == "session.status" || kind.starts_with("permission.") || kind.starts_with("form.")
}

/// What waits: its key, the sentence that tells it, and its conversation.
fn waiting(said: &Value) -> Vec<(String, &'static str, String)> {
    let sessions = said["sessions"].as_array().into_iter().flatten();
    let oldest = phones::now().saturating_sub(NEWS);
    sessions
        .flat_map(|own| {
            let sid = own["id"].as_str().unwrap_or_default();
            let asked = own["waiting"].as_array().into_iter().flatten();
            let asked = asked.map(|item| {
                let sentence = match item["kind"].as_str() {
                    Some("permission") => "approval",
                    _ => "question",
                };
                (item["id"].to_string(), sentence, sid.to_owned())
            });
            let idle = own["idle"].as_u64().unwrap_or_default();
            let done = own["unread"] == true && own["passing"] != true && idle > oldest;
            let done = done.then(|| (format!("{sid} {idle}"), "done", sid.to_owned()));
            asked.chain(done).collect::<Vec<_>>()
        })
        .collect()
}

/// What the relay is asked.
pub fn asked(push: &phones::Push, sentence: &str, session: &str) -> Value {
    json!({"token":push.token,"sandbox":push.sandbox,"language":push.language,
        "sentence":sentence,"session":session})
}
