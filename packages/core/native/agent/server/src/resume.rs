//! Work the service lost when it stopped, whether it was asked to or not. The conversation it was
//! for goes on with it by itself at the next start.
use super::{
    Store,
    conversation::{Admission, enqueue, id, now},
    kv,
};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const ACTIONS: &str = "arccode:actions:";
const PREFIX: &str = "arccode:command:";
/// What follows every key that starts with the prefix.
const END: &str = "arccode:command;";
/// Crashes in a row after which a conversation is left to the user, as it may cause them.
pub(super) const TRIES: i64 = 3;
/// A command that ran for longer, such as a server, is no reason to start a conversation again.
pub const RECENT: i64 = 3 * 60 * 60 * 1000;

const NOTICE: &str = "ArcCode stopped while work was under way for this conversation, and has just started again. This is not a message from the user. Go on with that work until it is finished. The last action was cut short and may have been done in part or completely: check before you do it again, above all when it changes, sends or publishes something. The commands and subagents that worked for you were stopped too, unless a message says otherwise. If you were waiting for an answer from the user, ask again. If the user wrote something meanwhile, finish the work that was under way first, unless they say otherwise. If nothing is left to do, just say so in one sentence.";

/// How much of an action is told again.
const SHOWN: usize = 2000;

#[derive(Serialize, Deserialize)]
struct Actions {
    /// The reply they belong to, which is only recorded once they ended.
    message: String,
    told: Vec<String>,
}

/// A command that runs in the background, as it is found again after a crash.
#[derive(Serialize, Deserialize, Clone)]
pub struct Left {
    pub id: String,
    pub session: String,
    pub command: String,
    pub file: String,
    pub pid: Option<u32>,
    pub started: i64,
}

impl Left {
    /// What the conversation is told, when the service stopped the command itself or was cut off.
    fn told(&self, stopped: bool) -> Value {
        let Self {
            id, command, file, ..
        } = self;
        let mut body = String::from("ArcCode stopped before this command ended. ");
        body += &match self.pid.filter(|_| !stopped) {
            Some(pid) => format!(
                "It may still run if the computer stayed on (PID {pid}): check before you start another copy."
            ),
            None => "The command was stopped too.".into(),
        };
        body += &format!(
            " What it printed until then is in {file}. Start it again if its result is still needed."
        );
        let text = format!(
            "<background-result kind=\"shell\" id=\"{id}\" state=\"cancelled\" command=\"{command}\">\n{body}\n</background-result>"
        );
        let length = body.encode_utf16().count();
        json!({"text":text,"description":command,"metadata":{"source":"shell","shellID":id,"jobID":id,
            "status":"completed","state":"cancelled","truncated":false,"outputLength":length}})
    }
}

/// A call as the model is told of it again.
pub fn action(name: &str, input: &Value) -> String {
    let input = input.to_string();
    let short = input.chars().take(SHOWN).collect::<String>();
    let more = if short.len() < input.len() { "…" } else { "" };
    format!("{name} {short}{more}")
}

