//! Work that starts by itself: what is stored about each automation and how its schedule moves.
//! Follows `packages/core/src/automation/lifecycle.ts` and shares its table.
use super::{
    Store,
    schedule::{self, Cron},
};
use jiff::tz::TimeZone;
use rusqlite::{OptionalExtension, Result, Row, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

const MINUTE: i64 = 60_000;
/// A run this far past its time is late. One this late after the automation expired never happens.
pub const LATE: i64 = MINUTE;

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Trigger {
    At {
        at: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        tz: Option<String>,
    },
    Every {
        every: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        tz: Option<String>,
    },
    Cron {
        cron: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        tz: Option<String>,
    },
    /// Something an MCP server tells. The main server can have stored one.
    Event {
        server: String,
        event: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        args: Option<Value>,
    },
}

impl Trigger {
    pub fn tz(&self) -> Option<&str> {
        match self {
            Self::At { tz, .. } | Self::Every { tz, .. } | Self::Cron { tz, .. } => tz.as_deref(),
            Self::Event { .. } => None,
        }
    }
}

/// Where a prompt goes: a conversation, or a new one with an agent at each run.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
pub enum Target {
    Session {
        session: String,
    },
    Subagent {
        subagent: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Happening {
    Opened,
    Failed,
}

/// What is looked at, without a model, before a prompt is sent.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
pub enum Condition {
    /// Exit code 0 sends it, 1 waits for the next time, anything else is a failure.
    Command { command: String },
    /// What happened to the pull requests of the project since the last time.
    Pulls {
        #[serde(rename = "pullRequest")]
        pulls: Vec<Happening>,
    },
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Action {
    Prompt {
        prompt: String,
        /// Left out by whoever means the conversation that creates the automation.
        #[serde(skip_serializing_if = "Option::is_none")]
        to: Option<Target>,
        #[serde(skip_serializing_if = "Option::is_none")]
        when: Option<Condition>,
    },
    Shell {
        command: String,
    },
    /// A program for Code Mode. The main server can have stored one.
    Code {
        code: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        args: Option<Value>,
    },
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Active,
    Paused,
    Done,
}

#[derive(Clone)]
pub struct Automation {
    pub id: String,
    pub project: String,
    /// The conversation that created it, which may be gone.
    pub session: Option<String>,
    pub directory: String,
    pub name: String,
    pub trigger: Trigger,
    pub tz: String,
    pub action: Action,
    pub status: Status,
    /// Its next time, also while paused.
    pub due: Option<i64>,
    /// Left alone until then.
    pub retry: Option<i64>,
    pub expires: Option<i64>,
    pub timeout: Option<String>,
    pub state: Value,
    pub runs: i64,
    pub ran: Option<i64>,
    /// The last message it sent.
    pub message: Option<String>,
    pub outcome: Option<String>,
    pub output: Option<String>,
    pub created: i64,
    pub updated: i64,
}

/// What a run read when it started. What it writes is checked against the automation as it is then.
#[derive(Clone)]
pub struct Run {
    pub runs: i64,
    pub trigger: Trigger,
    /// The time it answers to. `None` when the user started it.
    pub due: Option<i64>,
    pub state: Value,
}

/// What came of a run.
#[derive(Default, Clone)]
pub struct Note {
    pub outcome: &'static str,
    pub output: Option<String>,
    pub message: Option<String>,
    /// What the program keeps for its next run, unless the user changed it meanwhile.
    pub state: Option<Value>,
    /// Whether the program says there is nothing left to do.
    pub done: bool,
}

impl Note {
    pub fn new(outcome: &'static str, output: impl Into<String>) -> Self {
        Self {
            outcome,
            output: Some(output.into()),
            ..Self::default()
        }
    }
}

impl Action {
    pub fn condition(&self) -> Option<&Condition> {
        match self {
            Self::Prompt { when, .. } => when.as_ref(),
            _ => None,
        }
    }

    /// Whether it takes a while before anything can be sent.
    pub fn slow(&self) -> bool {
        matches!(self, Self::Code { .. }) || self.condition().is_some()
    }
}

impl Automation {
    pub fn zone(&self) -> TimeZone {
        schedule::zone(Some(&self.tz)).map_or(TimeZone::UTC, |(_, zone)| zone)
    }

    /// The first time after `now`. Those that were missed do not run in a burst.
    fn following(&self, now: i64) -> Option<i64> {
        match &self.trigger {
            Trigger::At { .. } | Trigger::Event { .. } => None,
            Trigger::Every { every, .. } => {
                let (every, last) = (schedule::duration(every)?, self.due?);
                Some(last + ((now - last).div_euclid(every) + 1) * every)
            }
            Trigger::Cron { cron, .. } => Cron::parse(cron).ok()?.next(&self.zone(), now),
        }
    }

    fn finished(&self, next: Option<i64>) -> bool {
        next.is_none_or(|next| self.expires.is_some_and(|end| next > end))
    }

    fn end(&mut self) {
        self.status = Status::Done;
        self.due = None;
        self.retry = None;
    }

    fn noted(&mut self, note: Note) {
        self.outcome = Some(note.outcome.into());
        // A run that says nothing clears what the last one said.
        let output = note.output.or(self.output.take());
        self.output = output.filter(|text| !text.is_empty());
        self.message = note.message.or(self.message.take());
    }

    /// The run it starts, unless its time has not come.
    pub fn claim(&self, scheduled: Option<i64>) -> Option<Run> {
        if self.status != Status::Active || matches!(self.trigger, Trigger::Event { .. }) {
            return None;
        }
        let due = match scheduled {
            None => None,
            Some(now) => {
                let due = self.due.filter(|due| *due <= now)?;
                if self.retry.is_some_and(|retry| retry > now) {
                    return None;
                }
                Some(due)
            }
        };
        Some(Run {
            runs: self.runs,
            trigger: self.trigger.clone(),
            due,
            state: self.state.clone(),
        })
    }

    /// Records a run and moves on to the next time. `ran` is when it happened, and nothing when it
    /// was skipped. A trigger that was replaced meanwhile keeps its own schedule.
    pub fn settle(mut self, run: &Run, ended: i64, ran: Option<i64>, note: Note) -> Option<Self> {
        let paused = self.status == Status::Paused;
        if self.runs != run.runs || self.status == Status::Done || paused && ran.is_none() {
            return None;
        }
        if let Some(state) = note.state.clone().filter(|_| self.state == run.state) {
            self.state = state;
        }
        let done = note.done && self.trigger == run.trigger;
        self.noted(note);
        if let Some(ran) = ran {
            self.runs += 1;
            self.ran = Some(ran);
        }
        self.updated = ended;
        self.retry = None;
        if done {
            self.end();
        } else if run.due.is_some() && self.trigger == run.trigger {
            let next = self.following(ended);
            if self.finished(next) {
                self.end();
            } else {
                self.due = next;
            }
        }
        Some(self)
    }

    /// Records what became of a run, unless another one was recorded since.
    pub fn note(mut self, runs: i64, note: Note, now: i64) -> Option<Self> {
        if self.runs != runs {
            return None;
        }
        self.noted(note);
        self.updated = now;
        Some(self)
    }

    /// Stops it until the user resumes it.
    pub fn pause(mut self, now: i64) -> Option<Self> {
        if self.status != Status::Active {
            return None;
        }
        self.status = Status::Paused;
        self.retry = None;
        self.updated = now;
        Some(self)
    }

    /// Stops it because a run cannot go on.
    pub fn fail(mut self, runs: i64, reason: &str, now: i64) -> Option<Self> {
        if self.runs != runs || self.status == Status::Done {
            return None;
        }
        self.noted(Note::new("failed", reason));
        self.status = Status::Paused;
        self.retry = None;
        self.updated = now;
        Some(self)
    }

    /// A time still to come stays. One that passed runs now if it was the only one.
    pub fn resume(mut self, now: i64) -> Option<Self> {
        if self.status != Status::Paused {
            return None;
        }
        self.updated = now;
        if let Some(due) = self.due {
            let next = if due > now {
                due
            } else {
                self.following(now).unwrap_or(due)
            };
            self.due = Some(next);
        }
        self.status = Status::Active;
        let past = self.expires.is_some_and(|end| now > end);
        if past || self.due.is_some() && self.finished(self.due) {
            self.end();
        }
        Some(self)
    }

    /// Ends it when its time comes only long after it expired.
    pub fn expire(mut self, now: i64) -> Option<Self> {
        let past = self.expires.is_some_and(|end| now > end);
        let late = self.due.is_some_and(|due| now - due >= LATE);
        if self.status != Status::Active || !past || !late {
            return None;
        }
        self.outcome = Some("expired".into());
        self.updated = now;
        self.end();
        Some(self)
    }

    /// Leaves its time as it is, to look again later.
    pub fn defer(mut self, runs: i64, until: i64, note: Note, now: i64) -> Option<Self> {
        if self.runs != runs || self.status != Status::Active {
            return None;
        }
        self.noted(note);
        self.retry = Some(until);
        self.updated = now;
        Some(self)
    }

    /// As clients read it.
    pub fn describe(&self, running: bool) -> Value {
        let mut info = json!({"id":self.id,"name":self.name,"projectID":self.project,
            "directory":self.directory,"trigger":self.trigger,"tz":self.tz,"action":self.action,
            "status":self.status,"runCount":self.runs,
            "time":{"created":self.created,"updated":self.updated}});
        for (name, value) in [
            ("sessionID", json!(self.session)),
            ("expires", json!(self.expires)),
            ("nextDueAt", json!(self.due)),
            ("lastRunAt", json!(self.ran)),
            ("lastOutcome", json!(self.outcome)),
            ("lastOutput", json!(self.output)),
            ("timeout", json!(self.timeout)),
            ("state", self.state.clone()),
        ] {
            if !value.is_null() {
                info[name] = value;
            }
        }
        if running {
            info["running"] = json!(true);
        }
        info
    }
}

const FIELDS: &str = "id,project_id,session_id,directory,name,trigger,tz,action,status,next_due_at,retry_at,expires_at,timeout,state,run_count,last_run_at,last_message_id,last_outcome,last_output,time_created,time_updated";

fn read<T: DeserializeOwned>(row: &Row, index: usize) -> Result<T> {
    let text = row.get::<_, Option<String>>(index)?;
    let text = text.as_deref().unwrap_or("null");
    serde_json::from_str(text).map_err(|_| rusqlite::Error::InvalidQuery)
}

fn automation(row: &Row) -> Result<Automation> {
    let status = Value::String(row.get(8)?);
    Ok(Automation {
        id: row.get(0)?,
        project: row.get(1)?,
        session: row.get(2)?,
        directory: row.get(3)?,
        name: row.get(4)?,
        trigger: read(row, 5)?,
        tz: row.get(6)?,
        action: read(row, 7)?,
        status: serde_json::from_value(status).map_err(|_| rusqlite::Error::InvalidQuery)?,
        due: row.get(9)?,
        retry: row.get(10)?,
        expires: row.get(11)?,
        timeout: row.get(12)?,
        state: read(row, 13)?,
        runs: row.get(14)?,
        ran: row.get(15)?,
        message: row.get(16)?,
        outcome: row.get(17)?,
        output: row.get(18)?,
        created: row.get(19)?,
        updated: row.get(20)?,
    })
}

impl Store {
    /// The oldest first. One that cannot be read does not hide the others.
    pub fn automations(&self) -> Result<Vec<Automation>> {
        let query = format!("SELECT {FIELDS} FROM automation ORDER BY time_created,id");
        let mut query = self.0.prepare_cached(&query)?;
        let rows = query.query_map([], |row| Ok(automation(row)))?;
        let rows = rows.collect::<Result<Vec<_>>>()?;
        Ok(rows.into_iter().filter_map(Result::ok).collect())
    }

    pub fn automation(&self, id: &str) -> Result<Option<Automation>> {
        let query = format!("SELECT {FIELDS} FROM automation WHERE id=?");
        let mut query = self.0.prepare_cached(&query)?;
        query.query_row([id], automation).optional()
    }

    pub fn save_automation(&self, own: &Automation) -> Result<()> {
        let text = |value: Value| (!value.is_null()).then(|| value.to_string());
        let status = json!(own.status);
        let query = format!(
            "INSERT INTO automation({FIELDS}) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)
            ON CONFLICT(id) DO UPDATE SET session_id=?3,name=?5,trigger=?6,tz=?7,action=?8,status=?9,next_due_at=?10,retry_at=?11,expires_at=?12,timeout=?13,state=?14,run_count=?15,last_run_at=?16,last_message_id=?17,last_outcome=?18,last_output=?19,time_updated=?21"
        );
        self.0.prepare_cached(&query)?.execute(params![
            own.id,
            own.project,
            own.session,
            own.directory,
            own.name,
            text(json!(own.trigger)),
            own.tz,
            text(json!(own.action)),
            status.as_str(),
            own.due,
            own.retry,
            own.expires,
            own.timeout,
            text(own.state.clone()),
            own.runs,
            own.ran,
            own.message,
            own.outcome,
            own.output,
            own.created,
            own.updated,
        ])?;
        Ok(())
    }

    /// Changes one as it is now. Gives it back, changed or not.
    pub fn change_automation(
        &self,
        id: &str,
        change: impl FnOnce(Automation) -> Option<Automation>,
    ) -> Result<Option<Automation>> {
        let Some(own) = self.automation(id)? else {
            return Ok(None);
        };
        let Some(next) = change(own.clone()) else {
            return Ok(Some(own));
        };
        self.save_automation(&next)?;
        Ok(Some(next))
    }

    pub fn remove_automation(&self, id: &str) -> Result<bool> {
        let removed = self.0.execute("DELETE FROM automation WHERE id=?", [id])?;
        Ok(removed > 0)
    }

    /// Those whose time has come, and when to look again, when there is something to wait for.
    pub fn due_automations(&self, now: i64) -> Result<(Vec<String>, Option<i64>)> {
        let due = "SELECT id FROM automation WHERE status='active' AND next_due_at<=?1 AND coalesce(retry_at,0)<=?1 ORDER BY next_due_at";
        let mut due = self.0.prepare_cached(due)?;
        let due = due.query_map([now], |row| row.get(0))?;
        let next = "SELECT min(max(next_due_at,coalesce(retry_at,0))) FROM automation WHERE status='active' AND next_due_at IS NOT NULL";
        let next = self
            .0
            .prepare_cached(next)?
            .query_row([], |row| row.get(0))?;
        Ok((due.collect::<Result<_>>()?, next))
    }

    /// Whether a message still waits to be read.
    pub fn waits(&self, mid: &str) -> Result<bool> {
        self.0
            .prepare_cached("SELECT 1 FROM session_inbox WHERE id=?")?
            .exists([mid])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every(due: i64) -> Automation {
        Automation {
            id: "aut_1".into(),
            project: "p".into(),
            session: None,
            directory: "/".into(),
            name: "x".into(),
            trigger: Trigger::Every {
                every: "1 minute".into(),
                tz: None,
            },
            tz: "UTC".into(),
            action: Action::Shell {
                command: "true".into(),
            },
            status: Status::Active,
            due: Some(due),
            retry: None,
            expires: None,
            timeout: None,
            state: Value::Null,
            runs: 0,
            ran: None,
            message: None,
            outcome: None,
            output: None,
            created: 0,
            updated: 0,
        }
    }

    fn fired() -> Note {
        Note::new("fired", "ok")
    }

    #[test]
    fn missed_times_run_once_and_keep_their_pace() {
        let own = every(MINUTE);
        assert!(own.claim(Some(MINUTE - 1)).is_none());
        let now = 10 * MINUTE + 5;
        let run = own.claim(Some(now)).unwrap();
        let next = own.clone().settle(&run, now, Some(now), fired()).unwrap();
        assert_eq!((next.due, next.runs), (Some(11 * MINUTE), 1));
        // Another result of the same run is not recorded.
        assert!(next.clone().settle(&run, now, Some(now), fired()).is_none());
        // One the user starts leaves the schedule alone.
        let run = next.claim(None).unwrap();
        let again = next.settle(&run, now, Some(now), fired()).unwrap();
        assert_eq!((again.due, again.runs), (Some(11 * MINUTE), 2));
    }

    #[test]
    fn a_run_in_progress_respects_what_the_user_changes() {
        let own = every(MINUTE);
        let run = own.claim(Some(MINUTE)).unwrap();
        let paused = own.clone().pause(MINUTE).unwrap();
        assert!(paused.clone().settle(&run, MINUTE, None, fired()).is_none());
        let settled = paused.settle(&run, MINUTE, Some(MINUTE), fired()).unwrap();
        assert_eq!(settled.status, Status::Paused);
        let mut edited = own;
        edited.trigger = Trigger::Every {
            every: "1 hour".into(),
            tz: None,
        };
        edited.due = Some(60 * MINUTE);
        let settled = edited.settle(&run, MINUTE, Some(MINUTE), fired()).unwrap();
        assert_eq!((settled.due, settled.runs), (Some(60 * MINUTE), 1));
    }

    #[test]
    fn it_ends_when_nothing_is_left() {
        let mut own = every(MINUTE);
        own.expires = Some(MINUTE + 10);
        // Its last time still runs, unless that is long past.
        assert!(own.clone().expire(MINUTE + 20).is_none());
        let expired = own.clone().expire(3 * MINUTE).unwrap();
        assert_eq!(expired.outcome.as_deref(), Some("expired"));
        let run = own.claim(Some(MINUTE)).unwrap();
        let ended = own.settle(&run, MINUTE, Some(MINUTE), fired()).unwrap();
        assert_eq!((ended.status, ended.due), (Status::Done, None));
        let mut once = every(MINUTE);
        once.trigger = Trigger::At {
            at: "x".into(),
            tz: None,
        };
        // A reminder that came due while paused is not lost.
        let resumed = once.pause(0).unwrap().resume(5 * MINUTE).unwrap();
        assert_eq!(
            (resumed.status, resumed.due),
            (Status::Active, Some(MINUTE))
        );
        let repeated = every(MINUTE).pause(0).unwrap().resume(5 * MINUTE).unwrap();
        assert_eq!(repeated.due, Some(6 * MINUTE));
    }
}
