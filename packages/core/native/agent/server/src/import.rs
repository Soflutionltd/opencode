//! Copies the conversations of the main server, whose tables these are, to a new native profile. The
//! original is only read. What the native service cannot use is translated, and nothing is kept unless
//! every message arrived.
use super::{
    claude,
    conversation::{OPEN_PROFILE, adopt, now, prepare},
    encode,
};
use rusqlite::{Connection, OpenFlags, Result, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

/// What was copied.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    pub projects: i64,
    pub sessions: i64,
    pub messages: i64,
    pub accounts: i64,
    pub automations: i64,
    /// Messages that wait for their turn. They go with the next one the user sends.
    pub waiting: i64,
    /// Files beside the database.
    pub files: u64,
}

#[derive(Debug)]
pub enum Refused {
    /// The original or the new place is not what it should be.
    Invalid(String),
    Storage(rusqlite::Error),
    Files(io::Error),
}

impl From<rusqlite::Error> for Refused {
    fn from(error: rusqlite::Error) -> Self {
        Self::Storage(error)
    }
}

impl From<io::Error> for Refused {
    fn from(error: io::Error) -> Self {
        Self::Files(error)
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(reason) => out.write_str(reason),
            Self::Storage(error) => write!(out, "The database could not be copied: {error}"),
            Self::Files(error) => write!(out, "Files could not be copied: {error}"),
        }
    }
}

fn wrong(reason: impl Into<String>) -> Refused {
    Refused::Invalid(reason.into())
}

/// Deletes what an attempt that failed leaves.
struct Draft(PathBuf);