/// The conversation of the user a session works for, which may be itself. None when something else
/// decides what comes next, such as an automation or a comparison.
pub(super) fn root(db: &Connection, sid: &str) -> Result<Option<String>> {
    let line = format!("WITH RECURSIVE line(id,parent) AS (SELECT id,parent_id FROM session_v2 WHERE id=?1 UNION SELECT p.id,p.parent_id FROM {} JOIN line ON c.id=line.id)
        SELECT id FROM line WHERE parent IS NULL AND NOT EXISTS (SELECT 1 FROM line WHERE id GLOB 'ses_aut_*' OR id GLOB 'ses_rev_*' OR id GLOB 'ses_cmp_*')",super::subagents::LINK);
    db.prepare_cached(&line)?
        .query_row([sid], |row| row.get(0))
        .optional()
}

/// Has the conversation `sid` works for go on at the next start. Gives that conversation, and the
/// message unless it already waits there. `tries` is how often it was started again without success.
pub(super) fn again(
    db: &Connection,
    sid: &str,
    tries: Option<i64>,
    actions: &str,
) -> Result<Option<(String, Option<Admission>)>> {
    let Some(root) = root(db, sid)? else {
        return Ok(None);
    };
    let waits = "SELECT 1 FROM session_inbox WHERE session_id=? AND type='synthetic' AND json_extract(payload,'$.metadata.notice')='restart'";
    if db.prepare_cached(waits)?.exists([&root])? {
        return Ok(Some((root, None)));
    }
    if tries.is_some_and(|tries| tries >= TRIES) {
        return Ok(None);
    }
    let payload = json!({"text":format!("{NOTICE}{actions}"),"description":"Continuing after restart","metadata":{"notice":"restart"}});
    let told = enqueue(db, &root, &id("msg")?, "synthetic", &payload, "steer", true)?;
    Ok(Some((root, Some(told))))
}

/// What a conversation was doing when the service was cut off, once.
pub(super) fn actions(db: &Connection, sid: &str) -> Result<Option<String>> {
    let key = format!("{ACTIONS}{sid}");
    let text = db
        .prepare_cached("SELECT value FROM kv WHERE key=?")?
        .query_row([&key], |row| row.get::<_, String>(0))
        .optional()?;
    let Some(text) = text else {
        return Ok(None);
    };
    kv::remove(db, &key)?;
    let own = serde_json::from_str::<Actions>(&text).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let recorded = "SELECT 1 FROM session_message WHERE id=?";
    if db.prepare_cached(recorded)?.exists([&own.message])? {
        return Ok(None);
    }
    let told = own.told.join("\n- ");
    Ok(Some(format!(
        "\n\nThese actions were under way, and are not in the conversation:\n- {told}"
    )))
}

pub(super) fn forget(db: &Connection, sid: &str) -> Result<()> {
    kv::remove(db, &format!("{ACTIONS}{sid}")).map(|_| ())
}

pub(super) fn tries(db: &Connection, sid: &str) -> Result<i64> {
    db.prepare_cached("SELECT resume_attempts FROM session_v2 WHERE id=?")?
        .query_row([sid], |row| row.get(0))
}

/// After a crash: tells a conversation about the work of `sid`, and counts the try.
pub(super) fn after_crash(db: &Connection, sid: &str, actions: &str) -> Result<bool> {
    let Some(root) = root(db, sid)? else {
        return Ok(false);
    };
    let tries = tries(db, &root)?;
    let Some((_, told)) = again(db, sid, Some(tries), actions)? else {
        return Ok(false);
    };
    if told.is_some() {
        db.execute(
            "UPDATE session_v2 SET resume_attempts=?2 WHERE id=?1",
            params![root, tries + 1],
        )?;
    }
    Ok(true)
}

/// Tells the conversation of a command, once.
fn lose(
    db: &Connection,
    own: &Left,
    stopped: bool,
    recorded: &mut Vec<(String, Admission)>,
) -> Result<()> {
    kv::remove(db, &format!("{PREFIX}{}", own.id))?;
    let known = "SELECT 1 FROM session_v2 WHERE id=?";
    if !db.prepare_cached(known)?.exists([&own.session])? {
        return Ok(());
    }
    let told = own.told(stopped);
    let told = enqueue(
        db,
        &own.session,
        &id("msg")?,
        "synthetic",
        &told,
        "steer",
        false,
    )?;
    recorded.push((own.session.clone(), told));
    if now() - own.started > RECENT {
        return Ok(());
    }
    if !stopped {
        after_crash(db, &own.session, "")?;
    } else if let Some((root, Some(told))) = again(db, &own.session, None, "")? {
        recorded.push((root, told));
    }
    Ok(())
}

/// Tells about the commands that ran when the service was cut off.
pub(super) fn commands(db: &Connection) -> Result<()> {
    let left = db
        .prepare("SELECT value FROM kv WHERE key>=?1 AND key<?2 ORDER BY time_created,key")?
        .query_map([PREFIX, END], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>>>()?;
    for text in left {
        let own = serde_json::from_str(&text).map_err(|_| rusqlite::Error::InvalidQuery)?;
        lose(db, &own, false, &mut Vec::new())?;
    }
    Ok(())
}

impl Store {
    /// Keeps what a conversation is about to do, in case the service is cut off meanwhile.
    pub fn acts(&self, sid: &str, message: String, told: Vec<String>) -> Result<()> {
        let own = Actions { message, told };
        let text = serde_json::to_string(&own).map_err(|_| rusqlite::Error::InvalidQuery)?;
        kv::set(&self.0, &format!("{ACTIONS}{sid}"), &text, now()).map(|_| ())
    }

    /// Keeps that a command runs in the background.
    pub fn command_runs(&self, own: &Left) -> Result<()> {
        let text = serde_json::to_string(own).map_err(|_| rusqlite::Error::InvalidQuery)?;
        kv::set(&self.0, &format!("{PREFIX}{}", own.id), &text, now()).map(|_| ())
    }

    pub fn command_ended(&self, id: &str) -> Result<()> {
        kv::remove(&self.0, &format!("{PREFIX}{id}")).map(|_| ())
    }

    /// The service stops a command as it stops itself. Gives what each conversation is told.
    pub fn command_lost(&mut self, own: &Left) -> Result<Vec<(String, Admission)>> {
        let tx = self.0.transaction()?;
        let mut recorded = Vec::new();
        lose(&tx, own, true, &mut recorded)?;
        tx.commit()?;
        Ok(recorded)
    }
}
