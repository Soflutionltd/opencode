//! What naming a session needs, and the name it gets.
use super::{
    Store, attached,
    conversation::{Recorded, event, now},
};
use rusqlite::{OptionalExtension, Result, params};
use serde_json::{Value, json};

pub struct Subject {
    pub title: String,
    pub created: i64,
    pub parent: Option<String>,
    pub model: Value,
    /// The user's first message.
    pub first: String,
    /// What was said after it, by whom.
    pub later: Vec<(&'static str, String)>,
    /// The message the last reply expects, when its model wrote one.
    pub next: Option<String>,
    /// A name given after this point wins over the one being found.
    pub seq: i64,
}

impl Store {
    /// `None` until the user wrote something.
    pub fn naming(&self, sid: &str) -> Result<Option<Subject>> {
        let mut subject = self.subject(sid, false)?;
        if let Some(subject) = &mut subject {
            subject.later.retain(|(_, text)| !text.trim().is_empty());
        }
        Ok(subject)
    }

    /// Keep empty messages: a tool-only ending must not uncover an earlier question.
    pub fn exchange(&self, sid: &str) -> Result<Option<Subject>> {
        self.subject(sid, true)
    }

    fn subject(&self, sid: &str, latest: bool) -> Result<Option<Subject>> {
        let invalid = |_| rusqlite::Error::InvalidQuery;
        let found = self
            .0
            .prepare_cached("SELECT coalesce(title,''),time_created,parent_id,model,coalesce((SELECT seq FROM event_sequence WHERE aggregate_id=session_v2.id),0) FROM session_v2 WHERE id=?")?
            .query_row([sid], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get::<_, String>(3)?, row.get(4)?))
            })
            .optional()?;
        let Some((title, created, parent, model, seq)) = found else {
            return Ok(None);
        };
        let mut said = Vec::new();
        let mut next = None;
        let mut query = self.0.prepare_cached(if latest {
            "SELECT type,data FROM session_message WHERE session_id=?1 AND seq IN (
                (SELECT max(seq) FROM session_message WHERE session_id=?1 AND type='user'),
                (SELECT max(seq) FROM session_message WHERE session_id=?1 AND type IN ('user','assistant'))
            ) ORDER BY seq"
        } else {
            "SELECT type,data FROM session_message WHERE session_id=? AND type IN ('user','assistant') ORDER BY seq"
        })?;
        let mut rows = query.query([sid])?;
        while let Some(row) = rows.next()? {
            let user = row.get::<_, String>(0)? == "user";
            let data: Value = serde_json::from_str(&row.get::<_, String>(1)?).map_err(invalid)?;
            next = data["next"].as_str().filter(|_| !user).map(str::to_owned);
            if user {
                let mut text = data["text"].as_str().unwrap_or_default().to_owned();
                if text.trim().is_empty() {
                    let files = data["files"].as_array().into_iter().flatten();
                    text = files.map(attached::named).collect::<Vec<_>>().join("\n");
                }
                said.push(("User", text));
                continue;
            }
            let parts = data["content"].as_array().into_iter().flatten();
            let texts = parts.filter(|part| part["type"] == "text");
            let texts = texts.filter_map(|part| part["text"].as_str().map(str::trim));
            let text = texts.filter(|text| !text.is_empty()).collect::<Vec<_>>();
            said.push(("Assistant", text.join("\n")));
        }
        let Some(place) = said.iter().position(|(who, _)| *who == "User") else {
            return Ok(None);
        };
        let (_, first) = said.remove(place);
        Ok(Some(Subject {
            title,
            created,
            parent,
            model: serde_json::from_str(&model).map_err(invalid)?,
            first,
            later: said,
            next,
            seq,
        }))
    }

    /// Whether a session works for another one.
    pub fn works_for_another(&self, sid: &str) -> Result<bool> {
        let found = self
            .0
            .prepare_cached("SELECT parent_id IS NOT NULL FROM session_v2 WHERE id=?")?
            .query_row([sid], |row| row.get(0))
            .optional()?;
        Ok(found.unwrap_or_default())
    }

    /// Names a session, unless someone did since `subject` was read.
    pub fn name(
        &mut self,
        sid: &str,
        subject: &Subject,
        title: &str,
    ) -> Result<Option<(Recorded, Value)>> {
        let tx = self.0.transaction()?;
        let at = now();
        let free = "UPDATE session_v2 SET title=?1,time_updated=?2 WHERE id=?3 AND coalesce(title,'')=?4 AND NOT EXISTS (SELECT 1 FROM event WHERE aggregate_id=?3 AND seq>?5 AND type='session.renamed')";
        if title == subject.title
            || tx.execute(free, params![title, at, sid, subject.title, subject.seq])? == 0
        {
            return Ok(None);
        }
        let body = json!({"title":title});
        let recorded = event(&tx, sid, "session.renamed", at, &body)?;
        tx.commit()?;
        Ok(Some((recorded, json!({"sessionID":sid,"title":title}))))
    }
}
