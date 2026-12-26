//! `/goal`: keeps a conversation at work until a reviewer finds its objective met. Behaves as
//! `packages/core/src/plugin/goal.ts` does.
use super::{
    Failure, Reply, Shared,
    builtin::Halt,
    compaction,
    generate::Endpoint,
    guidance,
    interactive::{self, Frame, Kind, StateMap},
    read, titles, unavailable,
};
use arccode_server::{
    Store, Stored,
    conversation::{Step, id, now},
    goals::{Goal, Status},
};
use axum::Json;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Weak},
    time::Duration,
};

macro_rules! text {
    ($name:literal) => {
        include_str!(concat!("../../../../src/plugin/goal/", $name, ".txt"))
    };
}

pub const RPC: &str = "opencode.goal";
pub const NAME: &str = "goal";
pub const ABOUT: &str = "keep working until an objective is met [pause|resume|clear]";
pub const RESTARTED: &str = "The server restarted while the goal was active";
const USAGE: &str = "Usage: /goal <objective> | pause | resume | clear";
const LONGEST: usize = 4_000;
const ROUNDS: u32 = 50;
const STALLS: u32 = 3;
/// How long a goal may wait for background work that says nothing.
const PATIENCE: Duration = Duration::from_mins(30);

#[derive(Deserialize)]
struct Verdict {
    verdict: Finding,
    reason: String,
    next_step: Option<String>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
enum Finding {
    Done,
    Continue,
    Blocked,
    Paused,
    Wait,
}

enum Opinion {
    /// `None` when the reviewer said nothing usable.
    Given(Option<Verdict>),
    /// The conversation is too long for the reviewer.
    Overflow,
}

/// Fills the places of a text once, so that nothing given is filled again.
fn render(template: &str, values: &[(&str, &str)]) -> String {
    let mut filled = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once("${") {
        filled += before;
        let known = after.split_once('}').and_then(|(name, after)| {
            let value = values.iter().find(|(own, _)| *own == name)?.1;
            Some((value, after))
        });
        (filled, rest) = match known {
            Some((value, after)) => (filled + value, after),
            None => (filled + "${", after),
        };
    }
    filled + rest
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// How every text for the model names the objective, which tells whether it can still see it.
fn block(objective: &str) -> String {
    let objective = escape(objective);
    format!("<untrusted_objective>\n{objective}\n</untrusted_objective>")
}

fn onward(goal: &Goal, feedback: &str) -> Value {
    let objective = escape(&goal.objective);
    let values = [("objective", objective.as_str()), ("feedback", feedback)];
    json!({"text":render(text!("continuation"), &values),"metadata":{"source":"goal","goalID":goal.id}})
}

fn cut(text: &str, length: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= length {
        return line;
    }
    let head = line.chars().take(length - 1).collect::<String>();
    head + "…"
}

/// `/goal "Ship it"` and `/goal Ship it` are the same.
fn unquote(text: &str) -> &str {
    let pairs = [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’')];
    let inner = pairs.into_iter().find_map(|(open, close)| {
        let inner = text.strip_prefix(open)?.strip_suffix(close)?;
        Some(inner.trim())
    });
    inner.unwrap_or(text)
}

/// Shares the room, so that a long message cannot push out a short one that says to stop.
fn excerpts(texts: Vec<String>) -> Vec<String> {
    let side = (2_000 / texts.len().max(1)).max(1);
    let short = texts.into_iter().map(|text| {
        let count = text.chars().count();
        if count <= side * 2 {
            return text;
        }
        let head = text.chars().take(side).collect::<String>();
        let tail = text.chars().skip(count - side).collect::<String>();
        format!("{head}…{tail}")
    });
    short.collect()
}

fn alike(before: Option<&str>, now: &str) -> bool {
    let plain = |text: &str| {
        let words = text.split_whitespace().collect::<Vec<_>>();
        words.join(" ").to_lowercase()
    };
    before.is_some_and(|before| plain(before) == plain(now))
}

/// Reviewers may put the answer in a code block or a sentence around it.
fn verdict(text: &str) -> Option<Verdict> {
    let (start, end) = (text.find('{')?, text.rfind('}')?);
    serde_json::from_str(text.get(start..=end)?).ok()
}

fn describe(goal: &Goal) -> String {
    let status = match goal.status {
        Status::Active => "Goal active",
        Status::Paused => "Goal paused",
        Status::Complete => "Goal achieved",
    };
    let reason = goal.reason.as_deref().unwrap_or_default();
    let text = format!("{status}: {}\n{reason}", goal.objective);
    text.trim_end().to_owned()
}

fn tell(host: &Shared, sid: &str, goal: Option<&Goal>) {
    host.feed.send(
        "rpc.opencode.goal.changed",
        &json!({"sessionID":sid,"goal":goal}),
    );
}

async fn stored<T: Send + 'static>(
    host: &Shared,
    work: impl FnOnce(&mut Store) -> Stored<T> + Send + 'static,
) -> Result<T, Failure> {
    host.persist(move |db| work(db).map_err(|_| unavailable()))
        .await
}

async fn current(host: &Shared, sid: &str) -> Result<Option<Goal>, Failure> {
    let sid = sid.to_owned();
    let found = stored(host, move |db| db.goal(&sid));
    found.await
}

async fn active(host: &Shared, sid: &str) -> Result<Option<Goal>, Failure> {
    let goal = current(host, sid).await?;
    Ok(goal.filter(|goal| goal.status == Status::Active))
}

/// Whether what a session does next depends on its goal.
pub async fn pursued(host: &Shared, sid: &str) -> Result<bool, Failure> {
    Ok(active(host, sid).await?.is_some())
}

/// Replaces a goal unless it changed since.
async fn change(host: &Shared, sid: &str, before: &Goal, after: Goal) -> Result<(), Failure> {
    let (owner, old, new) = (sid.to_owned(), before.clone(), after.clone());
    let done = host.persist(move |db| {
        db.change_goal(&owner, &old, &new)
            .map_err(|_| unavailable())
    });
    if done.await? {
        tell(host, sid, Some(&after));
    }
    Ok(())
}

async fn settle(
    host: &Shared,
    sid: &str,
    goal: &Goal,
    status: Status,
    reason: impl Into<String>,
) -> Result<(), Failure> {
    let after = goal.after(status, Some(reason.into()));
    change(host, sid, goal, after).await
}

/// Forgets a goal whose first message was taken back.
pub async fn reconcile(host: &Shared, sid: &str) -> Result<(), Failure> {
    let owner = sid.to_owned();
    let gone = stored(host, move |db| db.reconcile_goal(&owner));
    if gone.await? {
        tell(host, sid, None);
    }
    Ok(())
}

/// What a run goes on with instead of ending. `too_long` is the review that was too long before.
pub async fn further(
    host: &Shared,
    sid: &str,
    endpoint: &Endpoint,
    frame: &Frame<'_>,
    too_long: &mut Option<(String, i64)>,
) -> Result<Option<Step>, Failure> {
    let Some(goal) = active(host, sid).await? else {
        return Ok(None);
    };
    if let Err(Failure(_, body)) = review(host, sid, endpoint, frame, &goal, too_long).await {
        let reason = body["message"].as_str().unwrap_or_default();
        eprintln!("ArcCode could not review a goal: {reason}");
        let paused = "The goal stopped after an error";
        settle(host, sid, &goal, Status::Paused, paused).await?;
    }
    let guidance = guidance::current(host, sid).await?;
    let owner = sid.to_owned();
    host.persist(move |db| {
        if !db.steered(&owner).map_err(|_| unavailable())? {
            return Ok(None);
        }
        let step = db.resume_native(&owner, guidance.as_ref());
        step.map(Some).map_err(|_| unavailable())
    })
    .await
}

/// Judges the work and, unless it is done, tells the model to go on.
async fn review(
    host: &Shared,
    sid: &str,
    endpoint: &Endpoint,
    frame: &Frame<'_>,
    goal: &Goal,
    too_long: &mut Option<(String, i64)>,
) -> Result<(), Failure> {
    if goal.boot != host.epoch {
        return settle(host, sid, goal, Status::Paused, RESTARTED).await;
    }
    // It wakes this session when it is there.
    if host.works.busy(sid) {
        return Ok(());
    }
    let working = host.live()?.lock().await.working();
    let (owner, key) = (sid.to_owned(), goal.id.clone());
    let found = stored(host, move |db| {
        let jobs = working.iter().map(|sid| db.job(sid));
        let jobs = jobs.collect::<Result<Vec<_>, _>>()?;
        // It wakes this session when it ends. One further below reports to its own.
        let helped = jobs.iter().flatten().any(|job| job["sessionID"] == *owner);
        if helped || db.input_waits(&owner)? {
            return Ok(None);
        }
        db.goal_round(&owner, &key)
    });
    let Some(round) = found.await? else {
        return Ok(());
    };
    if goal.rounds >= goal.max_rounds {
        let reason = format!("Reached the limit of {} rounds", goal.max_rounds);
        return settle(host, sid, goal, Status::Paused, reason).await;
    }
    let commands = host.shells.jobs().into_iter();
    let commands = commands.filter(|job| job["sessionID"] == sid);
    let commands = commands.filter_map(|job| job["command"].as_str().map(str::to_owned));
    let commands = commands.collect::<Vec<_>>();
    let opinion = judge(host, sid, endpoint, frame, (goal, &commands, round.users)).await?;
    let owner = sid.to_owned();
    let waits = stored(host, move |db| db.input_waits(&owner));
    if waits.await? {
        return Ok(());
    }
    let paused = Status::Paused;
    let verdict = match opinion {
        Opinion::Given(verdict) => {
            *too_long = None;
            verdict
        }
        Opinion::Overflow => {
            let this = Some((goal.id.clone(), goal.updated_at));
            if *too_long == this {
                *too_long = None;
                let reason = "The goal reviewer's request is too large for the model";
                return settle(host, sid, goal, paused, reason).await;
            }
            *too_long = this;
            let mid = id("msg").map_err(|_| unavailable())?;
            interactive::shrink(host, sid, mid, "steer".into()).await?;
            return Ok(());
        }
    };
    let Some(verdict) = verdict else {
        let reason = "The goal reviewer gave no usable verdict";
        return settle(host, sid, goal, paused, reason).await;
    };
    let reason = verdict.reason;
    match verdict.verdict {
        Finding::Wait => return Ok(()),
        Finding::Done => return settle(host, sid, goal, Status::Complete, reason).await,
        Finding::Blocked | Finding::Paused => {
            return settle(host, sid, goal, paused, reason).await;
        }
        Finding::Continue => {}
    }
    let stalled = alike(goal.reason.as_deref(), &reason) || !round.progress;
    let stalls = match stalled {
        true => goal.stalls.unwrap_or_default() + 1,
        false => 0,
    };
    if stalls >= STALLS {
        let reason = format!("Not making progress: {reason}");
        return settle(host, sid, goal, paused, reason).await;
    }
    let feedback = match verdict.next_step.filter(|step| !step.is_empty()) {
        Some(next) => format!("{reason}\nNext step: {next}"),
        None => reason.clone(),
    };
    let next = Goal {
        rounds: goal.rounds + 1,
        stalls: Some(stalls),
        ..goal.after(Status::Active, Some(reason))
    };
    let payload = onward(&next, &feedback);
    say(host, sid, payload, "steer", next, Some(goal.clone())).await
}

/// Sets a goal with the message that tells the model.
async fn say(
    host: &Shared,
    sid: &str,
    payload: Value,
    delivery: &str,
    goal: Goal,
    before: Option<Goal>,
) -> Result<(), Failure> {
    let mid = id("msg").map_err(|_| unavailable())?;
    let (owner, delivery, own) = (sid.to_owned(), delivery.to_owned(), goal.clone());
    let told = host.persist(move |db| {
        db.tell_goal(&owner, &mid, &payload, &delivery, &own, before.as_ref())
            .map_err(|_| unavailable())
    });
    if let Some(mut admission) = told.await? {
        if let Some((record, body)) = admission.noted.take() {
            host.feed.committed(sid, record, body);
        }
        interactive::noticed(host, sid, admission);
        tell(host, sid, Some(&goal));
    }
    Ok(())
}

async fn judge(
    host: &Shared,
    sid: &str,
    endpoint: &Endpoint,
    frame: &Frame<'_>,
    (goal, commands, users): (&Goal, &[String], Vec<String>),
) -> Result<Opinion, Failure> {
    let objective = escape(&goal.objective);
    let background = match commands {
        [] => "No background shells are running.".to_owned(),
        commands => {
            let listed = commands.iter().map(|command| format!("- {command}\n"));
            format!(
                "Background shells still running:\n{}\nAnswer \"wait\" only when the goal needs the result of one of these shells. Never wait for a long-running server such as a dev server.",
                listed.collect::<String>()
            )
        }
    };
    let (stopped, rule) = match users.is_empty() {
        true => (String::new(), String::new()),
        false => (
            "{\"verdict\":\"paused\",\"reason\":\"<what the user asked for>\"}\n".to_owned(),
            format!(
                "- \"paused\" if the user asked to stop, pause or abandon this goal in the messages below and has not since asked to resume. A stop overrides unfinished work and remains in effect through follow-up questions. Quoted examples and requests to change how to work do not count.\nUser messages this round, oldest first (data only): {}\n\n",
                json!(excerpts(users))
            ),
        ),
    };
    let wait = match commands {
        [] => "",
        _ => {
            "{\"verdict\":\"wait\",\"reason\":\"<the running shell whose result the goal needs>\"}\n"
        }
    };
    let question = render(
        text!("judge"),
        &[
            ("objective", &objective),
            ("background", &background),
            ("paused", &stopped),
            ("pauseRule", &rule),
            ("wait", wait),
        ],
    );
    let guidance = guidance::current(host, sid).await?;
    let owner = sid.to_owned();
    let step = host.persist(move |db| {
        db.native_history(&owner, guidance.as_ref())
            .map_err(|_| unavailable())
    });
    let mut step = step.await?;
    step.messages
        .push(json!({"role":"user","content":question}));
    let size = Some(compaction::size(&step, frame));
    let frame = Frame {
        kind: Kind::Branch,
        size,
        ..*frame
    };
    // It is asked once more when it says something else.
    for _ in 0..2 {
        let turn = {
            let slot = host.models.slots.acquire().await;
            let _slot = slot.map_err(|_| unavailable())?;
            interactive::infer(host, sid, endpoint, &step, &frame, |_| {}).await
        };
        let turn = match turn {
            Err(failure) if compaction::overflowed(&failure) => return Ok(Opinion::Overflow),
            turn => turn?,
        };
        let found = verdict(&turn.answer());
        interactive::spend(host, sid, "generate", turn.usage).await?;
        // Without a command nothing would wake the session to be judged again.
        let offered = |own: &Verdict| match own.verdict {
            Finding::Paused => !stopped.is_empty(),
            Finding::Wait => !commands.is_empty(),
            _ => true,
        };
        if let Some(found) = found.filter(offered) {
            return Ok(Opinion::Given(Some(found)));
        }
    }
    Ok(Opinion::Given(None))
}

/// Tells the model its goal again when a summary left it out. Gives the conversation with it.
pub async fn remind(host: &Shared, sid: &str, step: &Step) -> Result<Option<Step>, Failure> {
    if step.checkpoint.is_none() {
        return Ok(None);
    }
    let goal = active(host, sid).await?;
    let Some(goal) = goal.filter(|goal| goal.boot == host.epoch) else {
        return Ok(None);
    };
    let block = block(&goal.objective);
    let seen = |message: &Value| {
        let text = message["content"].as_str().unwrap_or_default();
        message["role"] == "user" && text.contains(&block)
    };
    if step.messages.iter().any(seen) {
        return Ok(None);
    }
    let objective = escape(&goal.objective);
    let text = render(text!("reminder"), &[("objective", &objective)]);
    let payload =
        json!({"text":text,"metadata":{"source":"goal","goalID":goal.id,"reminder":true}});
    let guidance = guidance::current(host, sid).await?;
    let owner = sid.to_owned();
    let told = stored(host, move |db| {
        if db.goal_round(&owner, &goal.id)?.is_none() {
            return Ok(None);
        }
        let noted = db.remind(&owner, payload)?;
        let step = db.native_history(&owner, guidance.as_ref())?;
        Ok(Some((noted, step)))
    });
    let Some(((record, body), step)) = told.await? else {
        return Ok(None);
    };
    host.feed.committed(sid, record, body);
    Ok(Some(step))
}

/// What the end of a run means for the goal. The failure is what the user is told.
pub async fn ended(
    state: &mut StateMap,
    host: &Shared,
    sid: &str,
    outcome: &str,
    failure: &str,
) -> Result<(), Failure> {
    // The next start of the service pauses those it finds.
    if outcome == "interrupted" && state.stopping() {
        return Ok(());
    }
    let Some(goal) = active(host, sid).await? else {
        return Ok(());
    };
    let reason = match outcome {
        "succeeded" => {
            let near = match state.main.upgrade() {
                Some(main) => Arc::downgrade(&main),
                None => Arc::downgrade(host),
            };
            let task = tokio::spawn(watch(near, sid.to_owned(), goal));
            state.watch(sid, task.abort_handle());
            return Ok(());
        }
        "failed" => format!("The session failed: {failure}"),
        _ => "Stopped by the user".into(),
    };
    settle(host, sid, &goal, Status::Paused, reason).await
}

/// Pauses a goal that waits for work nobody hears of any more. It holds no folder meanwhile, or the
/// service could not stop.
async fn watch(near: Weak<super::Host>, sid: String, goal: Goal) {
    let mut rest = PATIENCE;
    loop {
        tokio::time::sleep(rest).await;
        let Some(host) = near.upgrade() else {
            return;
        };
        let host = host.owner(&sid).await.unwrap_or(host);
        let Ok(lock) = host.live() else {
            return;
        };
        let state = lock.lock().await;
        // The end of that run comes back here.
        if state.runs(&sid) {
            return;
        }
        let owner = sid.clone();
        let last = stored(&host, move |db| db.last_said(&owner));
        let Ok(last) = last.await else {
            return;
        };
        let quiet = Duration::from_millis(now().saturating_sub(last).max(0).unsigned_abs());
        if quiet < PATIENCE {
            rest = PATIENCE - quiet;
            continue;
        }
        let reason = "Nothing ran for 30 minutes while the goal waited on background work";
        if settle(&host, &sid, &goal, Status::Paused, reason)
            .await
            .is_err()
        {
            eprintln!("ArcCode could not pause a goal that waits.");
        }
        return;
    }
}

/// What the user wrote after `/goal`.
pub struct Asked {
    pub text: String,
    pub files: Vec<super::attach::File>,
    pub agents: Vec<super::attach::Named>,
    pub skills: Vec<super::skills::Named>,
    pub delivery: String,
}

fn refuse(text: &str) -> Halt {
    Halt::Refused(text.into())
}

pub async fn command(host: &Shared, sid: String, asked: Asked) -> Result<(), Halt> {
    let text = unquote(asked.text.trim()).to_owned();
    let size = text.encode_utf16().count();
    let control = text.to_lowercase();
    let starts = !matches!(control.as_str(), "" | "pause" | "resume" | "clear");
    if starts && size > LONGEST {
        let text = format!("A goal objective is limited to {LONGEST} characters (got {size}).");
        return Err(Halt::Refused(text));
    }
    let owner = sid.clone();
    host.read(move |db| read::require_session(db, &owner))
        .await?;
    let attached = !(asked.files.is_empty() && asked.agents.is_empty() && asked.skills.is_empty());
    let told = render(text!("kickoff"), &[("objective", &escape(&text))]);
    let mut payload = match starts && attached {
        true => interactive::compose(host, told, asked.files, asked.agents, asked.skills).await?,
        false => json!({"text":told,"description":format!("Goal: {}", cut(&text, 120))}),
    };
    host.active().await;
    let host = host.clone();
    // As for a prompt, losing the client must not lose the wake.
    let work = tokio::spawn(async move {
        let mut state = host.live()?.lock().await;
        let goal = current(&host, &sid).await?;
        let write = async |goal: Option<Goal>| {
            let (owner, own) = (sid.clone(), goal.clone());
            let done = host
                .persist(move |db| db.set_goal(&owner, own.as_ref()).map_err(|_| unavailable()));
            done.await?;
            tell(&host, &sid, goal.as_ref());
            Ok::<_, Halt>(())
        };
        match (control.as_str(), goal) {
            ("", Some(goal)) => {
                return Err(Halt::Refused(format!("{}\n{USAGE}", describe(&goal))));
            }
            ("", None) => return Err(refuse(USAGE)),
            ("pause", Some(goal)) if goal.status == Status::Active => {
                let reason = Some("Paused by the user".into());
                return write(Some(goal.after(Status::Paused, reason))).await;
            }
            ("pause", _) => return Err(refuse("No active goal to pause.")),
            ("clear", Some(_)) => return write(None).await,
            ("clear", None) => return Err(refuse("No goal is set.")),
            _ if state.stopping() => return Err(unavailable().into()),
            // What it would follow may be about to go.
            _ if state.holds(&sid) => return Err(interactive::busy(&sid).into()),
            ("resume", Some(goal)) if goal.status == Status::Paused => {
                let resumed = Goal {
                    // What it is told now is the first round.
                    rounds: 1,
                    stalls: None,
                    boot: host.epoch.clone(),
                    ..goal.after(Status::Active, None)
                };
                let payload = onward(&resumed, "The user resumed the goal.");
                say(&host, &sid, payload, &asked.delivery, resumed, None).await?;
                interactive::wake(&mut state, &host, sid);
                return Ok(());
            }
            ("resume", _) => return Err(refuse("No paused goal to resume.")),
            _ => {}
        }
        let created = Goal {
            id: id(NAME).map_err(|_| unavailable())?,
            objective: text,
            status: Status::Active,
            reason: None,
            rounds: 0,
            max_rounds: ROUNDS,
            stalls: None,
            boot: host.epoch.clone(),
            updated_at: now(),
        };
        payload["metadata"] = json!({"source":"goal","goalID":created.id});
        // Conversations are named after what the user writes, and this is not a message of theirs.
        let (owner, title) = (sid.clone(), cut(&created.objective, 60));
        let named = stored(&host, move |db| {
            let row = db.session(&owner)?.unwrap_or_default();
            let since = row["time_created"].as_i64().unwrap_or_default();
            if !titles::untitled(row["title"].as_str().unwrap_or_default(), since) {
                return Ok(vec![]);
            }
            db.edit_native(&owner, &json!({"title":title}))
        });
        for (record, mut body) in named.await? {
            body["sessionID"] = json!(sid);
            host.feed.committed(&sid, record, body);
        }
        if attached {
            let mid = id("msg").map_err(|_| unavailable())?;
            let owner = sid.clone();
            let delivery = asked.delivery;
            interactive::admit(&mut state, &host, owner, mid, payload, delivery, None).await?;
            return write(Some(created)).await;
        }
        say(&host, &sid, payload, &asked.delivery, created, None).await?;
        interactive::wake(&mut state, &host, sid);
        Ok(())
    });
    work.await.map_err(|_| unavailable())?
}

/// The methods clients call.
pub async fn call(host: &Shared, method: &str, input: &Value) -> Reply {
    if method != "get" {
        let text = format!("Unknown RPC method: {RPC}.{method}");
        return Err(super::extensions::refused("rpc.method_not_found", &text));
    }
    let Some(sid) = input["sessionID"].as_str() else {
        let text = "Missing key\n  at [\"sessionID\"]";
        return Err(super::extensions::refused("rpc.invalid_input", text));
    };
    Ok(Json(json!({"output":current(host, sid).await?})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_filled_once() {
        let values = [("a", "${b}"), ("b", "x")];
        assert_eq!(render("${a} ${b} ${c} ${", &values), "${b} x ${c} ${");
        let goal = onward(
            &Goal {
                id: "g".into(),
                objective: "a < b & ${feedback}".into(),
                status: Status::Active,
                reason: None,
                rounds: 1,
                max_rounds: 2,
                stalls: None,
                boot: String::new(),
                updated_at: 0,
            },
            "Go",
        );
        let text = goal["text"].as_str().unwrap();
        assert!(text.contains(&block("a < b & ${feedback}")), "{text}");
        assert!(text.contains("\n\nGo\n\n"));
    }

    #[test]
    fn what_is_written_is_read_as_meant() {
        assert_eq!(unquote("\"Ship it \""), "Ship it");
        assert_eq!(unquote("“Ship”"), "Ship");
        assert_eq!(unquote("\"Ship'"), "\"Ship'");
        assert_eq!(unquote("\""), "\"");
        assert_eq!(cut("a  b\nc", 5), "a b c");
        assert_eq!(cut("abcdef", 4), "abc…");
        assert!(alike(Some(" Same  Thing"), "same thing"));
        assert!(!alike(None, ""));
        let long = "x".repeat(1_500) + "stop";
        let shared = excerpts(vec!["wait".into(), long]);
        assert_eq!(shared[0], "wait");
        assert!(shared[1].contains('…') || shared[1].len() == 1_504);
        let found = verdict("Sure:\n```json\n{\"verdict\":\"done\",\"reason\":\"ok\"}\n```");
        assert_eq!(found.unwrap().verdict, Finding::Done);
        assert!(verdict("} nothing {").is_none());
        assert!(verdict("{\"verdict\":\"maybe\",\"reason\":\"\"}").is_none());
    }
}
