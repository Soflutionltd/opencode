//! Names conversations. Behaves as `packages/core/src/session/title.ts` does.
use super::{Failure, Host, Shared, connect, generate::Endpoint, interactive, unavailable};
use arccode_server::titles::Subject;
use serde_json::Value;
use std::sync::Arc;

pub const AGENT: &str = "title";
pub const PROMPT: &str = include_str!("title.txt");
const LENGTH: usize = 100;
const CONTEXT: usize = 8_000;
const FIRST: usize = 2_000;
/// Fast models that are good enough, in order of preference.
const SMALL: [&str; 4] = [
    "gpt-luna",
    "gemini-flash-lite",
    "gemini-flash",
    "claude-haiku",
];

/// Whether a session still has the name it was created with.
fn untitled(subject: &Subject) -> bool {
    let created = chrono::DateTime::from_timestamp_millis(subject.created);
    subject.title.is_empty()
        || created.is_some_and(|at| {
            subject.title == format!("New session - {}", at.format("%Y-%m-%dT%H:%M:%S%.3fZ"))
        })
}

fn head(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

fn short(title: &str) -> String {
    if title.chars().count() <= LENGTH {
        return title.into();
    }
    format!("{}...", head(title, LENGTH - 3))
}

/// What to name. Framed, so that the model does not answer or carry it out.
fn question(subject: &Subject) -> String {
    let first = &subject.first;
    if untitled(subject) {
        return format!(
            "Here is the first message of the conversation:\n\n<message>\n{first}\n</message>\n\nReply with only the title."
        );
    }
    let current = short(&subject.title);
    let frame = |text: &str| {
        format!(
            "Here is the conversation so far:\n\n<conversation>\n{text}\n</conversation>\n\nCurrent title: {current}\nReply with only a different title."
        )
    };
    let original = format!("Original request:\n{}", head(first, FIRST));
    if subject.later.is_empty() {
        return frame(&original);
    }
    let later = subject.later.iter();
    let later = later.map(|(who, text)| format!("{who}: {}", text.trim()));
    let later = later.collect::<Vec<_>>().join("\n\n");
    let start = format!("{original}\n\nRecent conversation:\n");
    let taken = frame("").chars().count() + start.chars().count();
    let size = later.chars().count();
    let skipped = size.saturating_sub(CONTEXT.saturating_sub(taken));
    let recent = later.chars().skip(skipped).collect::<String>();
    frame(&format!("{start}{recent}"))
}

/// The models to ask, in order: a small one of the same provider, then the one of the session.
async fn models(host: &Host, subject: &Subject) -> Result<Vec<Arc<Endpoint>>, Failure> {
    let ready = connect::ready(host).await?;
    let find = |provider: &str, id: &str| {
        let mut same = ready
            .iter()
            .filter(|entry| entry.provider == provider && entry.id == id);
        same.next().cloned()
    };
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let provider = text(&subject.model["providerID"]);
    let primary = find(&provider, &text(&subject.model["id"]));
    let own = host.setup.agents.find(AGENT);
    let own = own.as_ref().and_then(|agent| agent.model.as_ref());
    let chosen = match own {
        Some(own) => find(&own.provider, &own.model),
        None => primary.as_ref().and_then(|_| {
            let family = |family: &&str| {
                let small = |entry: &&Arc<Endpoint>| {
                    let catalog = entry.catalog.as_ref();
                    entry.provider == provider
                        && catalog.is_some_and(|own| own.active() && own.family() == Some(*family))
                };
                ready.iter().find(small).cloned()
            };
            SMALL.iter().find_map(family)
        }),
    };
    let mut asked = Vec::from_iter(chosen);
    if let Some(primary) = primary
        && !asked.iter().any(|entry| Arc::ptr_eq(entry, &primary))
    {
        asked.push(primary);
    }
    Ok(asked)
}

/// Names a session, or finds another name for one that has its own.
pub async fn generate(host: &Shared, sid: &str) -> Result<(), Failure> {
    let Some(agent) = host.setup.agents.find(AGENT) else {
        return Ok(());
    };
    let owner = sid.to_owned();
    let subject = host.persist(move |db| db.naming(&owner).map_err(|_| unavailable()));
    let Some(subject) = subject.await? else {
        return Ok(());
    };
    let question = question(&subject);
    for endpoint in models(host, &subject).await? {
        let asked = interactive::ask(host, sid, &endpoint, &agent, &question).await;
        // The next model may do better. A conversation without a name still works.
        let Ok((text, usage)) = asked else {
            continue;
        };
        let owner = sid.to_owned();
        let totals = host.persist(move |db| {
            db.record_usage(&owner, "title", &usage)
                .map_err(|_| unavailable())
        });
        host.feed.send("session.usage.updated", &totals.await?);
        let mut lines = text.lines().map(str::trim);
        let Some(title) = lines.find(|line| !line.is_empty()).map(short) else {
            continue;
        };
        let owner = sid.to_owned();
        let named =
            host.persist(move |db| db.name(&owner, &subject, &title).map_err(|_| unavailable()));
        if let Some((record, body)) = named.await? {
            host.feed.committed(sid, record, body);
        }
        return Ok(());
    }
    Ok(())
}

/// Names a new conversation beside its first answer.
pub async fn begin(host: &Shared, sid: &str) -> Result<(), Failure> {
    let owner = sid.to_owned();
    let subject = host.persist(move |db| db.naming(&owner).map_err(|_| unavailable()));
    let open = |subject: Subject| subject.parent.is_none() && untitled(&subject);
    if !subject.await?.is_some_and(open) {
        return Ok(());
    }
    generate(host, sid).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subject(title: &str, later: Vec<(&'static str, String)>) -> Subject {
        Subject {
            title: title.into(),
            created: 1_790_035_200_123,
            parent: None,
            model: Value::Null,
            first: "é".repeat(3000),
            later,
            seq: 1,
        }
    }

    #[test]
    fn only_names_nobody_chose_are_replaced_without_asking() {
        assert!(untitled(&subject("", vec![])));
        assert!(untitled(&subject(
            "New session - 2026-09-22T00:00:00.123Z",
            vec![]
        )));
        assert!(!untitled(&subject(
            "New session - 2026-09-22T00:00:00.124Z",
            vec![]
        )));
        assert!(!untitled(&subject("Mine", vec![])));
    }

    #[test]
    fn a_long_conversation_keeps_its_start_and_its_end() {
        let later = vec![("User", "a".repeat(9000)), ("Assistant", "the end".into())];
        let asked = question(&subject("Mine", later));
        assert_eq!(asked.chars().count(), CONTEXT);
        assert!(asked.contains("Assistant: the end\n</conversation>\n\nCurrent title: Mine\n"));
        assert_eq!(short(&"é".repeat(101)).chars().count(), LENGTH);
    }
}
