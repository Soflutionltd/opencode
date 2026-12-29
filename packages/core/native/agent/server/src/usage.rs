//! What model calls consumed.
use super::{
    Store,
    conversation::{Recorded, event, now},
};
use rusqlite::{Connection, Result, params};
use serde_json::{Value, json};

/// The tokens of one model call and its price in dollars. No token is counted twice.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Usage {
    pub cost: f64,
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub read: u64,
    pub write: u64,
}

impl Usage {
    pub fn add(&mut self, other: &Self) {
        self.cost += other.cost;
        self.input += other.input;
        self.output += other.output;
        self.reasoning += other.reasoning;
        self.read += other.read;
        self.write += other.write;
    }

    pub fn tokens(&self) -> Value {
        json!({"input":self.input,"output":self.output,"reasoning":self.reasoning,
            "cache":{"read":self.read,"write":self.write}})
    }
}

/// Adds a call to the totals of its session, and returns them as clients read them.
pub(super) fn spend(db: &Connection, sid: &str, usage: &Usage) -> Result<Value> {
    let count = |tokens: u64| i64::try_from(tokens).unwrap_or(i64::MAX);
    db.prepare_cached("UPDATE session_v2 SET cost=cost+?2,tokens_input=tokens_input+?3,tokens_output=tokens_output+?4,tokens_reasoning=tokens_reasoning+?5,tokens_cache_read=tokens_cache_read+?6,tokens_cache_write=tokens_cache_write+?7 WHERE id=?1
        RETURNING cost,tokens_input,tokens_output,tokens_reasoning,tokens_cache_read,tokens_cache_write")?
        .query_row(
            params![sid, usage.cost, count(usage.input), count(usage.output), count(usage.reasoning), count(usage.read), count(usage.write)],
            |row| {
                Ok(json!({"sessionID":sid,"cost":row.get::<_, f64>(0)?,"tokens":{
                    "input":row.get::<_, i64>(1)?,"output":row.get::<_, i64>(2)?,"reasoning":row.get::<_, i64>(3)?,
                    "cache":{"read":row.get::<_, i64>(4)?,"write":row.get::<_, i64>(5)?}}}))
            },
        )
}

/// How a step ended, besides what it said.
#[derive(Default)]
pub struct End {
    pub usage: Usage,
    /// The trees of the project's files before (`start`) and after (`end`), and the `files` that differ.
    pub snapshot: Option<Value>,
    /// Why it was cut off.
    pub error: Option<Value>,
    /// Whether it left off to read a message, which is no failure.
    pub steered: bool,
}

impl End {
    fn finish<'a>(&self, finish: &'a str) -> &'a str {
        if self.steered { "steered" } else { finish }
    }

    /// Adds what its message keeps.
    pub(super) fn describe(&self, row: &mut Value, finish: &str) {
        row["finish"] = json!(if self.error.is_some() {
            "error"
        } else {
            self.finish(finish)
        });
        row["cost"] = json!(self.usage.cost);
        row["tokens"] = self.usage.tokens();
        for (name, value) in [("snapshot", &self.snapshot), ("error", &self.error)] {
            if let Some(value) = value {
                row[name] = value.clone();
            }
        }
    }
}

/// Records the end of a step of the conversation. Returns its public form, and the new totals.
pub(super) fn step(
    db: &Connection,
    sid: &str,
    mid: &str,
    finish: &str,
    end: &End,
    at: i64,
) -> Result<((Recorded, Value), Value)> {
    let usage = &end.usage;
    let mut body =
        json!({"sessionID":sid,"assistantMessageID":mid,"cost":usage.cost,"tokens":usage.tokens()});
    if let Some(seen) = &end.snapshot {
        for (name, own) in [("snapshot", "end"), ("files", "files")] {
            if !seen[own].is_null() {
                body[name] = seen[own].clone();
            }
        }
    }
    let kind = match &end.error {
        Some(error) => {
            body["error"] = error.clone();
            "session.step.failed"
        }
        None => {
            body["finish"] = json!(end.finish(finish));
            "session.step.ended"
        }
    };
    let recorded = event(db, sid, kind, at, &body)?;
    Ok(((recorded, body), spend(db, sid, usage)?))
}

impl Store {
    /// Counts a call beside the conversation, such as the one that names it.
    pub fn record_usage(&mut self, sid: &str, source: &str, usage: &Usage) -> Result<Value> {
        let tx = self.0.transaction()?;
        let body =
            json!({"sessionID":sid,"source":source,"cost":usage.cost,"tokens":usage.tokens()});
        event(&tx, sid, "session.usage.recorded", now(), &body)?;
        let totals = spend(&tx, sid, usage)?;
        tx.commit()?;
        Ok(totals)
    }
}
