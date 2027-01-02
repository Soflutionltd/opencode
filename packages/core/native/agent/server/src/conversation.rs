//! Single-owner native sessions. Never open an existing desktop profile for writing.
use super::{
    Store, asked, attached, claude,
    compaction::{self, Checkpoint},
    instructions::{self, Guidance},
    moves, operations, peers, recovery, resume, revert,
    subagents::{self, Report},
    usage::{self, End},
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Result, params};
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const PROFILE: i32 = 0x41524331;
// A legacy single-folder executable must never resume another folder's work.
const GROUP_PROFILE: i32 = 0x41524332;
/// Its projects are those of the folders the user opened, by their usual names.
pub(super) const OPEN_PROFILE: i32 = 0x41524333;

/// Makes the tables of the main server, as those of a native profile.
pub(super) fn prepare(db: &Connection, kind: i32) -> Result<()> {
    db.execute_batch(include_str!("schema.sql"))?;
    adopt(db, kind)
}

/// Makes a native profile of a database that has the tables.
pub(super) fn adopt(db: &Connection, kind: i32) -> Result<()> {
    db.execute_batch("CREATE INDEX native_history ON session_message(session_id,seq); CREATE INDEX native_inbox ON session_inbox(session_id,enqueued_seq); CREATE UNIQUE INDEX native_events ON event(aggregate_id,seq);")?;
    db.pragma_update(None, "application_id", kind)
}

/// Creates or opens the database of a profile, and lets `set` complete it in the same transaction.
fn profile(
    path: &Path,
    dir: &Path,
    kinds: &[i32],
    bindings: &[(&str, Vec<u8>)],
    set: impl FnOnce(&Connection, bool) -> Result<()>,
) -> Result<Store> {
    let invalid = || rusqlite::Error::InvalidQuery;
    let compatible = |db: &Connection| {
        let kind = db.pragma_query_value(None, "application_id", |row| row.get::<_, i32>(0))?;
        if kinds.contains(&kind) {
            return Ok(());
        }
        Err(invalid())
    };
    if !dir.is_dir()
        || !path.is_absolute()
        || path.parent() != Some(dir)
        || path.file_name() != Some(std::ffi::OsStr::new("interactive.sqlite"))
    {
        return Err(invalid());
    }
    let fresh = match std::fs::File::create_new(path) {
        Ok(file) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o600))
                    .map_err(|_| invalid())?;
            }
            true
        }
        Err(err)
            if err.kind() == std::io::ErrorKind::AlreadyExists
                && !path.is_symlink()
                && path.is_file() =>
        {
            false
        }
        _ => return Err(invalid()),
    };
    if !fresh {
        compatible(&Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?)?;
    }
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; PRAGMA locking_mode=EXCLUSIVE; PRAGMA synchronous=FULL;")?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Exclusive)?;
    if fresh {
        prepare(&tx, kinds[0])?;
    }
    compatible(&tx)?;
    set(&tx, fresh)?;
    tx.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS permission_project_action_resource_idx ON permission(project_id,action,resource);")?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS native_session_identity (session_id TEXT PRIMARY KEY REFERENCES session_v2(id) ON DELETE CASCADE, provider TEXT NOT NULL, signature BLOB NOT NULL)")?;
    Store::verify_accounts(&tx, bindings)?;
    tx.commit()?;
    let blobs = dir.join("blobs");
    attached::sweep(&db, &blobs)?;
    Ok(Store(db, Some(blobs)))
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub fn id(prefix: &str) -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| rusqlite::Error::InvalidQuery)?;
    Ok(format!("{prefix}_{:032x}", u128::from_le_bytes(bytes)))
}

pub struct Recorded {
    pub id: String,
    pub seq: i64,
    pub created: i64,
    pub kind: &'static str,
}

impl Recorded {
    /// The message it adds. Clients that follow the events name it this way, and would show it twice
    /// under another name.
    pub(super) fn message(&self) -> String {
        self.id.replacen("evt_", "msg_", 1)
    }
}

pub(super) fn event(
    db: &Connection,
    sid: &str,
    kind: &'static str,
    created: i64,
    body: &Value,
) -> Result<Recorded> {
    event_as(db, sid, id("evt")?, kind, created, body)
}

pub(super) fn event_as(
    db: &Connection,
    sid: &str,
    key: String,
    kind: &'static str,
    created: i64,
    body: &Value,
) -> Result<Recorded> {
    let seq:i64=db.query_row("INSERT INTO event_sequence(aggregate_id,seq) VALUES(?1,1) ON CONFLICT(aggregate_id) DO UPDATE SET seq=seq+1 RETURNING seq",[sid],|row|row.get(0))?;
    db.execute(
        "INSERT INTO event(id,aggregate_id,seq,created,type,data) VALUES(?,?,?,?,?,?)",
        params![key, sid, seq, created, kind, body.to_string()],
    )?;
    Ok(Recorded {
        id: key,
        seq,
        kind,
        created,
    })
}

pub(super) fn message(
    db: &Connection,
    sid: &str,
    mid: &str,
    kind: &str,
    seq: i64,
    at: i64,
    body: Value,
) -> Result<()> {
    db.execute("INSERT INTO session_message(id,session_id,type,seq,time_created,time_updated,data) VALUES(?,?,?,?,?,?,?)",params![mid,sid,kind,seq,at,at,body.to_string()])?;
    db.execute(
        "UPDATE session_v2 SET time_updated=? WHERE id=?",
        params![at, sid],
    )?;
    Ok(())
}

/// Adds a message the user did not write, where the conversation is now.
pub(super) fn synthetic(
    db: &Connection,
    sid: &str,
    mut row: Value,
    at: i64,
) -> Result<(Recorded, Value)> {
    let mut body = row.clone();
    body["sessionID"] = json!(sid);
    let recorded = event(db, sid, "session.synthetic", at, &body)?;
    row["time"] = json!({"created":at});
    let mid = recorded.message();
    message(db, sid, &mid, "synthetic", recorded.seq, at, row)?;
    Ok((recorded, body))
}

/// Records each text and thought of a reply, as clients count them.
fn facts(
    db: &Connection,
    sid: &str,
    mid: &str,
    content: &[Value],
    at: i64,
) -> Result<Vec<(Recorded, Value)>> {
    let (mut texts, mut thoughts) = (0, 0);
    let mut noted = Vec::new();
    for part in content {
        let (kind, count) = match part["type"].as_str() {
            Some("text") => ("session.text.ended", &mut texts),
            Some("reasoning") => ("session.reasoning.ended", &mut thoughts),
            _ => continue,
        };
        let mut body =
            json!({"sessionID":sid,"assistantMessageID":mid,"ordinal":*count,"text":part["text"]});
        if !part["native"].is_null() {
            body["native"] = part["native"].clone();
        }
        *count += 1;
        noted.push((event(db, sid, kind, at, &body)?, body));
    }
    Ok(noted)
}

