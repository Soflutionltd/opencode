//! What the model still reads of a conversation, row by row, for the screen that shows what takes the
//! room. Nothing is changed and no file is opened: that screen asks often while work is under way.
use super::{
    Store, attached,
    compaction::{self, Checkpoint, Row},
    instructions::{self, Guidance, Seen},
};
use rusqlite::{OptionalExtension, Result};
use serde_json::Value;
use std::borrow::Cow;

pub struct Reading {
    pub model: Value,
    pub agent: String,
    /// The last thing recorded in the conversation.
    pub last: i64,
    pub compactions: u64,
    /// The summary the rows start with.
    pub checkpoint: Option<Checkpoint>,
    pub rows: Vec<Read>,
}

pub struct Read {
    pub row: Row,
    /// The files shown with it, each with its `bytes`, and `left` when newer ones took its place.
    pub media: Vec<Value>,
}

type Sources = Vec<(Cow<'static, str>, String)>;
type Render = fn(&str, Option<&Value>, Option<&Value>) -> Option<String>;

impl Guidance {
    /// What a conversation that has not begun would be told.
    pub fn whole(&self) -> Sources {
        let sources = self.sources.iter();
        let texts = sources.filter_map(|(key, seen)| match seen {
            Seen::Value(value) => Some((key.clone(), (self.render)(key, None, Some(value))?)),
            _ => None,
        });
        texts.collect()
    }
}

impl Store {
    /// What the model was told before the conversation, by what each part is about. Nothing before
    /// its first step.
    pub fn baseline(&self, sid: &str, render: Render) -> Result<Sources> {
        instructions::told(&self.0, sid, render)
    }

    /// Nothing when there is no such conversation.
    pub fn reading(&self, sid: &str) -> Result<Option<Reading>> {
        let Some(mut session) = self.session(sid)? else {
            return Ok(None);
        };
        let from = compaction::start(&self.0, sid)?;
        let told = instructions::epoch(&self.0, sid)?;
        let (mut checkpoint, mut rows) = (None, Vec::new());
        for row in compaction::rows(&self.0, sid, from, i64::MAX)? {
            if row.kind == "compaction" {
                if row.seq == from {
                    checkpoint = Some(compaction::checkpoint(&self.0, sid, &row)?);
                    rows.push(Read { row, media: vec![] });
                }
                continue;
            }
            if row.kind == "system" && row.seq < told {
                continue;
            }
            let media = match row.kind.as_str() {
                "assistant" => {
                    let parts = row.data["content"].as_array().into_iter().flatten();
                    parts.flat_map(attached::returned).collect()
                }
                _ => attached::user(&row.data).1,
            };
            rows.push(Read { row, media });
        }
        let mut media = rows.iter_mut().enumerate();
        let media = media.by_ref().flat_map(|(index, read)| {
            let own = read.media.iter_mut();
            own.map(move |item| (index, item))
        });
        self.weigh(media.collect())?;
        let one = |query: &str| {
            self.0
                .prepare_cached(query)?
                .query_row([sid], |row| row.get::<_, Option<i64>>(0))
                .optional()
        };
        let last = one("SELECT max(seq) FROM session_message WHERE session_id=?")?;
        let compactions = one(
            "SELECT count(*) FROM session_message WHERE session_id=? AND type='compaction' AND json_extract(data,'$.status')='completed'",
        )?;
        Ok(Some(Reading {
            model: session["model"].take(),
            agent: session["agent"].as_str().unwrap_or("build").to_owned(),
            last: last.flatten().unwrap_or_default(),
            compactions: compactions.flatten().unwrap_or_default().unsigned_abs(),
            checkpoint,
            rows,
        }))
    }
}
