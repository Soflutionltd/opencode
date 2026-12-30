//! The message the user may want to send next, offered in the composer when they asked for it.
use super::{Reply, Shared, agents::Agent, interactive, titles, unavailable};
use axum::{
    Json,
    extract::{Path, State},
};
use serde_json::json;
use std::time::Duration;

/// What each part of the conversation can take of the question. A long answer says at its start
/// what it is about, and at its end what it waits for.
const ASKED: usize = 2_000;
const ANSWER: usize = 8_000;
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

/// A text without its middle when it is longer than `most`.
fn shortened(text: &str, most: usize) -> String {
    let count = text.chars().count();
    if count <= most {
        return text.to_owned();
    }
    let start = text.chars().take(most / 2).collect::<String>();
    let end = text.chars().skip(count - most / 2).collect::<String>();
    format!("{start}\n[…]\n{end}")
}

/// Only the final answer can invite a reply. Earlier progress and pending decisions are unrelated.
fn recent(first: &str, later: &[(&str, String)]) -> String {
    let asked = later
        .iter()
        .rfind(|(who, _)| *who == "User")
        .map_or(first, |(_, text)| text.as_str());
    let answer = later.last().map_or("", |(_, text)| text.trim());
    format!(
        "User: {}\n\nAssistant: {}",
        shortened(asked.trim(), ASKED),
        shortened(answer, ANSWER)
    )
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
    let subject = host.read(move |db| db.exchange(&owner).map_err(|_| unavailable()));
    let Some(subject) = subject.await? else {
        return nothing();
    };
    if subject
        .later
        .last()
        .is_none_or(|(who, text)| *who != "Assistant" || text.trim().is_empty())
    {
        return nothing();
    }
    let recent = recent(&subject.first, &subject.later);
    let question = format!(
        "<conversation>\n{recent}\n</conversation>\n\nReply only to a direct question or concrete proposal awaiting approval in the final assistant message. Otherwise reply NONE."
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
    use super::{ANSWER, ASKED, offered, recent};

    #[test]
    fn a_long_answer_keeps_what_was_asked_its_start_and_its_end() {
        let answer = format!(
            "Here is my plan. {} Nothing is changed yet.",
            "x ".repeat(9_000)
        );
        let later = [
            ("Assistant", "Released.".to_owned()),
            ("User", "Can we sell with it?".to_owned()),
            ("Assistant", answer),
        ];
        let shown = recent("Release it", &later);
        assert!(!shown.contains("Release it") && !shown.contains("Released."));
        assert!(shown.contains("User: Can we sell with it?\n\nAssistant: Here is my plan."));
        assert!(shown.ends_with("Nothing is changed yet."));
        assert!(shown.chars().count() < ASKED + ANSWER);
        let short = recent("Hello", &[("Assistant", "Hi".to_owned())]);
        assert_eq!(short, "User: Hello\n\nAssistant: Hi");
    }

    #[test]
    fn only_a_short_message_is_offered() {
        assert_eq!(offered("\n \"Run the tests\"\nmore"), Some("Run the tests"));
        assert_eq!(offered("none."), None);
        assert_eq!(offered("  \n"), None);
        assert_eq!(offered(&"long ".repeat(60)), None);
    }
}
