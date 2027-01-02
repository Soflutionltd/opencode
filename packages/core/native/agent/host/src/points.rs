//! What the agents leave the user to decide. It waits on a page of its own, outlives the reply that
//! asked it, and its answer goes back to the conversation as a message of the user.
use super::{
    Failure, Reply, Shared,
    builtin::Halt,
    failure,
    interactive::{self, Call, skipped},
    invalid, unavailable,
};
use arccode_server::{
    conversation::{id, now},
    points::{Placed, Point},
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use jiff::{Timestamp, tz::TimeZone};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;

pub const NAME: &str = "to_decide";
/// More than this in one conversation would hide what matters.
const MOST: usize = 20;
const QUESTION: usize = 240;
const CONTEXT: usize = 600;
const OPTION: usize = 60;
const ANSWER: usize = 8_000;
const MORNING: i8 = 8;
const ABOUT: &str = r#"Keeps what the user has to decide on their "To do" page, across every conversation, until they answer. A question left at the end of a long reply gets lost; one kept here does not.

Use it every time your reply leaves a real decision open: a proposal that waits for their go-ahead, a choice between solutions, something only they can do. A waiting message may start the next work before they can answer, so a question that is only in the reply is likely to be missed. Also use it when they ask you to put something in their to-do. Add each point in the same turn as the reply that raises it, one entry per decision. Do not add plain suggestions, offers of further help, or what you can decide yourself. When you cannot go on without the answer, use the question tool instead.

The answer comes later, as a message that quotes the question. Check that the situation is still the same before you act on it. When the user settles a point in the conversation, or it no longer matters, remove it with `done`.

Each call returns the points of this conversation that still wait, with their ids. Call it without arguments to only read them."#;

pub fn definition() -> Value {
    let text = |about: &str| json!({"type":"string","description":about});
    let point = json!({"type":"object","required":["question","context"],"additionalProperties":false,"properties":{
        "question":text("The decision as one short question, in the language of the user, understandable alone"),
        "context":text("One or two plain sentences: why it matters and what you recommend"),
        "options":{"type":"array","maxItems":4,"items":{"type":"string"},
            "description":"Short answers the user can give with one click, the recommended one first. The user can always write their own"}}});
    json!({"type":"function","function":{"name":NAME,"description":ABOUT,"parameters":{
        "type":"object","additionalProperties":false,"properties":{
            "add":{"type":"array","items":point,"description":"New decisions to keep"},
            "done":{"type":"array","items":{"type":"string"},"description":"Ids of the points to remove"}}}}})
}

fn told(host: &Shared, sid: &str) {
    let body = json!({"sessionID":sid});
    host.feed.send("points.changed", &body);
}

fn cut(text: &str, most: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= most {
        return text.to_owned();
    }
    text.chars().take(most - 1).chain(['…']).collect()
}

fn plain(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>();
    words.join(" ").to_lowercase()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct New {
    question: String,
    #[serde(default)]
    context: String,
    #[serde(default)]
    options: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(default)]
    add: Vec<New>,
    #[serde(default)]
    done: Vec<String>,
}

/// The recorded state of a call. An error ends the execution.
pub async fn execute(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Value, Failure> {
    match keep(host, sid, mid, call).await {
        Ok(text) => Ok(
            json!({"status":"completed","input":call.input,"content":[{"type":"text","text":text}]}),
        ),
        Err(Halt::Refused(reason)) => Ok(skipped(&call.input, &reason)),
        Err(Halt::Ended(failure)) => Err(failure),
    }
}

async fn keep(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<String, Halt> {
    let refused = |reason: String| Err(Halt::Refused(reason));
    let input = match Input::deserialize(&call.input) {
        Ok(input) => input,
        Err(error) => return refused(format!("Invalid tool input: {error}")),
    };
    if input.add.iter().any(|own| own.question.trim().is_empty()) {
        return refused("Every point needs a question.".into());
    }
    let owner = sid.to_owned();
    let parent = host.read(move |db| db.origin(&owner).map_err(|_| unavailable()));
    if parent.await?.0.is_some() {
        return refused("You work for another conversation: tell it what is to be decided.".into());
    }
    let changes = !input.add.is_empty() || !input.done.is_empty();
    let mut added = Vec::with_capacity(input.add.len());
    for own in input.add {
        let options = own.options.iter().map(|text| cut(text, OPTION));
        added.push(Point {
            id: id("pnt").map_err(|_| unavailable())?,
            question: cut(&own.question, QUESTION),
            context: cut(&own.context, CONTEXT),
            options: options.filter(|text| !text.is_empty()).take(4).collect(),
            created: now(),
            message: Some(mid.to_owned()),
            later: false,
            until: None,
        });
    }
    let owner = sid.to_owned();
    let done = input.done;
    let kept = host.persist(move |db| {
        let kept = db.change_points(&owner, |points| {
            points.retain(|own| !done.contains(&own.id));
            for mut new in added {
                // Raised again, it is the same point as it stands now: an answer being prepared
                // for it still finds it.
                let same = |own: &Point| plain(&own.question) == plain(&new.question);
                if let Some(at) = points.iter().position(same) {
                    new.id = points.remove(at).id;
                }
                points.push(new);
            }
            let fits = points.len() <= MOST;
            points.truncate(MOST);
            (points.clone(), fits)
        });
        kept.map_err(|_| unavailable())
    });
    let (points, fits) = kept.await?;
    if changes {
        told(host, sid);
    }
    let listed = points
        .iter()
        .map(|own| json!({"id":own.id,"question":own.question}));
    let listed = json!(listed.collect::<Vec<_>>());
    Ok(match fits {
        true => format!("Waiting for the user: {listed}"),
        false => format!(
            "Only {MOST} points fit for one conversation, so the last ones were left out. Remove those that no longer matter. Waiting for the user: {listed}"
        ),
    })
}

/// A selection of pending decisions. The tool can still list all of them.
pub fn reminder(points: &[Point]) -> Option<String> {
    let waiting = points
        .iter()
        .map(|own| json!({"id":own.id,"question":own.question}));
    let waiting = waiting.collect::<Vec<_>>();
    (!waiting.is_empty()).then(|| {
        format!(
            "Points this conversation left the user to decide (reference only, possibly partial). If their message settles one, remove it with {NAME}.\n{}",
            json!(waiting)
        )
    })
}

pub async fn list(State(host): State<Shared>) -> Reply {
    Ok(Json(json!({"data":all(&host).await?})))
}

async fn all(host: &Shared) -> Result<Vec<Placed>, Failure> {
    host.read(|db| db.all_points().map_err(|_| unavailable()))
        .await
}

fn gone() -> Failure {
    let text = "This point is no longer waiting.";
    failure(StatusCode::NOT_FOUND, "PointNotFoundError", text)
}

async fn find(host: &Shared, key: &str) -> Result<Placed, Failure> {
    let found = all(host).await?.into_iter().find(|own| own.point.id == key);
    found.ok_or_else(gone)
}

/// Takes them away, all or none. Whether they were all still there.
async fn take(host: &Shared, session: &str, points: &[Point]) -> Result<bool, Failure> {
    let sid = session.to_owned();
    let keys = points.iter().map(|own| own.id.clone()).collect::<Vec<_>>();
    let taken = host.persist(move |db| {
        let taken = db.change_points(&sid, |points| {
            let there = keys
                .iter()
                .all(|key| points.iter().any(|own| own.id == *key));
            if there {
                points.retain(|own| !keys.contains(&own.id));
            }
            there
        });
        taken.map_err(|_| unavailable())
    });
    taken.await
}

pub async fn dismiss(State(host): State<Shared>, Path(key): Path<String>) -> Reply {
    let placed = find(&host, &key).await?;
    take(&host, &placed.session, std::slice::from_ref(&placed.point)).await?;
    told(&host, &placed.session);
    Ok(Json(json!({})))
}

/// The next morning, where this computer is.
fn tomorrow() -> Result<i64, jiff::Error> {
    let here = TimeZone::system();
    let day = Timestamp::now()
        .to_zoned_datetime(here.clone())
        .date()
        .tomorrow()?;
    // The hour of the clock, also on the day it changes.
    Ok(day
        .at(MORNING, 0, 0, 0)
        .to_zoned_datetime(here)?
        .timestamp()
        .as_millisecond())
}

/// What is put aside comes back the next morning.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Aside {
    later: bool,
}

pub async fn put_aside(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Json(input): Json<Aside>,
) -> Reply {
    let placed = find(&host, &key).await?;
    let sid = placed.session.clone();
    let until = match input.later {
        true => Some(tomorrow().map_err(|_| unavailable())?),
        false => None,
    };
    let changed = host.persist(move |db| {
        let changed = db.change_points(&sid, |points| {
            for own in points.iter_mut().filter(|own| own.id == key) {
                (own.later, own.until) = (input.later, until);
            }
        });
        changed.map_err(|_| unavailable())
    });
    changed.await?;
    told(&host, &placed.session);
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    text: String,
}

pub async fn answer(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Json(input): Json<Answer>,
) -> Reply {
    say(host, vec![(key, input.text)]).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct One {
    id: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answers {
    answers: Vec<One>,
}

/// Answers several points of one conversation with a single message.
pub async fn answers(State(host): State<Shared>, Json(input): Json<Answers>) -> Reply {
    let answers = input.answers.into_iter().map(|own| (own.id, own.text));
    say(host, answers.collect()).await
}

/// Sends the answers to the conversation that asked, which goes on with them.
async fn say(host: Shared, answers: Vec<(String, String)>) -> Reply {
    let keys = answers.iter().map(|(key, _)| key).collect::<HashSet<_>>();
    let fits = |text: &str| !text.trim().is_empty() && text.trim().chars().count() <= ANSWER;
    if answers.is_empty()
        || answers.len() > MOST
        || keys.len() != answers.len()
        || !answers.iter().all(|(_, text)| fits(text))
    {
        return Err(invalid());
    }
    host.live()?;
    let mut waiting = all(&host).await?;
    let (mut points, mut said, mut session) = (vec![], vec![], None);
    for (key, text) in &answers {
        let at = waiting.iter().position(|own| own.point.id == *key);
        let Placed {
            session: sid,
            point,
            ..
        } = waiting.swap_remove(at.ok_or_else(gone)?);
        if session.get_or_insert_with(|| sid.clone()) != &sid {
            return Err(invalid());
        }
        said.push(format!("> {}\n\n{}", point.question, text.trim()));
        points.push(point);
    }
    let sid = session.ok_or_else(invalid)?;
    let host = host.owner(&sid).await?;
    // A phone that loses its network here must not take the points away without their answers.
    let sent = tokio::spawn(deliver(host, sid, points, said.join("\n\n")));
    sent.await.map_err(|_| unavailable())?
}

async fn deliver(host: Shared, sid: String, points: Vec<Point>, text: String) -> Reply {
    // Taken first: two clients that answer at once must not both be heard.
    if !take(&host, &sid, &points).await? {
        let text = "This point was already answered.";
        return Err(failure(StatusCode::CONFLICT, "ConflictError", text));
    }
    let payload = json!({"text":text});
    let sent = interactive::say(host.clone(), sid.clone(), payload).await;
    if sent.is_err() {
        let owner = sid.clone();
        let back = host.persist(move |db| {
            db.change_points(&owner, |kept| kept.extend(points))
                .map_err(|_| unavailable())
        });
        back.await?;
    }
    told(&host, &sid);
    Ok(Json(json!({"data":sent?})))
}