impl Drop for Draft {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn count(db: &Connection, query: &str) -> Result<i64> {
    db.query_row(query, [], |row| row.get(0))
}

/// The columns of every table, which tell whether another version of the main server made it.
fn columns(db: &Connection) -> Result<BTreeSet<(String, String)>> {
    db.prepare("SELECT m.name,c.name FROM sqlite_master m JOIN pragma_table_info(m.name) c WHERE m.type='table' AND m.name NOT LIKE 'sqlite_%'")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
}

fn decode(text: &str) -> Result<Value> {
    serde_json::from_str(text).map_err(|_| rusqlite::Error::InvalidQuery)
}

/// The parts of a reply are rows of their own there, and in the message here. Calls that never ended
/// are closed. Returns whether anything changed.
fn assemble(reply: &mut Value, stored: Vec<Value>) -> bool {
    let mut changed = !stored.is_empty();
    let mut parts = stored;
    if let Some(own) = reply["content"].as_array_mut() {
        parts.append(own);
    }
    for part in &mut parts {
        let status = part["state"]["status"].as_str();
        if part["type"] != "tool" || matches!(status, Some("completed" | "error")) {
            continue;
        }
        changed = true;
        let state = &mut part["state"];
        if !state["input"].is_object() {
            // Cut off while the model still wrote it.
            let text = state["input"].as_str().unwrap_or_default();
            state["input"] = serde_json::from_str(text)
                .ok()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
        }
        state["status"] = json!("error");
        state["error"] = json!({"type":"aborted","message":"Tool execution interrupted"});
    }
    if reply["finish"].is_null() && reply["error"].is_null() {
        changed = true;
        reply["finish"] = json!("error");
        reply["error"] = json!({"type":"aborted","message":"Step interrupted"});
        if reply["time"]["completed"].is_null() {
            reply["time"]["completed"] = reply["time"]["created"].clone();
        }
    }
    reply["content"] = parts.into();
    changed
}

/// Makes a message of the main server one of these. Returns whether anything changed.
pub(super) fn settle(kind: &str, own: &mut Value, stored: Vec<Value>) -> bool {
    match kind {
        "assistant" => assemble(own, stored),
        "shell" if own["metadata"]["background"] != true => {
            // Here the model is told of a command by a message beside it, which these do not have.
            own["metadata"]["imported"] = json!(true);
            if own["status"] == "running" {
                own["status"] = json!("killed");
            }
            true
        }
        _ => false,
    }
}

fn translate(db: &Connection) -> Result<()> {
    let mut stored = db.prepare(
        "SELECT data FROM session_part WHERE message_id=? AND session_id=? ORDER BY ordinal",
    )?;
    let mut write = db.prepare("UPDATE session_message SET data=? WHERE id=?")?;
    let mut messages = db.prepare(
        "SELECT id,session_id,type,data FROM session_message WHERE type IN ('assistant','shell')",
    )?;
    let messages = messages.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    // Rows cannot change under a query that reads them.
    for (id, sid, kind, data) in messages.collect::<Result<Vec<_>>>()? {
        let mut own = decode(&data)?;
        let parts = stored
            .query_map([&id, &sid], |row| row.get::<_, String>(0))?
            .map(|part| decode(&part?));
        if !settle(&kind, &mut own, parts.collect::<Result<_>>()?) {
            continue;
        }
        write.execute([own.to_string(), id])?;
    }
    db.execute_batch(
        "DELETE FROM session_part;
         -- The main server keeps when the last work began after it ended.
         UPDATE session_v2 SET time_suspended=coalesce(time_suspended,CASE WHEN time_busy>coalesce(time_idle,-1) THEN time_busy END),
            -- Nothing the other server left starts by itself here.
            resume_attempts=CASE WHEN time_suspended IS NOT NULL OR time_busy>coalesce(time_idle,-1) THEN 3 ELSE 0 END,doorbell=0;
         DELETE FROM job;
         UPDATE session_inbox SET wake_on_restart=0;",
    )
}

/// A message: its conversation, place and name, the number of its parts and the length of its text.
type Trace = (String, i64, String, usize, usize);

/// What the user sees of each message, whatever row it is in.
fn content(db: &Connection) -> Result<Vec<Trace>> {
    db.prepare("SELECT m.session_id,m.seq,m.id,
            coalesce(json_array_length(m.data,'$.content'),0)+(SELECT count(*) FROM session_part p WHERE p.message_id=m.id AND p.session_id=m.session_id),
            coalesce(length(json_extract(m.data,'$.text')),0)+coalesce(length(json_extract(m.data,'$.summary')),0)
                +coalesce((SELECT sum(coalesce(length(json_extract(c.value,'$.text')),0)+coalesce(length(json_extract(c.value,'$.state.content')),0)) FROM json_each(m.data,'$.content') c),0)
                +coalesce((SELECT sum(coalesce(length(json_extract(p.data,'$.text')),0)+coalesce(length(json_extract(p.data,'$.state.content')),0)) FROM session_part p WHERE p.message_id=m.id AND p.session_id=m.session_id),0)
         FROM session_message m ORDER BY m.session_id,m.seq")?
        .query_map([], |row| {
            let size = |index| row.get::<_, i64>(index).map(|size| size.unsigned_abs() as usize);
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, size(3)?, size(4)?))
        })?
        .collect()
}

