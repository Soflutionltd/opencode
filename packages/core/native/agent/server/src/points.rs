//! What the agents left the user to decide, kept until it is answered or given up.
use super::{Store, conversation::now, kv};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::{Deserialize, Serialize};

const PREFIX: &str = "arccode:points:";
/// What follows every key that starts with the prefix.
const END: &str = "arccode:points;";

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Point {
    pub id: String,
    pub question: String,
    /// What has to be known to answer without reading the conversation again.
    #[serde(default)]
    pub context: String,
    #[serde(default)]
    pub options: Vec<String>,
    pub created: i64,
    /// The reply that raised it. Those kept before this was recorded have none.
    #[serde(rename = "messageID", default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Whether the user put it aside.
    #[serde(default)]
    pub later: bool,
    /// When it comes back by itself. Those put aside before this was recorded stay aside.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
}

/// A point with the conversation it comes from.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Placed {
    #[serde(rename = "sessionID")]
    pub session: String,
    pub title: String,
    pub directory: String,
    #[serde(flatten)]
    pub point: Point,
}

fn read(db: &Connection, sid: &str) -> Result<Vec<Point>> {
    let text = db
        .prepare_cached("SELECT value FROM kv WHERE key=?1||?2")?
        .query_row([PREFIX, sid], |row| row.get::<_, String>(0))
        .optional()?;
    let points = text.and_then(|text| serde_json::from_str(&text).ok());
    Ok(points.unwrap_or_default())
}

/// Forgets what a conversation that is gone left.
pub(super) fn forget(db: &Connection, sid: &str) -> Result<()> {
    kv::remove(db, &format!("{PREFIX}{sid}")).map(|_| ())
}

impl Store {
    pub fn points(&self, sid: &str) -> Result<Vec<Point>> {
        read(&self.0, sid)
    }

    /// Those of every conversation that is not archived, the newest first.
    pub fn all_points(&self) -> Result<Vec<Placed>> {
        let mut rows = self.0.prepare_cached(
            "SELECT s.id,s.title,s.directory,k.value FROM kv k JOIN session_v2 s ON s.id=substr(k.key,?3)
            WHERE k.key>=?1 AND k.key<?2 AND s.time_archived IS NULL",
        )?;
        let start = i64::try_from(PREFIX.len()).unwrap_or_default() + 1;
        let rows = rows.query_map(params![PREFIX, END, start], |row| {
            let text: String = row.get(3)?;
            let points = serde_json::from_str::<Vec<Point>>(&text).unwrap_or_default();
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, points))
        })?;
        let rows = rows.collect::<Result<Vec<(String, String, String, _)>>>()?;
        let today = now();
        let placed = rows
            .into_iter()
            .flat_map(|(session, title, directory, points)| {
                points.into_iter().map(move |mut point| {
                    if point.until.is_some_and(|until| until <= today) {
                        (point.later, point.until) = (false, None);
                    }
                    Placed {
                        session: session.clone(),
                        title: title.clone(),
                        directory: directory.clone(),
                        point,
                    }
                })
            });
        let mut placed = placed.collect::<Vec<_>>();
        placed.sort_by_key(|own| std::cmp::Reverse(own.point.created));
        Ok(placed)
    }

    /// Changes what a conversation left to decide. Gives what `change` gives.
    pub fn change_points<T>(
        &mut self,
        sid: &str,
        change: impl FnOnce(&mut Vec<Point>) -> T,
    ) -> Result<T> {
        let tx = self.0.transaction()?;
        let mut points = read(&tx, sid)?;
        let given = change(&mut points);
        if points.is_empty() {
            forget(&tx, sid)?;
        } else {
            let text = serde_json::to_string(&points).map_err(|_| rusqlite::Error::InvalidQuery)?;
            kv::set(&tx, &format!("{PREFIX}{sid}"), &text, now())?;
        }
        tx.commit()?;
        Ok(given)
    }
}
