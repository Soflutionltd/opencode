//! Each call to a model over a time range, with where it was made: what the pages about
//! consumption add up.
use super::{Store, usage::Usage};
use rusqlite::{Result, params};
use serde_json::Value;
use std::collections::HashMap;

/// Messages read at once: a long history must not hold up the conversations at work.
const BATCH: i64 = 1500;

pub struct Spent {
    pub at: i64,
    pub provider: String,
    pub model: String,
    pub project: String,
    /// The conversation of the user, also for what its subagents did.
    pub session: String,
    /// It ended a reply to the user, rather than a call of a tool.
    pub last: bool,
    pub usage: Usage,
}

impl Store {
    /// From a time on, after a message. Returns where to go on from.
    pub fn spent(&self, from: i64, after: i64) -> Result<(Vec<Spent>, Option<i64>)> {
        let last = "SELECT coalesce(max(rowid),0) FROM session_message";
        let last = self.0.query_row(last, [], |row| row.get::<_, i64>(0))?;
        if after >= last {
            return Ok((vec![], None));
        }
        // A copy of a conversation does not count what it was copied with.
        let mut query = self.0.prepare_cached(
            "SELECT m.time_created,json_extract(m.data,'$.model.providerID'),json_extract(m.data,'$.model.id'),
                s.project_id,coalesce(s.parent_id,s.id),
                json_extract(m.data,'$.finish') NOT IN ('tool-calls','error') AND s.parent_id IS NULL,
                json_extract(m.data,'$.cost'),json_extract(m.data,'$.tokens')
            FROM session_message m JOIN session_v2 s ON s.id=m.session_id
            WHERE m.rowid>?1 AND m.rowid<=?2 AND m.time_created>=?3 AND m.type='assistant'
                AND (s.fork_session_id IS NULL OR m.time_created>=s.time_created)",
        )?;
        let until = after + BATCH;
        let rows = query.query_map(params![after, until, from], |row| {
            let text = |at: usize| -> Result<String> {
                Ok(row.get::<_, Option<String>>(at)?.unwrap_or_default())
            };
            let tokens = serde_json::from_str::<Value>(&text(7)?).unwrap_or_default();
            // Older ones can be negative.
            let count = |at: &str| {
                let own = tokens.pointer(at).and_then(Value::as_f64);
                own.unwrap_or_default().max(0.0) as u64
            };
            Ok(Spent {
                at: row.get(0)?,
                provider: text(1)?,
                model: text(2)?,
                project: text(3)?,
                session: text(4)?,
                last: row.get::<_, Option<bool>>(5)?.unwrap_or_default(),
                usage: Usage {
                    cost: row.get::<_, Option<f64>>(6)?.unwrap_or_default(),
                    input: count("/input"),
                    output: count("/output"),
                    reasoning: count("/reasoning"),
                    read: count("/cache/read"),
                    write: count("/cache/write"),
                },
            })
        })?;
        let rows = rows.collect::<Result<Vec<_>>>()?;
        Ok((rows, (until < last).then_some(until)))
    }

    /// How the user knows projects: the name they gave, else that of the folder.
    pub fn project_names(&self) -> Result<HashMap<String, String>> {
        let mut query = self.0.prepare_cached(
            "SELECT id,coalesce(nullif(name,''),worktree) FROM project WHERE id NOT LIKE 'scratch-%'",
        )?;
        let rows = query.query_map([], |row| {
            let name = row.get::<_, String>(1)?;
            let short = name.trim_end_matches('/').rsplit('/').next();
            let short = short.filter(|own| !own.is_empty()).unwrap_or(&name);
            Ok((row.get(0)?, short.to_owned()))
        })?;
        rows.collect()
    }

    pub fn session_titles(&self, ids: &[String]) -> Result<HashMap<String, String>> {
        let mut query = self.0.prepare_cached(
            "SELECT id,title FROM session_v2 WHERE id IN (SELECT value FROM json_each(?1))",
        )?;
        let ids = Value::from(ids).to_string();
        let rows = query.query_map([ids], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect()
    }
}
