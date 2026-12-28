//! What is looked at, without a model, before the prompt of an automation is sent.
use super::{Caller, Owner, Stop, bounded, change, fire, now, owner, wrong};
use crate::{Shared, builtin, shell, vcs};
use arccode_server::{
    automations::{Action, Automation, Condition, Happening, Note, Run},
    schedule,
};
use serde_json::{Value, json};
use std::path::PathBuf;

/// How long a command may take to tell whether there is something to do.
const PATIENCE: u64 = 120_000;
/// How much of the name of a check is told: the authors of pull requests choose it.
const NAME: usize = 100;
const IDLE: &str = "Nothing to do";
const UNREAD: &str =
    "The pull requests cannot be read: this needs a GitHub project and the gh command, signed in";

/// What there is to do, and what to remember once it was told.
pub struct Found {
    text: String,
    pub state: Option<Value>,
}

impl Found {
    pub fn told(&self, prompt: &str) -> String {
        let text = self.text.trim();
        if text.is_empty() {
            return prompt.to_owned();
        }
        format!("{prompt}\n\nWhat the check found:\n\n{text}")
    }
}

enum Seen {
    Work(Found),
    Nothing,
    Failed(String),
}

/// What it remembers at first: only what happens from now on counts.
pub fn start(action: &Action, at: i64) -> Value {
    match action.condition() {
        Some(Condition::Pulls { .. }) => json!({"since":at,"told":[]}),
        _ => Value::Null,
    }
}

pub fn shown(when: &Condition) -> String {
    match when {
        Condition::Command { command } => format!("if {}", json!(command)),
        Condition::Pulls { pulls } => {
            let pulls = pulls.iter().map(|own| match own {
                Happening::Opened => "opened",
                Happening::Failed => "failed",
            });
            let pulls = pulls.collect::<Vec<_>>();
            format!("if a pull request {}", pulls.join(" or "))
        }
    }
}

/// Has a command approved, and makes sure that what it needs is there.
pub async fn check(
    host: &Shared,
    owner: Option<&Owner>,
    when: &Condition,
    caller: Caller<'_>,
    mut about: Value,
) -> Result<(), Stop> {
    match when {
        Condition::Command { command } => {
            let owner = owner.ok_or_else(|| wrong("A command to check needs a session"))?;
            about["command"] = json!(command);
            builtin::unattended(&owner.host, &owner.sid, caller, command, Some(&about)).await?;
        }
        Condition::Pulls { pulls } if pulls.is_empty() => {
            return Err(wrong("pullRequest needs \"opened\", \"failed\" or both"));
        }
        Condition::Pulls { .. } => {
            vcs::pull::open(host).await.ok_or_else(|| wrong(UNREAD))?;
        }
    }
    Ok(())
}

/// What happened since `since` that was not told yet.
fn news(pulls: &[Happening], open: &[Value], state: &Value, since: i64) -> Option<Found> {
    let told = state["told"].as_array().cloned().unwrap_or_default();
    let zone = jiff::tz::TimeZone::UTC;
    let after = |at: &Value| {
        let at = at.as_str().and_then(|at| schedule::time(at, &zone, since));
        at.is_some_and(|at| at >= since)
    };
    let mut lines = vec![];
    // Only what is still open is remembered.
    let mut kept = vec![];
    for pull in open {
        let (number, url) = (&pull["number"], pull["url"].as_str().unwrap_or_default());
        let mut tell = |key: String, new: bool, line: String| {
            let key = json!(key);
            let known = told.contains(&key);
            if known || new {
                kept.push(key);
            }
            if new && !known {
                lines.push(line);
            }
        };
        if pulls.contains(&Happening::Opened) {
            let line = format!("- Pull request #{number} was opened: {url}");
            tell(format!("{number}"), after(&pull["createdAt"]), line);
        }
        if pulls.contains(&Happening::Failed) {
            let all = pull["checks"].as_array().into_iter().flatten();
            let failed = all.filter(|own| own["state"] == "failed");
            let fresh = failed.clone().any(|own| after(&own["ended"]));
            let names = failed.map(|own| {
                let name = own["name"].as_str().unwrap_or_default();
                let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
                name.chars().take(NAME).collect::<String>()
            });
            let names = names.collect::<Vec<_>>().join(", ");
            let commit = pull["headRefOid"].as_str().unwrap_or_default();
            let line = format!("- Checks failed on pull request #{number} ({names}): {url}");
            tell(format!("{number}:{commit}"), fresh, line);
        }
    }
    (!lines.is_empty()).then(|| Found {
        text: lines.join("\n"),
        state: Some(json!({"since":since,"told":kept})),
    })
}

async fn look(main: &Shared, own: &Automation, when: &Condition) -> Result<Seen, Stop> {
    let directory = PathBuf::from(&own.directory);
    if !directory.is_dir() {
        let text = format!("Directory no longer exists: {}", own.directory);
        return Err(wrong(text));
    }
    let host = main.at(Some(&directory)).await?;
    let command = match when {
        Condition::Command { command } => command,
        Condition::Pulls { pulls } => {
            let Some(open) = vcs::pull::open(&host).await else {
                return Ok(Seen::Failed(UNREAD.into()));
            };
            let since = own.state["since"].as_i64().unwrap_or(own.created);
            let found = news(pulls, &open, &own.state, since);
            return Ok(found.map_or(Seen::Nothing, Seen::Work));
        }
    };
    let place = owner(main, own.session.as_deref()).await?;
    let place =
        place.ok_or_else(|| wrong("The session that authorized this command no longer exists"))?;
    let request = builtin::unattended(&host, &place.sid, None, command, None).await?;
    let ended = match shell::launch(&host, &place.sid, &request) {
        Ok(run) => shell::end(&run, Some(PATIENCE)).await,
        Err(reason) => return Ok(Seen::Failed(reason)),
    };
    Ok(match ended {
        Some((0, text)) => Seen::Work(Found {
            text: bounded(text),
            state: None,
        }),
        Some((1, _)) => Seen::Nothing,
        Some((code, text)) => Seen::Failed(format!("The check failed. Exit code: {code}\n{text}")),
        None => Seen::Failed("The check took longer than 2 minutes".into()),
    })
}

/// Sends the prompt when there is something to do.
pub async fn follow(main: &Shared, own: &Automation, run: Run, started: i64) -> Result<(), Stop> {
    let when = own.action.condition();
    let when = when.ok_or_else(|| wrong("Nothing to look at"))?;
    let seen = {
        let _place = main.timers.places.acquire().await;
        look(main, own, when).await?
    };
    let note = match seen {
        Seen::Work(found) => return fire(main, own, run, started, Some(found)).await,
        Seen::Nothing => Note::new("skipped", IDLE),
        Seen::Failed(reason) => Note::new("failed", bounded(reason)),
    };
    let settle = move |own: Automation| own.settle(&run, now(), None, note);
    change(main, &own.id, settle).await.map(|_| ())
}
