//! Sessions that work for another one, and what they tell it when they are done.
use super::{
    Store,
    conversation::{Admission, Recorded, enqueue, event, id, message, now},
};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};

/// One session of a family.
pub struct Kin {
    pub id: String,
    pub parent: Option<String>,
    pub agent: String,
    pub title: String,
}

/// How the work of a subagent ended, for the session that started it.
pub struct Report {
    /// `completed`, `error` or `cancelled`.
    pub state: &'static str,
    pub body: String,
    /// Background work of the subagent that is still going, one line each.
    pub running: Vec<String>,
    /// Whether the other session answers now, or with its next prompt.
    pub resume: bool,
}

impl Report {
    /// The service ended before the work did.
    pub fn stopped() -> Self {
        Self {
            state: "cancelled",
            body: "The service stopped before the subagent finished. Call subagent again with this sessionID to continue its work.".into(),
            running: vec![],
            resume: false,
        }
    }
}

/// What a session is allowed as, besides the rules everyone has.
pub struct Standing {
    pub permissions: Value,
    pub agent: String,
    /// From the closest to the first.
    pub ancestors: Vec<String>,
}

pub(super) const LINK: &str = "session_v2 c JOIN session_v2 p ON p.id=c.parent_id
    AND c.project_id=p.project_id AND c.directory=p.directory AND c.workspace_id IS p.workspace_id";

/// The session this one works for, unless it still has something to do.
fn waiting(db: &Connection, sid: &str) -> Result<Option<Kin>> {
    db.prepare_cached(&format!("SELECT c.id,c.parent_id,coalesce(c.agent,'build'),coalesce(c.title,'') FROM {LINK} WHERE c.id=?1 AND p.time_archived IS NULL AND NOT EXISTS (SELECT 1 FROM session_inbox WHERE session_id=?1)"))?
        .query_row([sid], kin)
        .optional()
}

fn kin(row: &rusqlite::Row) -> Result<Kin> {
    Ok(Kin {
        id: row.get(0)?,
        parent: row.get(1)?,
        agent: row.get(2)?,
        title: row.get(3)?,
    })
}

/// Tells the session `sid` works for, in the transaction that ends the work, so neither is lost
/// without the other.
pub(super) fn report(
    db: &Connection,
    sid: &str,
    report: &Report,
) -> Result<Option<(String, Admission)>> {
    let Some(child) = waiting(db, sid)? else {
        return Ok(None);
    };
    let Some(parent) = child.parent else {
        return Ok(None);
    };
    let state = report.state;
    let (mut body, mut shown) = (report.body.clone(), state);
    if !report.running.is_empty() {
        body += &format!(
            "\n\nBackground work still running:\n{}",
            report.running.join("\n")
        );
        if state == "completed" {
            shown = "running";
        }
    }
    let title = child.title;
    let text = format!(
        "<background-result kind=\"subagent\" sessionID=\"{sid}\" state=\"{shown}\" description=\"{title}\">\n{body}\n</background-result>"
    );
    let payload = json!({"text":text,"description":title,
        "metadata":{"source":"subagent","childID":sid,"agent":child.agent,"state":state}});
    let told = enqueue(
        db,
        &parent,
        &id("msg")?,
        "synthetic",
        &payload,
        "steer",
        report.resume,
    )?;
    Ok(Some((parent, told)))
}

impl Store {
    pub fn is_child_of(&self, child: &str, parent: &str) -> Result<bool> {
        self.0.prepare_cached(&format!("SELECT EXISTS(SELECT 1 FROM {LINK} WHERE c.id=? AND p.id=? AND c.time_archived IS NULL AND p.time_archived IS NULL)"))?
            .query_row([child,parent], |row| row.get(0))
    }
    /// The session, then every session that works for it, directly or not.
    pub fn family(&self, sid: &str) -> Result<Vec<Kin>> {
        self.0
            .prepare_cached(&format!("WITH RECURSIVE family(id,depth) AS (SELECT ?1,0 UNION SELECT c.id,depth+1 FROM {LINK} JOIN family ON p.id=family.id) SELECT s.id,s.parent_id,coalesce(s.agent,'build'),coalesce(s.title,'') FROM family JOIN session_v2 s ON s.id=family.id ORDER BY depth,s.time_created"))?
            .query_map([sid], kin)?
            .collect()
    }

