//! A review of the uncommitted changes by a session of its own, which only reads and leaves remarks
//! on lines. The user has one fixed or dismisses it.
use super::{
    Failure, Reply, Shared, agents,
    builtin::Halt,
    failure,
    interactive::{self, Call, skipped},
    read::require_session,
    unavailable, vcs,
};
use arccode_server::{
    conversation::id,
    remarks::{Remark, Review},
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fmt::Write};

pub const AGENT: &str = "arccode-review";
pub const NAME: &str = "remark";
/// How the sessions that review are named. They report to nobody.
pub const CHILD: &str = "ses_rev_";
pub const PROMPT: &str = include_str!("../../texts/prompts/reviewer.txt");
const KINDS: [&str; 3] = ["bug", "risk", "suggestion"];
/// The changes given at once. The reviewer reads the rest itself.
const SHOWN: usize = 200_000;
const MOST: usize = 60;
const LONGEST: usize = 4_000;

pub fn definition() -> Value {
    json!({"type":"function","function":{"name":NAME,
        "description":"Leaves a remark for the user on one line of the reviewed changes.",
        "parameters":{"type":"object","required":["file","line","kind","text"],"additionalProperties":false,"properties":{
            "file":{"type":"string","description":"The path of a changed file, as the first message gives it"},
            "line":{"type":"integer","minimum":1,"description":"The line in the file as it is now. For a removed line, the line that follows it"},
            "kind":{"type":"string","enum":KINDS},
            "text":{"type":"string","description":"What goes wrong, when, and what to do about it"}}}}})
}

fn conflict(text: &str) -> Failure {
    failure(StatusCode::CONFLICT, "ConflictError", text)
}

fn told(host: &Shared, sid: &str) {
    host.feed.send("review.changed", &json!({"sessionID":sid}));
}

async fn review(host: &Shared, sid: &str) -> Result<Option<Review>, Failure> {
    let owner = sid.to_owned();
    host.read(move |db| {
        require_session(db, &owner)?;
        db.review(&owner).map_err(|_| unavailable())
    })
    .await
}

/// The review with its remarks where their lines are now.
async fn followed(host: &Shared, sid: &str) -> Result<Option<Review>, Failure> {
    let Some(mut review) = review(host, sid).await? else {
        return Ok(None);
    };
    let folder = host.feed.directory.clone();
    let moved = tokio::task::spawn_blocking(move || {
        let mut files = BTreeMap::new();
        for own in &mut review.remarks {
            let text = files.entry(own.file.clone());
            let text = text.or_insert_with(|| lines(&folder.join(&own.file)));
            own.line = nearest(text, own.line, &own.code);
        }
        review
    });
    moved.await.map(Some).map_err(|_| unavailable())
}

fn lines(file: &std::path::Path) -> Vec<String> {
    let text = std::fs::read(file).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    text.lines().map(str::to_owned).collect()
}

/// The closest line that holds `code`, or the one it was on.
fn nearest(lines: &[String], line: u32, code: &str) -> u32 {
    if code.trim().is_empty() {
        return line;
    }
    let same = (1_u32..).zip(lines).filter(|(_, own)| *own == code);
    let same = same.map(|(at, _)| at).min_by_key(|at| at.abs_diff(line));
    same.unwrap_or(line)
}

async fn change(
    host: &Shared,
    sid: &str,
    change: impl FnOnce(&mut Review) + Send + 'static,
) -> Result<(), Failure> {
    let owner = sid.to_owned();
    let kept = host.persist(move |db| db.change_review(&owner, change).map_err(|_| unavailable()));
    if kept.await? {
        told(host, sid);
    }
    Ok(())
}

pub async fn state(State(host): State<Shared>, Path(sid): Path<String>) -> Reply {
    let host = host.owner(&sid).await?;
    let Some(review) = followed(&host, &sid).await? else {
        return Ok(Json(json!({"data":null})));
    };
    let running = host.live()?.lock().await.runs(&review.session);
    let child = review.session.clone();
    let row = host.read(move |db| db.session(&child).map_err(|_| unavailable()));
    let outcome = row.await?.map(|row| row["idle_outcome"].clone());
    let mut shown = json!(review);
    shown["running"] = json!(running);
    if !running {
        shown["outcome"] = outcome.unwrap_or_default();
    }
    Ok(Json(json!({"data":shown})))
}