/// Copies a folder, without what other programs could put there besides files.
fn copy(from: &Path, to: &Path) -> io::Result<u64> {
    let entries = match fs::read_dir(from) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    fs::create_dir_all(to)?;
    let mut files = 0;
    for entry in entries {
        let entry = entry?;
        let (kind, name) = (entry.file_type()?, entry.file_name());
        if kind.is_dir() {
            files += copy(&entry.path(), &to.join(name))?;
        } else if kind.is_file() && !name.as_encoded_bytes().ends_with(b".part") {
            fs::copy(entry.path(), to.join(name))?;
            files += 1;
        }
    }
    Ok(files)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The kept states of files are named after the repository there.
fn store(stores: &Path, folder: &Path) -> Option<PathBuf> {
    let real = folder.canonicalize();
    let mut tops = real.as_deref().unwrap_or(folder).ancestors();
    tops.find_map(|top| {
        let name = Sha1::digest(top.as_os_str().as_encoded_bytes());
        Some(stores.join(hex(&name))).filter(|store| store.join("HEAD").is_file())
    })
}

/// Here they are named after the folder the conversation works in.
pub fn kept(folder: &str) -> String {
    hex(&Sha256::digest(folder)[..10])
}

/// The database of the main server, only to read. One that was closed well has no log beside it, and
/// reading would have to create it: nobody writes then, and it is read as it is.
fn original(database: &Path) -> Result<Connection> {
    let mut log = database.as_os_str().to_owned();
    log.push("-wal");
    let read = OpenFlags::SQLITE_OPEN_READ_ONLY;
    if Path::new(&log).exists() {
        return Connection::open_with_flags(database, read);
    }
    let mut address = String::from("file:");
    for byte in database.as_os_str().as_encoded_bytes() {
        match byte {
            b'/' | b'-' | b'.' | b'_' => address.push(char::from(*byte)),
            byte if byte.is_ascii_alphanumeric() => address.push(char::from(*byte)),
            byte => address.push_str(&format!("%{byte:02X}")),
        }
    }
    address.push_str("?immutable=1");
    Connection::open_with_flags(address, read | OpenFlags::SQLITE_OPEN_URI)
}

/// Makes the native profile `dir` out of the database and files of the main server. With `whole`, it
/// takes over: accounts, automations and waiting messages come too. Both must not use them at once, as
/// renewed tokens replace each other.
pub fn import(database: &Path, files: &Path, dir: &Path, whole: bool) -> Result<Imported, Refused> {
    if !database.is_file() {
        return Err(wrong("There is no database to import"));
    }
    let target = dir.join("interactive.sqlite");
    if !dir.is_absolute() || !dir.is_dir() || dir.canonicalize()? == files.canonicalize()? {
        return Err(wrong("The new profile needs a folder of its own"));
    }
    let taken = [target.clone(), dir.join("blobs"), dir.join("snapshot")];
    if taken.iter().any(|path| path.symlink_metadata().is_ok()) {
        return Err(wrong("The new profile is already in use"));
    }
    let draft = Draft(dir.join("importing"));
    let _ = fs::remove_dir_all(&draft.0);
    fs::create_dir(&draft.0)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&draft.0, fs::Permissions::from_mode(0o700))?;
    }
    let path = draft.0.join("interactive.sqlite");
    let from = original(database)?;
    from.busy_timeout(std::time::Duration::from_secs(5))?;
    let model = Connection::open_in_memory()?;
    prepare(&model, OPEN_PROFILE)?;
    let (known, wanted) = (columns(&from)?, columns(&model)?);
    if let Some((table, column)) = wanted.difference(&known).next() {
        return Err(wrong(format!(
            "The conversations are from another version: {table}.{column} is missing"
        )));
    }
    // One consistent picture, even while the main server writes.
    let name = path
        .to_str()
        .ok_or_else(|| wrong("Unsupported folder name"))?;
    from.execute("VACUUM INTO ?", [name])?;
    drop(from);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    let mut db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON;")?;
    let before = content(&db)?;
    let tx = db.transaction()?;
    translate(&tx)?;
    if !whole {
        tx.execute_batch(
            "DELETE FROM credential; DELETE FROM automation; DELETE FROM session_inbox;",
        )?;
        claude::leave(&tx)?;
    }
    adopt(&tx, OPEN_PROFILE)?;
    if content(&tx)? != before {
        return Err(wrong("Some messages did not arrive"));
    }
    if tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(wrong("The conversations refer to missing ones"));
    }
    let sound: String = tx.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    if sound != "ok" {
        return Err(wrong("The database is damaged"));
    }
    let mut imported = Imported {
        projects: count(&tx, "SELECT count(*) FROM project")?,
        sessions: count(&tx, "SELECT count(*) FROM session_v2")?,
        messages: count(&tx, "SELECT count(*) FROM session_message")?,
        accounts: count(&tx, "SELECT count(*) FROM credential")?,
        automations: count(&tx, "SELECT count(*) FROM automation")?,
        waiting: count(&tx, "SELECT count(*) FROM session_inbox")?,
        files: 0,
    };
    // Tells where this came from, and when.
    let about = encode(&json!({"at":now(),"counts":imported}))?;
    tx.execute("INSERT INTO kv(key,value,time_created,time_updated) VALUES('native:import',?1,?2,?2) ON CONFLICT(key) DO UPDATE SET value=?1,time_updated=?2",params![about,now()])?;
    let places = tx
        .prepare("SELECT DISTINCT project_id,directory FROM session_v2")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<Vec<(String, String)>>>()?;
    tx.commit()?;
    db.execute_batch("VACUUM")?;
    db.close().map_err(|(_, error)| error)?;
    imported.files = copy(&files.join("blobs"), &draft.0.join("blobs"))?;
    for (project, folder) in places {
        let (from, to) = (files.join("snapshot"), draft.0.join("snapshot"));
        if let Some(store) = store(&from.join(&project), Path::new(&folder)) {
            imported.files += copy(&store, &to.join(project).join(kept(&folder)))?;
        }
    }
    // The database comes last: without it, the profile does not exist.
    for name in ["blobs", "snapshot", "interactive.sqlite"] {
        let own = draft.0.join(name);
        if own.exists() {
            fs::rename(own, dir.join(name))?;
        }
    }
    Ok(imported)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    fn message(db: &Connection, seq: i64, kind: &str, data: Value) {
        db.execute(
            "INSERT INTO session_message(id,session_id,type,seq,time_created,time_updated,data) VALUES('msg_'||?1,'ses_a',?2,?1,1,1,?3)",
            params![seq, kind, data.to_string()],
        )
        .unwrap();
    }

    fn part(db: &Connection, seq: i64, ordinal: i64, data: Value) {
        db.execute(
            "INSERT INTO session_part(message_id,session_id,ordinal,type,time_created,time_updated,data) VALUES('msg_'||?1,'ses_a',?2,?3,1,1,?4)",
            params![seq, ordinal, data["type"].as_str(), data.to_string()],
        )
        .unwrap();
    }

    fn main_server(files: &Path) -> PathBuf {
        let path = files.join("main ?é.db");
        let db = Connection::open(&path).unwrap();
        prepare(&db, 0).unwrap();
        // As the main server keeps it. Closed well, it leaves no log beside it.
        let mode = "PRAGMA journal_mode=WAL";
        let mode = db.query_row(mode, [], |row| row.get::<_, String>(0));
        assert_eq!(mode.unwrap(), "wal");
        db.execute_batch("DROP INDEX native_history; DROP INDEX native_inbox; DROP INDEX native_events;
            INSERT INTO project(id,worktree,time_created,time_updated,sandboxes) VALUES('p','/work',1,1,'[]');
            INSERT INTO credential(id,integration_id,label,value,active,time_created,time_updated) VALUES('cred_a','openai','Me','{}',1,1,1);
            INSERT INTO kv(key,value,time_created,time_updated) VALUES('CLAUDEsessions/ses_a','{}',1,1),('CLAUDEmodels','{}',1,1);
            INSERT INTO event_sequence(aggregate_id,seq) VALUES('ses_a',9);
            INSERT INTO session_v2(id,project_id,slug,directory,title,model,agent,version,time_created,time_updated,time_busy) VALUES('ses_a','p','a','/work','Old','{\"id\":\"m\",\"providerID\":\"openai\"}','build','1',1,1,5);
            INSERT INTO session_v2(id,project_id,slug,directory,title,model,agent,version,time_created,time_updated,time_busy,time_idle,idle_outcome) VALUES('ses_b','p','b','/work','Done','{\"id\":\"m\",\"providerID\":\"openai\"}','build','1',1,1,5,6,'succeeded');
            INSERT INTO session_inbox(id,session_id,type,payload,delivery,wake_on_restart,enqueued_seq,time_created) VALUES('msg_w','ses_a','user','{\"text\":\"next\"}','steer',1,9,1);".replace("CLAUDE", claude::PREFIX).as_str()).unwrap();
        let time = json!({"created":1});
        message(&db, 1, "user", json!({"text":"hello","time":time}));
        let model = json!({"id":"m","providerID":"openai"});
        let reply = |more: Value| {
            let mut reply = json!({"agent":"build","model":model,"time":time,"content":[]});
            let fields = more.as_object().unwrap().clone();
            reply.as_object_mut().unwrap().extend(fields);
            reply
        };
        message(&db, 2, "assistant", reply(json!({"finish":"stop"})));
        for (index, own) in [
            json!({"type":"reasoning","text":"hm"}),
            json!({"type":"text","text":"one"}),
            json!({"type":"tool","id":"c1","name":"read","state":{"status":"completed","input":{"path":"a"},"content":[{"type":"text","text":"file"}]}}),
            json!({"type":"tool","id":"c2","name":"read","state":{"status":"error","input":{},"error":{"type":"x","message":"no such file"}}}),
            json!({"type":"text","text":"two"}),
        ]
        .into_iter()
        .enumerate()
        {
            part(&db, 2, index as i64, own);
        }
        let shell = json!({"shellID":"sh","command":"ls","status":"exited","output":{"output":"a.txt"},"time":time});
        message(&db, 3, "shell", shell);
        let failed = json!({"error":{"type":"provider","message":"down"},"finish":"error"});
        message(&db, 4, "assistant", reply(failed));
        part(&db, 4, 0, json!({"type":"text","text":"half an ans"}));
        message(&db, 5, "assistant", reply(json!({})));
        let cut = json!({"type":"tool","id":"c3","name":"shell","state":{"status":"running","input":{"command":"x"}}});
        part(&db, 5, 0, cut);
        db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
        db.close().unwrap();
        for log in ["-wal", "-shm"] {
            let mut own = path.as_os_str().to_owned();
            own.push(log);
            let _ = fs::remove_file(own);
        }
        path
    }

    #[test]
    fn conversations_arrive_whole_and_can_go_on() {
        let (from, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (files, dir) = (from.path(), to.path());
        let path = main_server(files);
        fs::create_dir(files.join("blobs")).unwrap();
        fs::write(files.join("blobs/one"), "1").unwrap();
        fs::write(files.join("blobs/two.part"), "2").unwrap();
        assert_eq!(&fs::read(&path).unwrap()[18..20], [2, 2]);
        assert_eq!(fs::read_dir(files).unwrap().count(), 2);
        let before = fs::read(&path).unwrap();
        let imported = import(&path, files, dir, true).unwrap();
        assert_eq!(
            imported,
            Imported {
                projects: 1,
                sessions: 2,
                messages: 5,
                accounts: 1,
                automations: 0,
                waiting: 1,
                files: 1
            }
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!dir.join("importing").exists());

        let own = dir.join("interactive.sqlite");
        let mut store = Store::interactive_open(&own, dir, &[]).unwrap();
        // The work that was cut off is closed, and nothing starts by itself.
        assert!(store.recover_native().unwrap().is_empty());
        let ends = |sid: &str| {
            let query = "SELECT count(*) FROM session_message WHERE type='idle' AND session_id=?";
            let count = store.0.query_row(query, [sid], |row| row.get::<_, i64>(0));
            count.unwrap()
        };
        assert_eq!((ends("ses_a"), ends("ses_b")), (1, 0));
        assert_eq!(store.credentials().unwrap().len(), 1);
        assert!(store.next_native("ses_a", None).unwrap().is_none());
        store.redeliver_native("ses_a", "msg_w", true).unwrap();
        let step = store.next_native("ses_a", None).unwrap().unwrap();
        let told = step.messages.iter().map(|message| {
            let role = message["role"].as_str().unwrap();
            format!("{role}: {}", message["content"].as_str().unwrap())
        });
        assert_eq!(
            told.collect::<Vec<_>>(),
            [
                "user: hello",
                "assistant: one\n\ntwo",
                "tool: file",
                "tool: no such file",
                "user: The following shell command was executed by the user:\n\nCommand:\nls\n\nOutput:\na.txt",
                "assistant: ",
                "tool: Tool execution interrupted",
                "user: next"
            ]
        );

        // A trial must not write into the records Claude Code keeps for the main server.
        drop(store);
        let trial = tempfile::tempdir().unwrap();
        import(&path, files, trial.path(), false).unwrap();
        for (dir, kept) in [(dir, true), (trial.path(), false)] {
            let store = Store::interactive_open(&dir.join("interactive.sqlite"), dir, &[]).unwrap();
            let known = |key: &str| store.setting(key).unwrap().is_some();
            assert_eq!(known(&claude::record("ses_a", None)), kept);
            assert!(known(&claude::models()));
        }

        // Never over a profile that exists, nor from tables that are not known.
        assert!(import(&path, files, dir, true).is_err());
        let db = Connection::open(&path).unwrap();
        db.execute_batch("ALTER TABLE session_v2 RENAME COLUMN title TO name")
            .unwrap();
        drop(db);
        let other = tempfile::tempdir().unwrap();
        let refused = import(&path, files, other.path(), false).unwrap_err();
        assert!(refused.to_string().contains("session_v2.title is missing"));
        assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
    }
}
