//! The message the user may want to send next, offered in the composer when they asked for it.
use super::{Reply, Shared, agents::Agent, interactive, titles, unavailable};
use arccode_server::points::Point;
use axum::{
    Json,
    extract::{Path, State},
};
use serde_json::json;
use std::time::Duration;

/// What each part of the conversation can take of the question. A long answer says at its start
/// what it is about, and at its end what it waits for.
const BEFORE: usize = 1_500;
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

/// The last message of the user, what the agent answered, and a little of what came before.
fn recent(first: &str, later: &[(&str, String)]) -> String {
    let said = |own: &[(&str, String)]| {
        let own = own
            .iter()
            .map(|(who, text)| format!("{who}: {}", text.trim()));
        own.collect::<Vec<_>>().join("\n\n")
    };
    let last = later.iter().rposition(|(who, _)| *who == "User");
    let Some((at, (_, asked))) = last.and_then(|at| later.get(at).map(|own| (at, own))) else {
        let answer = shortened(&said(later), ANSWER);
        return format!("User: {}\n\n{answer}", shortened(first.trim(), ASKED));
    };
    let before = format!("User: {}\n\n{}", first.trim(), said(&later[..at]));
    let skipped = before.chars().count().saturating_sub(BEFORE);
    let before = before.chars().skip(skipped).collect::<String>();
    let answer = shortened(&said(&later[at + 1..]), ANSWER);
    format!(
        "{}\n\nUser: {}\n\n{answer}",
        before.trim(),
        shortened(asked.trim(), ASKED)
    )
}

/// The newest decision left to the user: the last answer may be about something else. Older ones
/// would be offered as often as this one.
fn undecided(points: &[Point]) -> String {
    let open = points.iter().filter(|own| !own.later);
    let Some(own) = open.max_by_key(|own| own.created) else {
        return String::new();
    };
    // The first answer is the recommended one.
    let answer = own.options.first().map_or("yes", String::as_str);
    let (question, context) = (&own.question, &own.context);
    format!(
        "\n\nStill waiting for the user:\n\n<waiting>\n{question} {context} Answer: {answer}\n</waiting>"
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
    let subject = host.read(move |db| db.naming(&owner).map_err(|_| unavailable()));
    let Some(subject) = subject.await? else {
        return nothing();
    };
    if subject.later.last().is_none_or(|(who, _)| *who == "User") {
        return nothing();
    }
    let recent = recent(&subject.first, &subject.later);
    let owner = sid.clone();
    let points = host.read(move |db| db.points(&owner).map_err(|_| unavailable()));
    let waiting = undecided(&points.await?);
    let question = format!(
        "The end of the conversation:\n\n<conversation>\n{recent}\n</conversation>{waiting}\n\nReply with only the next message of the user, or NONE."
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
    use super::{ANSWER, ASKED, BEFORE, offered, recent};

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
        assert!(shown.starts_with("User: Release it\n\nAssistant: Released."));
        assert!(shown.contains("User: Can we sell with it?\n\nAssistant: Here is my plan."));
        assert!(shown.ends_with("Nothing is changed yet."));
        assert!(shown.chars().count() < BEFORE + ASKED + ANSWER);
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