/// The changes with the number of each line, and the files they are in.
fn numbered(rows: &[Value]) -> (String, Vec<String>) {
    let (mut text, mut files, mut left) = (String::new(), vec![], vec![]);
    for row in rows {
        let field = |name: &str| row[name].as_str().unwrap_or_default();
        let (file, patch) = (field("file"), field("patch"));
        files.push(file.to_owned());
        if text.len() + patch.len() > SHOWN {
            left.push(file);
            continue;
        }
        let _ = writeln!(text, "\n## {file} ({})", field("status"));
        let (mut line, mut inside) = (0, false);
        for own in patch.lines() {
            if let Some(range) = own.strip_prefix("@@ ") {
                let start = range.split_once('+').map(|(_, new)| new);
                let digits = start.and_then(|new| new.split([',', ' ']).next());
                line = digits.and_then(|own| own.parse().ok()).unwrap_or(1);
                inside = true;
                text += "...\n";
            } else if let (true, Some(removed)) = (inside, own.strip_prefix('-')) {
                let _ = writeln!(text, "      - {removed}");
            } else if inside && !own.starts_with('\\') {
                let (mark, code) = match own.strip_prefix('+') {
                    Some(added) => ('+', added),
                    None => (' ', own.get(1..).unwrap_or_default()),
                };
                let _ = writeln!(text, "{line:>5} {mark} {code}");
                line += 1;
            }
        }
    }
    if !left.is_empty() {
        let _ = write!(text, "\nToo long to show, read them: {}\n", left.join(", "));
    }
    (text, files)
}

/// Starts a review, in place of the one before.
pub async fn start(State(host): State<Shared>, Path(sid): Path<String>) -> Reply {
    host.live()?;
    let host = host.owner(&sid).await?;
    if let Some(known) = review(&host, &sid).await?
        && host.live()?.lock().await.runs(&known.session)
    {
        return Err(conflict("A review of these changes is already under way."));
    }
    let rows = vcs::working(&host, 3).await?;
    let (text, files) = numbered(&rows);
    if files.is_empty() {
        return Err(conflict(
            "There is nothing to review: no change is uncommitted.",
        ));
    }
    let owner = sid.clone();
    let parent = host.read(move |db| {
        let (row, said) = (db.session(&owner), db.last_words(&owner));
        Ok((
            row.map_err(|_| unavailable())?,
            said.map_err(|_| unavailable())?,
        ))
    });
    let (Some(parent), said) = parent.await? else {
        return Err(unavailable());
    };
    let agent = host.setup.agents.find(AGENT);
    let agent = agent.ok_or_else(|| conflict("The reviewer agent is disabled."))?;
    let model = agents::choose(&host, None, agent.model.as_ref()).await;
    let model = model.map_err(|halt| conflict(&halt.reason()))?;
    let key = id("ses").map_err(|_| unavailable())?;
    let child = key.replacen("ses_", CHILD, 1);
    let started = Review {
        session: child.clone(),
        files,
        remarks: vec![],
    };
    let owner = sid.clone();
    let kept = host.persist(move |db| {
        let kept = db.set_review(&owner, Some(&started));
        kept.map_err(|_| unavailable())
    });
    kept.await?;
    let title = "Code review".to_owned();
    let child = agents::spawn(&host, child, &parent, &agent, title, model).await?;
    // The words of the user tell their language and what the changes are for.
    let asked = said.map_or_else(String::new, |said| {
        let said = said.chars().take(2_000).collect::<String>();
        format!("The last thing the user asked for, for context only:\n<request>\n{said}\n</request>\n\n")
    });
    let prompt = format!("{asked}Review these changes.\n<changes>{text}</changes>");
    agents::begin(&host, child, json!({"text":prompt})).await?;
    told(&host, &sid);
    state(State(host), Path(sid)).await
}

