//! The message the user may want to send next, offered in the composer when they asked for it.
use super::{Reply, Shared, agents::Agent, interactive, titles, unavailable};
use axum::{
    Json,
    extract::{Path, State},
};
use serde_json::json;
use std::time::Duration;

/// What the end of the conversation can take of the question.
const RECENT: usize = 8_000;
const LONGEST: usize = 160;
/// The event that ends a reply comes a little before its run is over.
const ENDING: Duration = Duration::from_secs(2);

/// The words to offer, if the reply holds any.
fn offered(reply: &str) -> Option<&str> {
    let line = reply.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = line.trim_matches(['"', '`', '“', '”']).trim();
    let useful = !line.is_empty()
        && !line.trim_end_matches('.').eq_ignore_ascii_case("none")
        && line.chars().count() <= LONGEST;
    useful.then_some(line)
}

/// Asks a small model of the provider of the conversation. Nothing is kept.
pub async fn next(State(host): State<Shared>, Path(sid): Path<String>) -> Reply {
    let nothing = || Ok(Json(json!({"data":null})));
    let host = host.owner(&sid).await?;
    let ending = host.live()?.lock().await.ending(&sid);
    if let Some(mut run) = ending {
        let over = async { while run.changed().await.is_ok() {} };
        if tokio::time::timeout(ENDING, over).await.is_err() {
            return nothing();
        }
    }
    let owner = sid.clone();
    let subject = host.read(move |db| db.naming(&owner).map_err(|_| unavailable()));
    let Some(subject) = subject.await? else {
        return nothing();
    };
    if subject.later.last().is_none_or(|(who, _)| *who == "User") {
        return nothing();
    }
    let later = subject.later.iter();
    let later = later.map(|(who, text)| format!("{who}: {}", text.trim()));
    let later = format!(
        "User: {}\n\n{}",
        subject.first.trim(),
        later.collect::<Vec<_>>().join("\n\n")
    );
    let skipped = later.chars().count().saturating_sub(RECENT);
    let recent = later.chars().skip(skipped).collect::<String>();
    let question = format!(
        "The end of the conversation:\n\n<conversation>\n{recent}\n</conversation>\n\nReply with only the next message of the user, or NONE."
    );
    let agent = Agent::beside(
        "suggestion",
        include_str!("../../texts/prompts/suggestion.txt"),
    );
    for (endpoint, variant) in titles::models(&host, &subject).await? {
        let model = (&*endpoint, variant.as_deref());
        // The next model may do better.
        let Ok((text, usage)) = interactive::ask(&host, &sid, model, &agent, &question).await
        else {
            continue;
        };
        interactive::spend(&host, &sid, "suggestion", usage).await?;
        return Ok(Json(json!({"data":offered(&text)})));
    }
    nothing()
}

#[cfg(test)]
mod tests {
    use super::offered;

    #[test]
    fn only_a_short_message_is_offered() {
        assert_eq!(offered("\n \"Run the tests\"\nmore"), Some("Run the tests"));
        assert_eq!(offered("none."), None);
        assert_eq!(offered("  \n"), None);
        assert_eq!(offered(&"long ".repeat(60)), None);
    }
}