/// Records an answer without calls. Gives what clients are told, then what the session spent.
fn say(
    db: &Connection,
    sid: &str,
    Answer { mid, said, end }: Answer,
    at: i64,
) -> Result<(Vec<(Recorded, Value)>, Value)> {
    let (agent, model) = speaker(db, sid)?;
    let mut noted = facts(db, sid, &mid, &said.content, at)?;
    let seq = noted.last().map(|(recorded, _)| recorded.seq);
    let (ended, totals) = usage::step(db, sid, &mid, "stop", &end, at)?;
    let seq = seq.unwrap_or(ended.0.seq);
    let mut row = json!({"agent":agent,"model":model,"time":said.times(at),"content":said.content});
    end.describe(&mut row, "stop");
    if let Some(next) = &said.next {
        row["next"] = json!(next);
    }
    message(db, sid, &mid, "assistant", seq, at, row)?;
    noted.push(ended);
    Ok((noted, totals))
}

/// The agent and model a reply is recorded with.
fn speaker(db: &Connection, sid: &str) -> Result<(String, Value)> {
    let (agent, model) = db
        .prepare_cached("SELECT coalesce(agent,'build'),model FROM session_v2 WHERE id=?")?
        .query_row([sid], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
    let model = serde_json::from_str(&model).map_err(|_| rusqlite::Error::InvalidQuery)?;
    Ok((agent, model))
}

/// Every text of a tool result. Clients draw them apart, such as an output and its exit code.
pub fn result_text(part: &Value) -> String {
    let state = &part["state"];
    let content = state["content"].as_array();
    if state["status"] == "error" && content.is_none_or(Vec::is_empty) {
        return state["error"]["message"]
            .as_str()
            .unwrap_or("The tool failed")
            .into();
    }
    let texts = content
        .into_iter()
        .flatten()
        .filter_map(|item| item["text"].as_str());
    texts.collect::<Vec<_>>().join("\n\n")
}

/// What the provider last counted.
pub struct Measured {
    /// Everything up to its reply, with it.
    pub tokens: u64,
    /// The message after that reply.
    pub next: usize,
    /// Whether the same agent and model go on.
    pub same: bool,
}

#[derive(Default)]
pub struct Step {
    /// Inbox messages this step delivered, and the start of the execution they belong to.
    pub delivered: Vec<(Recorded, String)>,
    pub started: Option<Recorded>,
    /// Other facts recorded with this step, with their public form.
    pub noted: Vec<(Recorded, Value)>,
    /// What the session consumed so far, when this step added to it.
    pub spent: Option<Value>,
    /// What the model is told before the conversation.
    pub guidance: String,
    /// The same, by what each part is about.
    pub sources: Vec<(std::borrow::Cow<'static, str>, String)>,
    pub model: Value,
    pub agent: String,
    pub messages: Vec<Value>,
    /// The stored message each of `messages` comes from.
    pub ids: Vec<String>,
    /// The summary `messages` starts with.
    pub checkpoint: Option<Checkpoint>,
    /// Whether nothing was said since that summary.
    pub fresh: bool,
    pub measured: Option<Measured>,
    /// The compaction to do before going on, when the user asked for one.
    pub compaction: Option<String>,
    /// Whether the conversation goes to another folder first. Nothing else is set then.
    pub handoff: bool,
    /// Provider-native assistant messages by index in `messages`.
    pub replay: std::collections::BTreeMap<usize, Value>,
    /// The same messages as they are stored, for the providers that need more than their text.
    pub stored: std::collections::BTreeMap<usize, Value>,
}

/// Where a new conversation works.
#[derive(Clone, Copy)]
pub struct Home<'a> {
    pub project: &'a str,
    pub directory: &'a Path,
    /// From the top of its checkout, when that is known.
    pub path: Option<&'a str>,
}

/// What a reply is made of.
#[derive(Default)]
pub struct Said {
    /// Its texts, thoughts and calls, in their order.
    pub content: Vec<Value>,
    /// When it began, and when words began and stopped to come, as far as that is known.
    pub time: Value,
    /// The message it expects from the user, in the words of the model.
    pub next: Option<String>,
}

impl Said {
    pub fn text(text: &str) -> Self {
        Self {
            content: vec![json!({"type":"text","text":text})],
            time: Value::Null,
            next: None,
        }
    }

    fn times(&self, at: i64) -> Value {
        let mut time = json!({"created":at});
        for (name, own) in self.time.as_object().into_iter().flatten() {
            time[name] = own.clone();
        }
        time["completed"] = json!(at);
        time
    }
}

/// What one tool step produced.
pub struct Settled {
    pub said: Said,
    pub replay: Option<Value>,
    /// A message about what the calls read.
    pub notice: Option<Value>,
    pub end: End,
    /// Whether the model goes on, and can be given what arrived meanwhile.
    pub open: bool,
}

/// The last message of an execution.
pub struct Answer {
    pub mid: String,
    pub said: Said,
    pub end: End,
}

impl Answer {
    pub fn text(&self) -> String {
        let parts = self.said.content.iter();
        let texts = parts.filter(|part| part["type"] == "text");
        texts.filter_map(|part| part["text"].as_str()).collect()
    }
}

/// What ended with an execution, with the public form of each fact.
pub struct Finished {
    pub ended: Recorded,
    pub noted: Vec<(Recorded, Value)>,
    pub spent: Option<Value>,
    /// The session this one works for, and what it was told.
    pub told: Option<(String, Admission)>,
    /// The conversation that goes on at the next start, and what it was told.
    pub again: Option<(String, Admission)>,
}

/// What happens to the messages that wait once an execution ended.
#[derive(Clone, Copy, PartialEq)]
pub enum Next {
    Follow,
    /// They would fail the same way.
    Held,
    /// The service stops, and goes on with the work when it is back.
    Restart,
}

pub struct Admission {
    pub item: Value,
    pub enqueued: Option<Recorded>,
    /// What was taken back for good before it.
    pub noted: Option<(Recorded, Value)>,
}

pub(super) fn enqueue(
    db: &Connection,
    sid: &str,
    mid: &str,
    kind: &str,
    payload: &Value,
    delivery: &str,
    resume: bool,
) -> Result<Admission> {
    let at = now();
    let item = json!({"type":kind,"id":mid,"sessionID":sid,"delivery":delivery,"payload":payload,"time":{"created":at}});
    let recorded = event(db, sid, "session.inbox.enqueued", at, &item)?;
    db.execute("INSERT INTO session_inbox(id,session_id,type,payload,delivery,wake_on_restart,enqueued_seq,time_created) VALUES(?,?,?,?,?,?,?,?)",params![mid,sid,kind,payload.to_string(),delivery,resume,recorded.seq,at])?;
    Ok(Admission {
        item,
        enqueued: Some(recorded),
        noted: None,
    })
}

/// Moves a waiting message to the conversation.
fn deliver(
    db: &Connection,
    sid: &str,
    (mid, payload, created, kind): (String, String, i64, String),
    at: i64,
) -> Result<(Recorded, String)> {
    let mut body: Value =
        serde_json::from_str(&payload).map_err(|_| rusqlite::Error::InvalidQuery)?;
    body["time"] = json!({"created":created});
    let recorded = event(db, sid, "session.inbox.delivered", at, &json!({"id":mid}))?;
    message(db, sid, &mid, &kind, recorded.seq, at, body)?;
    db.execute(
        "UPDATE blob_ref_v2 SET seq=? WHERE session_id=? AND message_id=?",
        params![recorded.seq, sid, mid],
    )?;
    db.execute("DELETE FROM session_inbox WHERE id=?", [&mid])?;
    if kind == "user" {
        db.execute(
            "UPDATE session_inbox SET wake_on_restart=1 WHERE session_id=? AND wake_on_restart=?",
            params![sid, HELD],
        )?;
    }
    Ok((recorded, mid))
}

/// The `wake_on_restart` of a message that waits for the user rather than for the work before it.
const HELD: i64 = 2;

/// Keeps what the user wrote waiting once the work it followed was cut short: each message would
/// otherwise leave and fail in turn. They go on, in their order, after the next one the user sends.
fn hold(db: &Connection, sid: &str, at: i64) -> Result<Vec<(Recorded, Value)>> {
    // Subagents are written to by the conversation they work for, which decides what comes next.
    let steered = db
        .prepare_cached("SELECT i.id FROM session_inbox i JOIN session_v2 s ON s.id=i.session_id WHERE i.session_id=? AND i.type='user' AND i.delivery='steer' AND s.parent_id IS NULL ORDER BY i.enqueued_seq")?
        .query_map([sid], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>>>()?;
    let mut noted = Vec::new();
    for mid in steered {
        let body = json!({"sessionID":sid,"inboxID":mid,"delivery":"queue"});
        noted.push((
            event(db, sid, "session.inbox.delivery.changed", at, &body)?,
            body,
        ));
    }
    db.execute(
        "UPDATE session_inbox SET delivery='queue',wake_on_restart=?2 WHERE session_id=?1 AND type='user' AND EXISTS (SELECT 1 FROM session_v2 WHERE id=?1 AND parent_id IS NULL)",
        params![sid, HELD],
    )?;
    Ok(noted)
}

/// Marks a message that reached the model while it worked.
fn steered(payload: &str) -> Result<String> {
    let mut body: Value =
        serde_json::from_str(payload).map_err(|_| rusqlite::Error::InvalidQuery)?;
    if !body["metadata"].is_object() {
        body["metadata"] = json!({});
    }
    body["metadata"]["steered"] = json!(true);
    Ok(body.to_string())
}

/// Without it, a model may take the message for all there is to do and forget its work.
pub const STEERED: &str = "The next message came while you were working. Before anything else, answer all of it in text, in the same reply, even when it is a remark that asks nothing: a note on your progress is not an answer. Then go on with the work that was under way until it is finished, unless the message changes it or asks you to stop.";

/// What a run at rest takes next. Notices come with the prompt that follows them, instead of costing
/// a model call each.
fn ordering() -> String {
    let before = moves::BEFORE;
    format!(
        "SELECT id,payload,time_created,type FROM session_inbox WHERE session_id=?1 AND type<>'compaction' AND wake_on_restart<>{HELD} AND {before} ORDER BY type='synthetic' DESC,delivery='steer' DESC,enqueued_seq"
    )
}

fn waiting(db: &Connection, query: &str, sid: &str) -> Result<Vec<(String, String, i64, String)>> {
    db.prepare_cached(query)?
        .query_map([sid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect()
}

fn idle(db: &Connection, sid: &str, outcome: &str, at: i64) -> Result<Recorded> {
    let key = id("evt")?;
    let mid = key.replacen("evt_", "msg_", 1);
    let recorded = event_as(
        db,
        sid,
        key,
        match outcome {
            "succeeded" => "session.execution.succeeded",
            "failed" => "session.execution.failed",
            "interrupted" => "session.execution.interrupted",
            _ => return Err(rusqlite::Error::InvalidQuery),
        },
        at,
        &json!({"id":mid,"outcome":outcome}),
    )?;
    message(
        db,
        sid,
        &mid,
        "idle",
        recorded.seq,
        at,
        json!({"time":{"created":at},"outcome":outcome}),
    )?;
    db.execute(
        "UPDATE session_v2 SET time_idle=?1,time_busy=NULL,idle_outcome=?2 WHERE id=?3",
        params![at, outcome, sid],
    )?;
    recovery::release(db, sid)?;
    Ok(recorded)
}

impl Store {
    pub fn interactive(path: &Path, dir: &Path, project: &Path) -> Result<Self> {
        Self::interactive_projects(path, dir, project, &Default::default(), &[])
    }

    pub fn interactive_projects(
        path: &Path,
        dir: &Path,
        project: &Path,
        projects: &std::collections::BTreeMap<String, std::path::PathBuf>,
        bindings: &[(&str, Vec<u8>)],
    ) -> Result<Self> {
        let invalid = || rusqlite::Error::InvalidQuery;
        if !project.is_absolute() || !project.is_dir() {
            return Err(invalid());
        }
        let directory = project.canonicalize().map_err(|_| invalid())?;
        let kinds: &[i32] = if projects.is_empty() {
            &[PROFILE]
        } else {
            &[PROFILE, GROUP_PROFILE]
        };
        profile(path, dir, kinds, bindings, |tx, fresh| {
            let main = directory.to_str().ok_or_else(invalid)?;
            if fresh {
                tx.execute("INSERT INTO project(id,worktree,time_created,time_updated,sandboxes) VALUES('global',?1,?2,?2,'[]')",params![main,now()])?;
            }
            if tx.query_row("SELECT worktree FROM project WHERE id='global'", [], |r| {
                r.get::<_, String>(0)
            })? != main
            {
                return Err(invalid());
            }
            if projects.is_empty() {
                return Ok(());
            }
            let mut used = std::collections::BTreeSet::from([directory.as_path()]);
            for (key, root) in projects {
                if !key.starts_with("prj_")
                    || !used.insert(root.as_path())
                    || !root.is_dir()
                    || root.canonicalize().ok().as_ref() != Some(root)
                {
                    return Err(invalid());
                }
                let folder = root.to_str().ok_or_else(invalid)?;
                tx.execute("INSERT INTO project(id,worktree,time_created,time_updated,sandboxes) VALUES(?1,?2,?3,?3,'[]') ON CONFLICT(id) DO NOTHING", params![key,folder,now()])?;
                if !tx
                    .prepare_cached("SELECT 1 FROM project WHERE id=? AND worktree=?")?
                    .exists(params![key, folder])?
                {
                    return Err(invalid());
                }
            }
            // Never drop or silently reassign a missing project's pending inbox.
            if tx.query_row("SELECT count(*) FROM project", [], |row| {
                row.get::<_, i64>(0)
            })? != used.len() as i64
            {
                return Err(invalid());
            }
            tx.pragma_update(None, "application_id", GROUP_PROFILE)
        })
    }

    /// A profile where any folder can be opened.
    pub fn interactive_open(path: &Path, dir: &Path, bindings: &[(&str, Vec<u8>)]) -> Result<Self> {
        profile(path, dir, &[OPEN_PROFILE], bindings, |_, _| Ok(()))
    }

    pub fn recover_native(&mut self) -> Result<Vec<String>> {
        let tx = self.0.transaction()?;
        let interrupted = tx
            .prepare("SELECT id FROM session_v2 WHERE time_suspended IS NOT NULL")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>>>()?;
        // A crashed request may already have reached a provider, and its last action may be done. The
        // model is told so and goes on from there, instead of the request being sent again.
        let mut cut = Vec::new();
        for sid in interrupted {
            compaction::abandon(&tx, &sid)?;
            // Its questions are not in the conversation, so its model asks again.
            asked::forget(&tx, &sid)?;
            let tries = resume::tries(&tx, &sid)?;
            idle(&tx, &sid, "interrupted", now())?;
            tx.execute(
                "UPDATE session_v2 SET resume_attempts=?2 WHERE id=?1",
                params![sid, tries],
            )?;
            let actions = resume::actions(&tx, &sid)?.unwrap_or_default();
            let mut report = Report::stopped();
            report.body += &actions;
            subagents::report(&tx, &sid, &report)?;
            cut.push((sid, actions));
        }
        // The conversations first, so that each is told what it did itself.
        cut.sort_by_key(|(_, actions)| actions.is_empty());
        for (sid, actions) in cut {
            if !resume::after_crash(&tx, &sid, &actions)? {
                hold(&tx, &sid, now())?;
            }
        }
        resume::commands(&tx)?;
        operations::abandon_shells(&tx)?;
        asked::recover(&tx)?;
        let waiting = tx
            .prepare("SELECT DISTINCT session_id FROM session_inbox WHERE wake_on_restart=1")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<Vec<_>>>()?;
        tx.commit()?;
        Ok(waiting)
    }

    pub fn create_native(
        &mut self,
        sid: &str,
        title: &str,
        model: &Value,
    ) -> Result<(Value, Option<Recorded>)> {
        let directory =
            self.0
                .query_row("SELECT worktree FROM project WHERE id='global'", [], |r| {
                    r.get::<_, String>(0)
                })?;
        let home = Home {
            project: "global",
            directory: Path::new(&directory),
            path: None,
        };
        self.create_in_project(home, sid, title, model, &json!({}))
    }

    pub fn create_in_project(
        &mut self,
        home: Home,
        sid: &str,
        title: &str,
        model: &Value,
        attributes: &Value,
    ) -> Result<(Value, Option<Recorded>)> {
        if let Some(record) = self.session(sid)? {
            if let Some(parent) = attributes["parentID"].as_str()
                && (record["parent_id"] != parent
                    || record["project_id"] != home.project
                    || record["directory"].as_str() != home.directory.to_str()
                    || !self.is_child_of(sid, parent)?)
            {
                return Err(rusqlite::Error::InvalidQuery);
            }
            return Ok((record, None));
        }
        let tx = self.0.transaction()?;
        let at = now();
        let mut body = attributes.clone();
        body["title"] = json!(title);
        body["model"] = model.clone();
        body["projectID"] = json!(home.project);
        body["location"] = json!({"directory":home.directory});
        let workspace = if let Some(parent) = attributes["parentID"].as_str() {
            tx.query_row("SELECT workspace_id FROM session_v2 WHERE id=? AND project_id=? AND directory=? AND time_archived IS NULL",
                params![parent,home.project,home.directory.to_str()], |row| row.get::<_,Option<String>>(0))?
        } else {
            None
        };
        if let Some(workspace) = &workspace {
            body["location"]["workspaceID"] = json!(workspace);
        }
        if let Some(path) = home.path {
            body["subpath"] = json!(path);
        }
        let recorded = event(&tx, sid, "session.created", at, &body)?;
        let directory = home.directory.to_str();
        let directory = directory.ok_or(rusqlite::Error::InvalidQuery)?;
        tx.execute("INSERT INTO session_v2(id,project_id,slug,directory,path,title,model,agent,version,time_created,time_updated,parent_id,workspace_id) VALUES(?1,?2,?1,?3,?4,?5,?6,?7,?8,?9,?9,?10,?11)",params![sid,home.project,directory,home.path,title,model.to_string(),attributes["agent"].as_str().unwrap_or("build"),env!("CARGO_PKG_VERSION"),at,attributes["parentID"].as_str(),workspace])?;
        if attributes.get("metadata").is_some() || attributes.get("permissions").is_some() {
            tx.execute(
                "UPDATE session_v2 SET metadata=?1,permission=?2 WHERE id=?3",
                params![
                    attributes.get("metadata").map(Value::to_string),
                    attributes.get("permissions").map(Value::to_string),
                    sid
                ],
            )?;
        }
        // Only a new session may acquire an identity. Never adopt unbound history from an older host.
        if let Some(provider) = model["providerID"].as_str()
            && matches!(provider.split('.').next(), Some("codex" | "claude"))
        {
            tx.execute("INSERT INTO native_session_identity(session_id,provider,signature) VALUES(?,?,zeroblob(0))",params![sid,provider])?;
        }
        tx.commit()?;
        self.session(sid)?
            .map(|row| (row, Some(recorded)))
            .ok_or(rusqlite::Error::QueryReturnedNoRows)
    }

    /// Conversations nobody needs any more: at rest and read since before `limit`, with nothing
    /// planned, waiting or left to reach.
    pub fn finished(&self, limit: i64) -> Result<Vec<String>> {
        let goal = super::goals::PREFIX;
        self.0
            .prepare_cached(
                "SELECT s.id FROM session_v2 s WHERE s.parent_id IS NULL AND s.time_archived IS NULL
                AND s.time_idle IS NOT NULL AND coalesce(s.time_busy,0)<=s.time_idle AND coalesce(s.time_viewed,0)>=s.time_idle
                AND max(s.time_updated,s.time_idle,coalesce(s.time_viewed,0))<?1
                AND NOT EXISTS(SELECT 1 FROM session_v2 c WHERE c.parent_id=s.id AND max(c.time_updated,coalesce(c.time_busy,0))>=?1)
                AND NOT EXISTS(SELECT 1 FROM session_inbox i WHERE i.session_id=s.id)
                AND NOT EXISTS(SELECT 1 FROM automation a WHERE a.status<>'done'
                    AND (a.session_id=s.id OR json_extract(a.action,'$.to.session')=s.id))
                AND NOT EXISTS(SELECT 1 FROM kv k WHERE k.key=?2||s.id AND json_extract(k.value,'$.status')<>'complete')
                ORDER BY s.time_updated LIMIT 500",
            )?
            .query_map(params![limit, goal], |row| row.get(0))?
            .collect()
    }

    pub fn edit_native(&mut self, sid: &str, patch: &Value) -> Result<Vec<(Recorded, Value)>> {
        let tx = self.0.transaction()?;
        let (archived, idle, viewed) = tx.query_row(
            "SELECT time_archived IS NOT NULL,time_idle,time_viewed FROM session_v2 WHERE id=?",
            [sid],
            |row| {
                Ok((
                    row.get::<_, bool>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            },
        )?;
        let mut records = Vec::new();
        let at = now();
        for (field, kind) in [
            ("title", "session.renamed"),
            ("metadata", "session.metadata.updated"),
            ("permissions", "session.permissions"),
        ] {
            if let Some(value) = patch.get(field) {
                match field {
                    "title" => tx.execute(
                        "UPDATE session_v2 SET title=?1,time_updated=?2 WHERE id=?3",
                        params![
                            value.as_str().ok_or(rusqlite::Error::InvalidQuery)?,
                            at,
                            sid
                        ],
                    )?,
                    "metadata" => tx.execute(
                        "UPDATE session_v2 SET metadata=?1,time_updated=?2 WHERE id=?3",
                        params![value.to_string(), at, sid],
                    )?,
                    _ => tx.execute(
                        "UPDATE session_v2 SET permission=?1,time_updated=?2 WHERE id=?3",
                        params![value.to_string(), at, sid],
                    )?,
                };
                let body = json!({(field):value});
                records.push((event(&tx, sid, kind, at, &body)?, body));
            }
        }
        if let Some(want) = patch["archived"].as_bool()
            && want != archived
        {
            tx.execute(
                "UPDATE session_v2 SET time_archived=?1,time_updated=?2 WHERE id=?3",
                params![want.then_some(at), at, sid],
            )?;
            let kind = if want {
                "session.archived"
            } else {
                "session.unarchived"
            };
            records.push((event(&tx, sid, kind, at, &json!({}))?, json!({})));
        }
        if let Some(observed) = patch["idle"].as_i64()
            && idle.is_some_and(|last| last >= observed)
            && viewed.is_none_or(|last| last < observed)
        {
            tx.execute(
                "UPDATE session_v2 SET time_viewed=?1 WHERE id=?2",
                params![observed, sid],
            )?;
            let body = json!({"idle":observed});
            records.push((event(&tx, sid, "session.viewed", at, &body)?, body));
        }
        tx.commit()?;
        Ok(records)
    }

    pub fn admit_native(
        &mut self,
        sid: &str,
        mid: &str,
        mut payload: Value,
        delivery: &str,
        resume: bool,
    ) -> Result<Option<Admission>> {
        // Written first: a file nothing names is harmless, a name without its file is not.
        let files = payload.get_mut("files").and_then(Value::as_array_mut);
        let files = files.into_iter().flatten();
        let kept = attached::keep(self.1.as_deref(), files)?;
        let tx = self.0.transaction()?;
        let existing=tx.query_row("SELECT session_id,type FROM session_inbox WHERE id=?1 UNION ALL SELECT session_id,type FROM session_message WHERE id=?1",[mid],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?;
        if let Some((owner, kind)) = existing {
            if owner != sid || kind != "user" {
                return Ok(None);
            }
            let raw=tx.query_row("SELECT data FROM event WHERE aggregate_id=? AND type='session.inbox.enqueued' AND json_extract(data,'$.id')=? ORDER BY seq DESC LIMIT 1",params![sid,mid],|r|r.get::<_,String>(0))?;
            let item = serde_json::from_str(&raw).map_err(|_| rusqlite::Error::InvalidQuery)?;
            return Ok(Some(Admission {
                item,
                enqueued: None,
                noted: None,
            }));
        }
        // Going on from there leaves what followed behind.
        let noted = revert::commit(&tx, sid)?;
        // What waited since the work was cut short follows this one, which is what the user sent now.
        if resume {
            let held = "UPDATE session_inbox SET wake_on_restart=1 WHERE session_id=? AND type='user' AND wake_on_restart=?";
            tx.execute(held, params![sid, HELD])?;
        }
        let mut admission = enqueue(&tx, sid, mid, "user", &payload, delivery, resume)?;
        admission.noted = noted;
        if let Some(recorded) = &admission.enqueued {
            attached::link(&tx, sid, mid, recorded.seq, &kept)?;
        }
        tx.commit()?;
        Ok(Some(admission))
    }

    /// A message the user did not write. Without `resume` it waits for the next prompt, even across a
    /// restart.
    pub fn admit_notice(
        &mut self,
        sid: &str,
        mid: &str,
        payload: &Value,
        resume: bool,
    ) -> Result<Admission> {
        let tx = self.0.transaction()?;
        let admission = enqueue(&tx, sid, mid, "synthetic", payload, "steer", resume)?;
        tx.commit()?;
        Ok(admission)
    }

    /// The same from a client, under its own name, so that asking twice adds it once. Nothing when the
    /// name belongs to something else.
    pub fn admit_synthetic(
        &mut self,
        sid: &str,
        mid: &str,
        payload: &Value,
        delivery: &str,
        resume: bool,
    ) -> Result<Option<Admission>> {
        let tx = self.0.transaction()?;
        let known = "SELECT session_id,type FROM session_inbox WHERE id=?1 UNION ALL SELECT session_id,type FROM session_message WHERE id=?1";
        let known = tx.query_row(known, [mid], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        });
        if let Some((owner, kind)) = known.optional()? {
            if owner != sid || kind != "synthetic" {
                return Ok(None);
            }
            let raw = "SELECT data FROM event WHERE aggregate_id=? AND type='session.inbox.enqueued' AND json_extract(data,'$.id')=? ORDER BY seq DESC LIMIT 1";
            let raw = tx.query_row(raw, params![sid, mid], |row| row.get::<_, String>(0))?;
            let item = serde_json::from_str(&raw).map_err(|_| rusqlite::Error::InvalidQuery)?;
            return Ok(Some(Admission {
                item,
                enqueued: None,
                noted: None,
            }));
        }
        let admission = enqueue(&tx, sid, mid, "synthetic", payload, delivery, resume)?;
        tx.commit()?;
        Ok(Some(admission))
    }

    /// Adds a skill to the conversation, also while the model works.
    pub fn activate_skill(&mut self, sid: &str, mut body: Value) -> Result<(Recorded, Value)> {
        let tx = self.0.transaction()?;
        let at = now();
        body["sessionID"] = json!(sid);
        let recorded = event(&tx, sid, "session.skill.activated", at, &body)?;
        let mid = recorded.message();
        let row = json!({"skill":body["id"],"name":body["name"],"text":body["text"],"time":{"created":at}});
        message(&tx, sid, &mid, "skill", recorded.seq, at, row)?;
        tx.commit()?;
        Ok((recorded, body))
    }

    /// Gives the conversation the agent and model the message about to be delivered was sent with:
    /// a queued one could not change them for the work it waited behind. `mid` names a message that
    /// no longer waits its turn.
    pub fn take_choice(&mut self, sid: &str, mid: Option<&str>) -> Result<Vec<(Recorded, Value)>> {
        let next = match mid {
            Some(mid) => self
                .0
                .query_row(
                    "SELECT payload FROM session_inbox WHERE session_id=? AND id=? AND type='user'",
                    [sid, mid],
                    |row| row.get::<_, String>(0),
                )
                .optional()?,
            None => {
                if revert::staged(&self.0, sid)?.is_some()
                    || compaction::due(&self.0, sid, true)?.is_some()
                {
                    return Ok(vec![]);
                }
                let items = waiting(&self.0, &ordering(), sid)?.into_iter();
                let mut items = items.filter(|item| item.3 == "user");
                items.next().map(|item| item.1)
            }
        };
        let Some(payload) = next else {
            return Ok(vec![]);
        };
        let payload: Value =
            serde_json::from_str(&payload).map_err(|_| rusqlite::Error::InvalidQuery)?;
        let sent = &payload["metadata"];
        let own = &sent["model"];
        let model = own["providerID"].as_str().zip(own["modelID"].as_str());
        let model = model.map(|(provider, id)| {
            let variant = own["variant"].as_str().unwrap_or("default");
            json!({"providerID":provider,"id":id,"variant":variant})
        });
        let agent = sent["agent"].as_str();
        if agent.is_none() && model.is_none() {
            return Ok(vec![]);
        }
        self.switch_native(sid, agent, model.as_ref())
    }

    pub fn next_native(&mut self, sid: &str, guidance: Option<&Guidance>) -> Result<Option<Step>> {
        let tx = self.0.transaction()?;
        // Until the user keeps or gives up what was taken back.
        if revert::staged(&tx, sid)?.is_some() {
            return Ok(None);
        }
        let asked = compaction::due(&tx, sid, true)?;
        let waiting = match &asked {
            Some(_) => vec![],
            None => waiting(&tx, &ordering(), sid)?,
        };
        // A skill the user activated is something to act on until a run ends after it.
        let activated = "SELECT 1 FROM session_message WHERE session_id=?1 AND type='skill' AND seq>(SELECT coalesce(max(seq),0) FROM session_message WHERE session_id=?1 AND type='idle')";
        if asked.is_none() && waiting.is_empty() && !tx.prepare_cached(activated)?.exists([sid])? {
            return Ok(None);
        }
        let at = now();
        let mut noted = Vec::new();
        if let Some(mid) = &asked {
            noted.extend(compaction::deliver(&tx, sid, mid, at)?);
        } else if let Some(guidance) = guidance {
            noted.extend(instructions::sync(&tx, sid, guidance)?);
        }
        let mut delivered = Vec::new();
        for item in waiting {
            let last = item.3 == "user";
            delivered.push(deliver(&tx, sid, item, at)?);
            if last {
                break;
            }
        }
        let started = event(&tx, sid, "session.execution.started", at, &json!({}))?;
        recovery::claim(&tx, sid, at)?;
        // When it last answered stays, so that a reply nobody saw is still one to read.
        tx.execute(
            "UPDATE session_v2 SET time_busy=?1,idle_outcome=NULL WHERE id=?2",
            params![at, sid],
        )?;
        tx.commit()?;
        let mut step = self.native_history(sid, guidance)?;
        step.noted = noted;
        step.compaction = asked;
        step.delivered = delivered;
        step.started = Some(started);
        Ok(Some(step))
    }

    pub fn added_instructions(&self, sid: &str) -> Result<Vec<String>> {
        instructions::added(&self.0, sid)
    }

    /// The conversation as the model reads it.
    pub fn native_history(&self, sid: &str, guidance: Option<&Guidance>) -> Result<Step> {
        let mut session = self
            .session(sid)?
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        let model = session["model"].take();
        let agent = session["agent"].as_str().unwrap_or("build").to_owned();
        let sources = guidance.map(|guidance| instructions::baseline(&self.0, sid, guidance));
        let sources = sources.transpose()?.unwrap_or_default();
        let texts = sources.iter().map(|(_, text)| text.as_str());
        let mut step = Step {
            guidance: texts.collect::<Vec<_>>().join("\n\n"),
            sources,
            ..Step::default()
        };
        // Claude Code is told a conversation in the exact order it had.
        let exact = model["providerID"] == claude::ID;
        let from = compaction::start(&self.0, sid)?;
        let told = instructions::epoch(&self.0, sid)?;
        for mut row in compaction::rows(&self.0, sid, from, i64::MAX)? {
            if row.kind == "compaction" {
                if row.seq == from {
                    let found = compaction::checkpoint(&self.0, sid, &row)?;
                    step.messages
                        .push(json!({"role":"user","content":found.text()}));
                    step.ids.push(row.id);
                    step.checkpoint = Some(found);
                    step.fresh = true;
                }
                continue;
            }
            // The baseline already says so.
            if row.kind == "system" && row.seq < told {
                continue;
            }
            step.fresh = false;
            let value = &mut row.data;
            if row.kind != "assistant" {
                let role = if row.kind == "system" {
                    "system"
                } else {
                    "user"
                };
                let (mut text, media) = attached::user(value);
                if row.kind == "location-switched" {
                    text = moves::told(value);
                }
                if row.kind == "shell" {
                    text = operations::told(value);
                }
                if text.is_empty() && media.is_empty() {
                    continue;
                }
                if row.kind == "user"
                    && let Some(notice) = peers::notice(&value["metadata"])
                {
                    step.messages.push(json!({"role":"user","content":notice}));
                    step.ids.push(row.id.clone());
                } else if row.kind == "user" && value["metadata"]["steered"] == true {
                    step.messages.push(json!({"role":"user","content":STEERED}));
                    step.ids.push(row.id.clone());
                }
                let mut told = json!({"role":role,"content":text});
                if !media.is_empty() {
                    told["media"] = media.into();
                }
                step.messages.push(told);
                step.ids.push(row.id);
                continue;
            }
            if let Some(native) = value.get_mut("replay") {
                step.replay.insert(step.messages.len(), native.take());
            }
            let parts = value["content"].as_array().map_or(&[][..], Vec::as_slice);
            let texts = parts.iter().filter(|part| part["type"] == "text");
            let texts = texts.filter_map(|part| part["text"].as_str());
            let texts = texts.filter(|text| !text.trim().is_empty());
            let mut text = texts.collect::<Vec<_>>().join("\n\n");
            let mut tools = parts
                .iter()
                .filter(|part| part["type"] == "tool")
                .collect::<Vec<_>>();
            // A reply that failed is asked for again, unless its calls ran.
            let error = &value["error"];
            if !error.is_null()
                && error["type"] != "aborted"
                && tools.iter().all(|part| part["time"]["ran"].is_null())
            {
                text.clear();
                tools.clear();
            }
            if text.is_empty()
                && tools.is_empty()
                && !step.replay.contains_key(&step.messages.len())
            {
                continue;
            }
            let mut turn = json!({"role":"assistant","content":text});
            if !tools.is_empty() {
                turn["tool_calls"] = tools.iter().map(|part| json!({"id":part["id"],"type":"function","function":{"name":part["name"],"arguments":part["state"]["input"].to_string()}})).collect();
            }
            step.messages.push(turn);
            if exact {
                let aborted = error["type"] == "aborted" || value["finish"] == "steered";
                let own = json!({"content":parts,"aborted":aborted});
                step.stored.insert(step.messages.len() - 1, own);
            }
            let count = |name: &Value| name.as_u64().unwrap_or_default();
            let used = &value["tokens"];
            let read = count(&used["input"])
                + count(&used["cache"]["read"])
                + count(&used["cache"]["write"]);
            // Another provider counts and replays differently.
            if read > 0 && value["model"]["providerID"] == model["providerID"] {
                step.measured = Some(Measured {
                    tokens: read + count(&used["output"]) + count(&used["reasoning"]),
                    next: step.messages.len(),
                    same: value["model"] == model && value["agent"] == *agent,
                });
            }
            step.messages.extend(tools.iter().map(|part| {
                let mut told =
                    json!({"role":"tool","tool_call_id":part["id"],"content":result_text(part)});
                if part["state"]["status"] == "error" {
                    told["failed"] = json!(true);
                }
                let media = attached::returned(part);
                if !media.is_empty() {
                    told["media"] = media.into();
                }
                told
            }));
            step.ids.resize(step.messages.len(), row.id);
        }
        self.load(&mut step.messages)?;
        step.model = model;
        step.agent = agent;
        Ok(step)
    }

    /// Commit one settled tool step: optional text, then every call with its result, then the
    /// instructions that apply to what the calls read, and what arrived meanwhile.
    pub fn native_tools(
        &mut self,
        sid: &str,
        mid: &str,
        settled: Settled,
        guidance: Option<&Guidance>,
    ) -> Result<Step> {
        let Settled {
            mut said,
            replay,
            notice,
            end,
            open,
        } = settled;
        let returned = said.content.iter_mut().flat_map(|part| {
            let content = part.pointer_mut("/state/content");
            let content = content.and_then(Value::as_array_mut).into_iter().flatten();
            content.filter(|item| item["type"] == "file")
        });
        let kept = attached::keep(self.1.as_deref(), returned)?;
        let tx = self.0.transaction()?;
        let at = now();
        let mut noted = facts(&tx, sid, mid, &said.content, at)?;
        let (agent, model) = speaker(&tx, sid)?;
        let mut seq = None;
        let calls = said.content.iter_mut();
        for part in calls.filter(|part| part["type"] == "tool") {
            if part["time"].is_null() {
                part["time"] = json!({"created":at,"completed":at});
            }
            let body = json!({"id":mid,"part":part});
            let recorded = event(&tx, sid, "session.tool.completed", at, &body)?;
            seq = Some(recorded.seq);
        }
        let mut body =
            json!({"agent":agent,"model":model,"time":said.times(at),"content":said.content});
        end.describe(&mut body, "tool-calls");
        if let Some(native) = replay {
            body["replay"] = native;
        }
        let seq = seq.ok_or(rusqlite::Error::InvalidQuery)?;
        message(&tx, sid, mid, "assistant", seq, at, body)?;
        attached::link(&tx, sid, mid, seq, &kept)?;
        let (ended, spent) = usage::step(&tx, sid, mid, "tool-calls", &end, at)?;
        noted.push(ended);
        if let Some(notice) = notice {
            noted.push(synthetic(&tx, sid, notice, at)?);
        }
        tx.commit()?;
        let mut step = self.advance(sid, guidance, noted, open)?;
        step.spent = Some(spent);
        Ok(step)
    }

    /// The conversation as it goes on, with what arrived meanwhile when `open`.
    pub(super) fn advance(
        &mut self,
        sid: &str,
        guidance: Option<&Guidance>,
        mut noted: Vec<(Recorded, Value)>,
        open: bool,
    ) -> Result<Step> {
        let tx = self.0.transaction()?;
        if open && moves::due(&tx, sid, false)?.is_some() {
            // What follows belongs to the other folder.
            return Ok(Step {
                handoff: true,
                noted,
                ..Step::default()
            });
        }
        let at = now();
        if let Some(guidance) = guidance {
            noted.extend(instructions::sync(&tx, sid, guidance)?);
        }
        let asked = match open {
            true => compaction::due(&tx, sid, false)?,
            false => None,
        };
        let mut delivered = Vec::new();
        if let Some(mid) = &asked {
            noted.extend(compaction::deliver(&tx, sid, mid, at)?);
        } else if open {
            let before = moves::BEFORE;
            let steers = format!(
                "SELECT id,payload,time_created,type FROM session_inbox WHERE session_id=?1 AND delivery='steer' AND type<>'compaction' AND {before} ORDER BY enqueued_seq"
            );
            for mut item in waiting(&tx, &steers, sid)? {
                if item.3 == "user" {
                    item.1 = steered(&item.1)?;
                }
                delivered.push(deliver(&tx, sid, item, at)?);
            }
        }
        tx.commit()?;
        let mut step = self.native_history(sid, guidance)?;
        step.noted = noted;
        step.delivered = delivered;
        step.compaction = asked;
        Ok(step)
    }

    /// Records an answer of a run that may go on.
    pub fn answer_native(&mut self, sid: &str, answer: Answer) -> Result<Step> {
        let tx = self.0.transaction()?;
        let (noted, spent) = say(&tx, sid, answer, now())?;
        tx.commit()?;
        Ok(Step {
            noted,
            spent: Some(spent),
            ..Step::default()
        })
    }

    pub fn finish_native(
        &mut self,
        sid: &str,
        outcome: &str,
        answer: Option<Answer>,
        report: Option<&Report>,
        next: Next,
    ) -> Result<Finished> {
        let tx = self.0.transaction()?;
        let at = now();
        let (mut noted, mut spent) = (Vec::new(), None);
        if let Some(answer) = answer {
            let (said, totals) = say(&tx, sid, answer, at)?;
            noted.extend(said);
            spent = Some(totals);
        }
        noted.extend(compaction::abandon(&tx, sid)?);
        let mut again = None;
        if next == Next::Restart {
            again = resume::again(&tx, sid, None, "")?;
        }
        if next == Next::Held || (next == Next::Restart && again.is_none()) {
            noted.extend(hold(&tx, sid, at)?);
        }
        let ended = idle(&tx, sid, outcome, at)?;
        let told = match report {
            Some(report) => subagents::report(&tx, sid, report)?,
            None => None,
        };
        tx.commit()?;
        Ok(Finished {
            ended,
            noted,
            spent,
            told,
            again: again.and_then(|(root, told)| told.map(|told| (root, told))),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::Usage;

    #[test]
    fn restart_preserves_pending_messages_without_replaying_work() {
        let profile = tempfile::tempdir().unwrap();
        let dir = profile.path();
        let path = dir.join("interactive.sqlite");
        let mut store = Store::interactive(&path, dir, dir).unwrap();
        let sid = "ses_1";
        store
            .create_native(sid, "example", &json!({"id":"model","providerID":"local"}))
            .unwrap();
        store
            .admit_native(sid, "msg_a", json!({"text":"alpha"}), "steer", true)
            .unwrap();
        store
            .admit_native(sid, "msg_b", json!({"text":"beta"}), "queue", true)
            .unwrap();
        store
            .admit_native(sid, "msg_c", json!({"text":"gamma"}), "steer", true)
            .unwrap();
        let step = store.next_native(sid, None).unwrap().unwrap();
        assert_eq!(step.messages.len(), 1);
        assert_eq!(step.messages[0]["content"], "alpha");
        drop(store);
        let other = tempfile::tempdir().unwrap();
        assert!(Store::interactive(&path, dir, other.path()).is_err());
        let mut reopened = Store::interactive(&path, dir, dir).unwrap();
        // After too many crashes in a row, what waited behind the lost work stays there, until the user
        // sends one of them.
        let tried = "UPDATE session_v2 SET resume_attempts=?";
        reopened.0.execute(tried, [resume::TRIES]).unwrap();
        assert!(reopened.recover_native().unwrap().is_empty());
        assert!(reopened.next_native(sid, None).unwrap().is_none());
        assert_eq!(reopened.inbox(sid).unwrap().len(), 2);
        assert!(
            reopened
                .redeliver_native(sid, "msg_c", true)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            reopened.session(sid).unwrap().unwrap()["idle_outcome"],
            "interrupted"
        );
        let step = reopened.next_native(sid, None).unwrap().unwrap();
        assert_eq!(step.messages.len(), 2);
        assert_eq!(step.messages[1]["content"], "gamma");
        reopened
            .finish_native(
                sid,
                "succeeded",
                Some(Answer {
                    mid: id("msg").unwrap(),
                    said: Said::text("ok"),
                    end: End {
                        usage: Usage {
                            cost: 0.5,
                            input: 3,
                            read: 2,
                            ..Usage::default()
                        },
                        ..End::default()
                    },
                }),
                None,
                Next::Follow,
            )
            .unwrap();
        let step = reopened.next_native(sid, None).unwrap().unwrap();
        assert_eq!(step.messages[3]["content"], "beta");
        assert!(reopened.inbox(sid).unwrap().is_empty());
        let named = reopened.naming(sid).unwrap().unwrap();
        assert_eq!((&*named.first, named.later.len()), ("alpha", 3));
        let totals = reopened.record_usage(sid, "title", &Usage::default());
        assert_eq!(totals.unwrap()["cost"], 0.5);
        assert_eq!(reopened.session(sid).unwrap().unwrap()["tokens_input"], 3);
        let renamed = json!({"title":"example"});
        reopened.edit_native(sid, &renamed).unwrap();
        // The user kept the name while another one was being found.
        assert!(reopened.name(sid, &named, "other").unwrap().is_none());
        let named = reopened.naming(sid).unwrap().unwrap();
        assert!(reopened.name(sid, &named, "other").unwrap().is_some());
    }

    #[test]
    fn never_migrate_an_existing_foreign_database() {
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path().join("interactive.sqlite");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE unrelated(id INTEGER PRIMARY KEY);")
            .unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(Store::interactive(&path, profile.path(), profile.path()).is_err());
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
}