/// Stops the review and forgets what it found.
pub async fn clear(
    State(host): State<Shared>,
    Path(sid): Path<String>,
) -> Result<StatusCode, Failure> {
    let host = host.owner(&sid).await?;
    if let Some(known) = review(&host, &sid).await? {
        let _ = interactive::interrupt(State(host.clone()), Path(known.session)).await?;
        let owner = sid.clone();
        let gone = host.persist(move |db| db.set_review(&owner, None).map_err(|_| unavailable()));
        gone.await?;
        told(&host, &sid);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn dismiss(
    State(host): State<Shared>,
    Path((sid, remark)): Path<(String, String)>,
) -> Result<StatusCode, Failure> {
    let host = host.owner(&sid).await?;
    require(&host, &sid).await?;
    change(&host, &sid, move |own| {
        own.remarks.retain(|own| own.id != remark)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn require(host: &Shared, sid: &str) -> Result<Review, Failure> {
    let found = followed(host, sid).await?;
    found.ok_or_else(|| conflict("This conversation has no review."))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wish {
    /// One remark. All of them without it.
    id: Option<String>,
}

/// Asks the conversation to fix what the review found.
pub async fn fix(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Wish>,
) -> Reply {
    host.live()?;
    let host = host.owner(&sid).await?;
    let mut chosen = require(&host, &sid).await?.remarks;
    if let Some(id) = &input.id {
        chosen.retain(|own| own.id == *id);
    }
    if chosen.is_empty() {
        return Err(conflict("This remark is no longer there."));
    }
    let said = match chosen.len() {
        1 => "Fix the problem the code review found.",
        _ => "Fix the problems the code review found.",
    };
    let mut text = format!("{said} Check each one first: tell me when one is not a problem.\n");
    for own in &chosen {
        let _ = write!(
            text,
            "\n- `{}`, line {} ({}): {}",
            own.file, own.line, own.kind, own.text
        );
    }
    let shown = chosen.iter().map(|own| {
        json!({"path":own.file,"comment":own.text,"origin":"review",
            "selection":{"startLine":own.line,"endLine":own.line,"startChar":0,"endChar":0,"side":"additions"}})
    });
    let metadata = json!({"displayText":said,"comments":shown.collect::<Vec<_>>()});
    let payload = json!({"text":text,"metadata":metadata});
    let ids = chosen.into_iter().map(|own| own.id).collect::<Vec<_>>();
    // Once an admission starts, losing the HTTP client must not lose the wake.
    let work = tokio::spawn(async move {
        let mid = id("msg").map_err(|_| unavailable())?;
        let item = {
            let mut state = host.live()?.lock().await;
            interactive::admit(&mut state, &host, sid.clone(), mid, payload, "steer".into()).await?
        };
        change(&host, &sid, move |own| {
            own.remarks.retain(|own| !ids.contains(&own.id))
        })
        .await?;
        Ok(Json(json!({"data":item})))
    });
    work.await.map_err(|_| unavailable())?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    file: String,
    line: u32,
    kind: String,
    text: String,
}

/// The recorded state of a call. An error ends the execution.
pub async fn execute(host: &Shared, sid: &str, call: &Call) -> Result<Value, Failure> {
    match leave(host, sid, call).await {
        Ok(text) => Ok(
            json!({"status":"completed","input":call.input,"content":[{"type":"text","text":text}]}),
        ),
        Err(Halt::Refused(reason)) => Ok(skipped(&call.input, &reason)),
        Err(Halt::Ended(failure)) => Err(failure),
    }
}

async fn leave(host: &Shared, sid: &str, call: &Call) -> Result<&'static str, Halt> {
    let refused = |reason: String| Err(Halt::Refused(reason));
    let input = match Input::deserialize(&call.input) {
        Ok(input) => input,
        Err(error) => return refused(format!("Invalid tool input: {error}")),
    };
    let owner = sid.to_owned();
    let parent = host.read(move |db| {
        let child = db.session(&owner).map_err(|_| unavailable())?;
        Ok(child.and_then(|own| own["parent_id"].as_str().map(str::to_owned)))
    });
    let known = match parent.await? {
        Some(parent) => review(host, &parent).await?.map(|own| (parent, own)),
        None => None,
    };
    let Some((parent, known)) = known.filter(|(_, own)| own.session == sid) else {
        return refused("This review was cleared. Stop here.".into());
    };
    if !known.files.contains(&input.file) {
        let files = known.files.join(", ");
        return refused(format!(
            "{} is not a changed file. They are: {files}",
            input.file
        ));
    }
    if !KINDS.contains(&input.kind.as_str()) || input.line == 0 || input.text.trim().is_empty() {
        return refused(format!(
            "Give a line, a text and a kind among {}.",
            KINDS.join(", ")
        ));
    }
    if known.remarks.len() >= MOST {
        return refused("There are enough remarks. Finish the review.".into());
    }
    let file = host.feed.directory.join(&input.file);
    let read = tokio::task::spawn_blocking(move || lines(&file));
    let read = read.await.map_err(|_| unavailable())?;
    let at = usize::try_from(input.line - 1).unwrap_or(usize::MAX);
    let remark = Remark {
        code: read.get(at).cloned().unwrap_or_default(),
        id: id("rem").map_err(|_| unavailable())?,
        file: input.file,
        line: input.line,
        kind: input.kind,
        text: input.text.trim().chars().take(LONGEST).collect(),
    };
    change(host, &parent, move |own| own.remarks.push(remark)).await?;
    Ok("Noted.")
}

/// Tells clients that a review ended.
pub async fn ended(host: &Shared, sid: &str) -> Result<(), Failure> {
    let owner = sid.to_owned();
    let row = host.persist(move |db| db.session(&owner).map_err(|_| unavailable()));
    if let Some(parent) = row
        .await?
        .and_then(|own| own["parent_id"].as_str().map(str::to_owned))
    {
        told(host, &parent);
    }
    Ok(())
}