    /// The work under way of a session that works for another one, as clients list it.
    pub fn job(&self, sid: &str) -> Result<Option<Value>> {
        self.0
            .prepare_cached(&format!("SELECT c.id,c.parent_id,coalesce(c.agent,'build'),coalesce(c.title,''),coalesce(c.time_busy,c.time_updated) FROM {LINK} WHERE c.id=? AND c.id NOT GLOB 'ses_aut_*'"))?
            .query_row([sid], |row| {
                let started = row.get::<_, i64>(4)?;
                let Kin { id, parent, agent, title } = kin(row)?;
                Ok(json!({"kind":"subagent","id":id,"sessionID":parent,"status":"running",
                    "title":title,"time":{"started":started},"childSessionID":id,
                    "agent":agent,"description":title}))
            })
            .optional()
    }

    pub fn standing(&self, sid: &str) -> Result<Option<Standing>> {
        let found = self
            .0
            .prepare_cached("SELECT permission,coalesce(agent,'build') FROM session_v2 WHERE id=?")?
            .query_row([sid], |row| {
                Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?))
            })
            .optional()?;
        let Some((permissions, agent)) = found else {
            return Ok(None);
        };
        let permissions = permissions.map_or(Ok(Value::Null), |text| {
            serde_json::from_str(&text).map_err(|_| rusqlite::Error::InvalidQuery)
        })?;
        let ancestors = self
            .0
            .prepare_cached(&format!("WITH RECURSIVE line(id,depth) AS (SELECT ?1,0 UNION SELECT p.id,depth+1 FROM {LINK} JOIN line ON c.id=line.id WHERE depth<64) SELECT id FROM line WHERE depth>0 ORDER BY depth"))?
            .query_map([sid], |row| row.get(0))?
            .collect::<Result<_>>()?;
        Ok(Some(Standing {
            permissions,
            agent,
            ancestors,
        }))
    }

    /// Continues a session as another agent or with another model.
    pub fn switch_native(
        &mut self,
        sid: &str,
        agent: Option<&str>,
        model: Option<&Value>,
    ) -> Result<Vec<(Recorded, Value)>> {
        let tx = self.0.transaction()?;
        let (was, on) = tx.query_row(
            "SELECT coalesce(agent,'build'),model FROM session_v2 WHERE id=?",
            [sid],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )?;
        let on: Value = serde_json::from_str(&on).map_err(|_| rusqlite::Error::InvalidQuery)?;
        let mut changes = Vec::new();
        if let Some(agent) = agent.filter(|agent| *agent != was) {
            tx.execute(
                "UPDATE session_v2 SET agent=? WHERE id=?",
                params![agent, sid],
            )?;
            let body = json!({"agent":agent,"previous":was});
            changes.push(("session.agent.selected", "agent-switched", body));
        }
        if let Some(model) = model.filter(|model| **model != on) {
            tx.execute(
                "UPDATE session_v2 SET model=? WHERE id=?",
                params![model.to_string(), sid],
            )?;
            let body = json!({"model":model,"previous":on});
            changes.push(("session.model.selected", "model-switched", body));
        }
        let at = now();
        let mut records = Vec::new();
        for (kind, shown, mut body) in changes {
            let recorded = event(&tx, sid, kind, at, &body)?;
            let mut row = body.clone();
            row["time"] = json!({"created":at});
            message(&tx, sid, &recorded.message(), shown, recorded.seq, at, row)?;
            body["sessionID"] = json!(sid);
            records.push((recorded, body));
        }
        tx.commit()?;
        Ok(records)
    }
}
