//! Which tools the conversations called, and how each call ended. Read a few messages at a time: a
//! long history must not hold up the conversations at work.
use super::Store;
use rusqlite::{Result, params};
use serde::Deserialize;

/// Messages read at once.
const BATCH: i64 = 400;

/// One tool call that ended.
pub struct Call {
    /// When it was asked for, in milliseconds.
    pub at: i64,
    pub tool: String,
    pub failed: bool,
    /// What went wrong, as its kind and its message.
    pub kind: Option<String>,
    pub message: Option<String>,
    pub took: Option<i64>,
    /// The server and the tool a gateway was asked for.
    pub server: Option<String>,
    pub asked: Option<String>,
    /// The skill that was read.
    pub skill: Option<String>,
    /// The servers of a batch.
    pub batch: Vec<String>,
    /// What a program called.
    pub nested: Vec<Nested>,
}

#[derive(Deserialize)]
pub struct Nested {
    pub tool: String,
    #[serde(default)]
    pub status: String,
}

impl Store {
    /// The calls since a time, in one project or in all, after a message. Returns where to go on from.
    pub fn calls(
        &self,
        since: i64,
        project: Option<&str>,
        after: i64,
    ) -> Result<(Vec<Call>, Option<i64>)> {
        let last = self.0.query_row(
            "SELECT coalesce(max(rowid),0) FROM session_message",
            [],
            |row| row.get::<_, i64>(0),
        )?;
        if after >= last {
            return Ok((vec![], None));
        }
        let text = "substr(json_extract(p.value,'$.state.error.message'),1,600)";
        let query = format!(
            "SELECT m.time_created,json_extract(p.value,'$.name'),
                json_extract(p.value,'$.state.status'),json_extract(p.value,'$.state.error.type'),{text},
                json_extract(p.value,'$.time.completed')-coalesce(json_extract(p.value,'$.time.ran'),json_extract(p.value,'$.time.created')),
                json_extract(p.value,'$.state.input.server'),json_extract(p.value,'$.state.input.tool'),
                coalesce(json_extract(p.value,'$.state.input.arguments.name'),json_extract(p.value,'$.state.input.id')),
                (SELECT json_group_array(json_extract(own.value,'$.server')) FROM json_each(p.value,'$.state.input.calls') own WHERE own.type='object'),
                json_extract(p.value,'$.state.metadata.toolCalls')
            FROM session_message m JOIN session_v2 s ON s.id=m.session_id, json_each(m.data,'$.content') p
            WHERE m.rowid>?1 AND m.rowid<=?2 AND m.type='assistant' AND m.time_created>=?3
                AND (?4 IS NULL OR s.project_id=?4)
                AND p.type='object' AND json_extract(p.value,'$.type')='tool'
                AND json_extract(p.value,'$.state.status') IN ('completed','error')"
        );
        let until = after + BATCH;
        let mut query = self.0.prepare_cached(&query)?;
        let rows = query.query_map(params![after, until, since, project], |row| {
            // What a model wrote can be of any kind: only texts are kept.
            let own = |at: usize| {
                Ok::<_, rusqlite::Error>(row.get_ref(at)?.as_str().ok().map(str::to_owned))
            };
            let list = |at: usize| own(at).map(|text| text.unwrap_or_default());
            let batch = serde_json::from_str::<Vec<Option<String>>>(&list(9)?);
            Ok(Call {
                at: row.get(0)?,
                tool: own(1)?.unwrap_or_default(),
                failed: own(2)?.as_deref() == Some("error"),
                kind: own(3)?,
                message: own(4)?,
                took: row.get_ref(5)?.as_i64().ok(),
                server: own(6)?,
                asked: own(7)?,
                skill: own(8)?,
                batch: batch.unwrap_or_default().into_iter().flatten().collect(),
                nested: serde_json::from_str(&list(10)?).unwrap_or_default(),
            })
        })?;
        let rows = rows.collect::<Result<Vec<_>>>()?;
        Ok((rows, (until < last).then_some(until)))
    }
}
