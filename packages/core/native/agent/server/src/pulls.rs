//! The pull requests each conversation opened, found in what its tools answered.
use super::{Store, conversation::now, kv};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const PREFIX: &str = "arccode:pulls:";
/// What follows every key that starts with the prefix.
const END: &str = "arccode:pulls;";
/// Up to when the messages were read.
const READ: &str = "arccode:pulls";
const DAY: i64 = 86_400_000;
/// How far back a conversation that was never read is looked at, and how long one is followed.
const FOLLOWED: i64 = 14 * DAY;
const HOST: &str = "https://github.com/";

#[derive(Serialize, Deserialize, Default)]
struct Kept {
    urls: Vec<String>,
    /// Those the conversation was already put away for.
    #[serde(default)]
    settled: Vec<String>,
}

pub struct Opened {
    pub session: String,
    pub urls: Vec<String>,
    /// Whether it was put away for them before: the user brought it back.
    pub settled: bool,
}

fn read(db: &Connection, sid: &str) -> Result<Kept> {
    let text = db
        .prepare_cached("SELECT value FROM kv WHERE key=?1||?2")?
        .query_row([PREFIX, sid], |row| row.get::<_, String>(0))
        .optional()?;
    let kept = text.and_then(|text| serde_json::from_str(&text).ok());
    Ok(kept.unwrap_or_default())
}

fn write(db: &Connection, sid: &str, kept: &Kept) -> Result<()> {
    let text = serde_json::to_string(kept).map_err(|_| rusqlite::Error::InvalidQuery)?;
    kv::set(db, &format!("{PREFIX}{sid}"), &text, now()).map(|_| ())
}

/// Forgets those of a conversation that is gone.
pub(super) fn forget(db: &Connection, sid: &str) -> Result<()> {
    kv::remove(db, &format!("{PREFIX}{sid}")).map(|_| ())
}

/// The last address of a pull request in a text.
fn address(text: &str) -> Option<String> {
    text.rmatch_indices(HOST).find_map(|(at, _)| {
        let path = &text[at + HOST.len()..];
        let mut parts = path.splitn(4, '/');
        let (owner, name, kind) = (parts.next()?, parts.next()?, parts.next()?);
        let number = parts.next()?;
        let end = number.find(|own: char| !own.is_ascii_digit());
        let number = &number[..end.unwrap_or(number.len())];
        let plain = |own: &str| {
            let mut bytes = own.bytes();
            !own.is_empty() && bytes.all(|own| own.is_ascii_alphanumeric() || b"-_.".contains(&own))
        };
        let right = kind == "pull" && plain(owner) && plain(name) && !number.is_empty();
        right.then(|| format!("{HOST}{owner}/{name}/pull/{number}"))
    })
}

/// The pull requests a reply opened, with `gh` or with a tool of GitHub.
fn opened(message: &str) -> Vec<String> {
    let message = serde_json::from_str::<Value>(message).unwrap_or_default();
    let parts = message["content"].as_array().into_iter().flatten();
    let made = parts.filter(|part| {
        let input = &part["state"]["input"];
        let named = |own: &Value| {
            own.as_str()
                .is_some_and(|own| own.ends_with("create_pull_request"))
        };
        let command = input["command"].as_str().unwrap_or_default();
        part["type"] == "tool"
            && part["state"]["status"] == "completed"
            && (command.contains("gh pr create") || named(&part["name"]) || named(&input["tool"]))
    });
    let found = made.filter_map(|part| {
        let said = part["state"]["content"].as_array()?.iter();
        let said = said.filter_map(|own| own["text"].as_str());
        address(&said.collect::<Vec<_>>().join("\n"))
    });
    found.collect()
}

impl Store {
    /// Of the conversations that are not archived and were used lately. Those a subagent opened
    /// belong to the conversation it works for.
    pub fn opened_pulls(&mut self) -> Result<Vec<Opened>> {
        let tx = self.0.transaction()?;
        let at = now();
        let last = tx
            .prepare_cached("SELECT CAST(value AS INTEGER) FROM kv WHERE key=?1")?
            .query_row([READ], |row| row.get::<_, i64>(0))
            .optional()?;
        // A reply may have waited long for an approval before it opened one.
        let from = last.map_or(at - FOLLOWED, |last| last - DAY);
        let found = {
            let mut rows = tx.prepare_cached(
                "SELECT coalesce(s.parent_id,s.id),m.data FROM session_message m JOIN session_v2 s ON s.id=m.session_id
                WHERE m.time_created>=?1 AND m.type='assistant'
                AND (instr(m.data,'gh pr create')>0 OR instr(m.data,'create_pull_request')>0) ORDER BY m.time_created",
            )?;
            let rows = rows.query_map([from], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<Result<Vec<(String, String)>>>()?
        };
        for (sid, message) in found {
            let mut kept = read(&tx, &sid)?;
            let new = opened(&message).into_iter();
            let new = new.filter(|url| !kept.urls.contains(url));
            let new = new.collect::<Vec<_>>();
            if !new.is_empty() {
                kept.urls.extend(new);
                write(&tx, &sid, &kept)?;
            }
        }
        kv::set(&tx, READ, &at.to_string(), at)?;
        let start = i64::try_from(PREFIX.len()).unwrap_or_default() + 1;
        let all = {
            let mut rows = tx.prepare_cached(
                "SELECT s.id,k.value FROM kv k JOIN session_v2 s ON s.id=substr(k.key,?3)
                WHERE k.key>=?1 AND k.key<?2 AND s.time_archived IS NULL AND s.time_updated>=?4
                ORDER BY s.time_updated DESC",
            )?;
            let rows = rows.query_map(params![PREFIX, END, start, at - FOLLOWED], |row| {
                let text: String = row.get(1)?;
                let kept = serde_json::from_str::<Kept>(&text).unwrap_or_default();
                Ok(Opened {
                    session: row.get(0)?,
                    settled: kept.urls.iter().all(|url| kept.settled.contains(url)),
                    urls: kept.urls,
                })
            })?;
            rows.collect::<Result<Vec<_>>>()?
        };
        tx.commit()?;
        Ok(all)
    }

    /// Remembers that a conversation was put away for the pull requests it opened so far.
    pub fn settle_pulls(&mut self, sid: &str) -> Result<()> {
        let tx = self.0.transaction()?;
        let mut kept = read(&tx, sid)?;
        if !kept.urls.is_empty() {
            kept.settled.clone_from(&kept.urls);
            write(&tx, sid, &kept)?;
        }
        tx.commit()
    }
}
