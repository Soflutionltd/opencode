//! What the replies of a day were like, without a word of them: which model, how long, how they ended.
use super::Store;
use rusqlite::{Result, params};

/// Messages read at once: a long history must not hold up the conversations at work.
const BATCH: i64 = 400;

/// One call to a model that ended.
pub struct Step {
    pub provider: String,
    pub model: String,
    /// It ended a reply to the user, rather than a call of a tool.
    pub last: bool,
    /// Milliseconds until its first word, and until its end.
    pub wait: Option<i64>,
    pub took: Option<i64>,
}

pub enum Seen {
    Step(Step),
    /// How the work asked by the user ended: `succeeded`, `failed` or `interrupted`.
    Ended(String),
}

impl Store {
    /// From a time to another, after a message. Returns where to go on from.
    pub fn daily(&self, from: i64, to: i64, after: i64) -> Result<(Vec<Seen>, Option<i64>)> {
        let last = "SELECT coalesce(max(rowid),0) FROM session_message";
        let last = self.0.query_row(last, [], |row| row.get::<_, i64>(0))?;
        if after >= last {
            return Ok((vec![], None));
        }
        // A copy of a conversation does not count what it was copied with.
        let mut query = self.0.prepare_cached(
            "SELECT m.type='idle',json_extract(m.data,'$.outcome'),
                json_extract(m.data,'$.model.providerID'),json_extract(m.data,'$.model.id'),
                json_extract(m.data,'$.finish') NOT IN ('tool-calls','error') AND s.parent_id IS NULL,
                json_extract(m.data,'$.time.firstToken')-json_extract(m.data,'$.time.created'),
                json_extract(m.data,'$.time.completed')-json_extract(m.data,'$.time.created')
            FROM session_message m JOIN session_v2 s ON s.id=m.session_id
            WHERE m.rowid>?1 AND m.rowid<=?2 AND m.time_created>=?3 AND m.time_created<?4
                AND (s.fork_session_id IS NULL OR m.time_created>=s.time_created)
                AND (m.type='assistant' OR m.type='idle' AND s.parent_id IS NULL)",
        )?;
        let until = after + BATCH;
        let rows = query.query_map(params![after, until, from, to], |row| {
            let text = |at: usize| -> Result<String> {
                Ok(row.get::<_, Option<String>>(at)?.unwrap_or_default())
            };
            if row.get(0)? {
                return Ok(Seen::Ended(text(1)?));
            }
            let lasted = |at: usize| -> Result<Option<i64>> {
                Ok(row.get::<_, Option<i64>>(at)?.filter(|own| *own >= 0))
            };
            Ok(Seen::Step(Step {
                provider: text(2)?,
                model: text(3)?,
                last: row.get::<_, Option<bool>>(4)?.unwrap_or_default(),
                wait: lasted(5)?,
                took: lasted(6)?,
            }))
        })?;
        let rows = rows.collect::<Result<Vec<_>>>()?;
        Ok((rows, (until < last).then_some(until)))
    }
}
