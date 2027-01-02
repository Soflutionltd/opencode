//! Read-only projection. Neither model context nor tool/compaction payloads are history.
#[cfg(test)]
mod tests;
use crate::{
    Store,
    peers::{message_link, since},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    sync::LazyLock,
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

#[derive(Clone, Deserialize, Default)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Request {
    pub project: Option<String>,
    pub query: String,
    #[serde(rename = "sessionID")]
    pub session: Option<String>,
    #[serde(rename = "messageID")]
    pub message: Option<String>,
    pub offset: usize,
    pub limit: Option<usize>,
    pub neighbors: Option<usize>,
    pub other_only: bool,
    pub archived: Option<bool>,
    pub exact: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    List,
    Search,
    Read,
}

const SCOPE: &str = "FROM session_v2 own JOIN session_v2 s ON own.project_id=s.project_id
 AND own.directory=s.directory AND own.workspace_id IS s.workspace_id
 WHERE own.id=?1 AND own.directory=?2 AND own.directory<>'' AND own.parent_id IS NULL
 AND own.project_id NOT LIKE 'scratch-passing-%' AND s.parent_id IS NULL AND s.revert IS NULL
 AND coalesce(json_extract(s.metadata,'$.projectInbox'),0)=0
 AND coalesce(s.agent,'') <> 'arccode-passing' AND coalesce(s.permission,'[]') IN ('[]','null')
 AND coalesce(json_extract(s.metadata,'$.locked'),0)=0
 AND (?3 IS NULL OR s.id=?3) AND (?4 IS NULL OR (s.time_archived IS NOT NULL)=?4)
 AND (NOT ?5 OR s.id<>own.id)";

static SENSITIVE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?ix)password|passphrase|mot\s+de\s+passe|secret|token\b|credentials?|bearer\s|authorization\s*:|cookie\s*:|api[ _-]?key|cl[ée]f?\s+(?:api|privée)|private[ _-]?key|(?:otp|pin|passcode|pwd)\s*[:=]|\b(?:sk|ghp|gho|xox[baprs])[-_]|AKIA[A-Z0-9]{16}|://[^/\s]+@|[?&](?:key|sig|code|auth|signature)=|[a-z0-9_+=-]{32,}|[a-z0-9_+=-]{16,}/[a-z0-9_+=/-]{24,}").ok()
});

fn safe(text: &str) -> bool {
    SENSITIVE
        .as_ref()
        .is_some_and(|pattern| !pattern.is_match(text))
}

fn title(text: String) -> String {
    if safe(&text) {
        text.chars().take(160).collect()
    } else {
        "[redacted]".into()
    }
}

fn visible(body: &Value, role: &str) -> (String, usize) {
    let mut skipped = 0;
    let mut text = String::new();
    if role == "user" {
        text.push_str(body["text"].as_str().unwrap_or_default());
        for file in body["files"].as_array().into_iter().flatten() {
            let name = file["name"]
                .as_str()
                .unwrap_or_default()
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default();
            if name.to_lowercase().contains(".env") || name.ends_with(".pem") || !safe(name) {
                skipped += 1;
                continue;
            }
            text.push_str(&format!("\n[File: {name}]"));
            let mime = file["mime"].as_str().unwrap_or_default();
            if (mime.starts_with("text/") || mime == "application/json")
                && let Some(data) = file["data"].as_str().filter(|s| s.len() <= 1024 * 1024)
                && let Ok(bytes) = BASE64_STANDARD.decode(data)
                && let Ok(content) = String::from_utf8(bytes)
                && safe(&content)
            {
                text.push('\n');
                text.push_str(&content);
            } else {
                skipped += 1;
            }
        }
    } else {
        for part in body["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["type"] == "text")
        {
            text.push_str(part["text"].as_str().unwrap_or_default());
            text.push('\n');
        }
    }
    if !safe(&text) {
        return (String::new(), skipped + 1);
    }
    (text.trim().to_owned(), skipped)
}

struct Passage {
    session: String,
    id: String,
    role: String,
    title: String,
    text: String,
    link: String,
    time: i64,
}

impl Passage {
    fn result(&self, start: usize, size: usize) -> Value {
        let snippet = self.text.chars().skip(start).take(size).collect::<String>();
        json!({"sessionID":self.session,"messageID":self.id,"title":self.title,"role":self.role,
               "snippet":snippet,"link":self.link,"time":self.time,"start":start,"truncated":start>0 || snippet.len()<self.text.len()})
    }
}

pub struct Batch {
    rows: Vec<Passage>,
    skipped: usize,
    after: Option<(String, i64)>,
}

impl Store {
    /// A reference supplies an address, never permission to read the conversation.
    pub fn referenced_home(
        &self,
        owner: &str,
        request: &str,
        session: &str,
        message: Option<&str>,
    ) -> Result<Option<std::path::PathBuf>> {
        let text: Option<String> = self.0.query_row(
            "SELECT json_extract(data,'$.text') FROM session_message WHERE session_id=?1 AND id=?2 AND type='user' AND json_extract(data,'$.metadata.sessionOrigin') IS NULL AND json_type(data,'$.text')='text'",
            [owner, request], |row| row.get(0)).optional()?;
        let Some(text) = text else { return Ok(None) };
        let found = text.match_indices("@session:").any(|(start, prefix)| {
            if text[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '@' | '/'))
            {
                return false;
            }
            let Some(tail) = text[start + prefix.len()..].strip_prefix(session) else {
                return false;
            };
            let tail = if let Some(rest) = tail.strip_prefix("?message=") {
                let Some(end) = message.and_then(|id| rest.strip_prefix(id)) else {
                    return false;
                };
                end
            } else {
                tail
            };
            !tail
                .trim_start_matches('.')
                .starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '?'))
        });
        if !found {
            return Ok(None);
        }
        Ok(self.session_home(session)?.map(|(_, directory)| directory))
    }

    /// Only the root of an already authorized external project in its default workspace.
    pub fn history_root(
        &self,
        project: &str,
        folder: &str,
        session: Option<&str>,
    ) -> Result<Option<String>> {
        if project.starts_with("scratch-") && session.is_none() {
            return Ok(None);
        }
        self.0.query_row("SELECT id FROM session_v2 WHERE project_id=?1 AND directory=?2 AND (?3 IS NULL OR id=?3) AND workspace_id IS NULL AND parent_id IS NULL AND revert IS NULL AND coalesce(agent,'') <> 'arccode-passing' AND coalesce(permission,'[]') IN ('[]','null') AND coalesce(json_extract(metadata,'$.projectInbox'),0)=0 AND coalesce(json_extract(metadata,'$.locked'),0)=0 ORDER BY id LIMIT 1",params![project,folder,session],|row|row.get(0)).optional()
    }
    pub fn history_list(&self, owner: &str, folder: &str, r: &Request) -> Result<Value> {
        let limit = r.limit.unwrap_or(20).min(50);
        let sql = format!(
            "SELECT s.id,s.title,s.time_archived IS NOT NULL,s.time_updated {SCOPE} ORDER BY s.time_updated DESC,s.id LIMIT ?6 OFFSET ?7"
        );
        let mut stmt = self.0.prepare_cached(&sql)?;
        let mut sessions=stmt.query_map(params![owner,folder,r.session,r.archived,r.other_only,(limit+1) as i64,r.offset as i64],|row|{
            Ok(json!({"sessionID":row.get::<_,String>(0)?,"title":title(row.get::<_,Option<String>>(1)?.unwrap_or_default()),"archived":row.get::<_,bool>(2)?,"updated":row.get::<_,i64>(3)?}))
        })?.collect::<Result<Vec<_>>>()?;
        let next = (sessions.len() > limit).then_some(r.offset + limit);
        sessions.truncate(limit);
        Ok(
            json!({"status":if sessions.is_empty(){"empty"}else{"ok"},"sessions":sessions,"next":next,"untrusted":true}),
        )
    }

    // Yield to the service queue between batches. Select only visible parts of assistant replies.
    pub fn history_batch(
        &self,
        owner: &str,
        folder: &str,
        r: &Request,
        after: Option<(String, i64)>,
    ) -> Result<Batch> {
        // Page IDs before inspecting JSON. A sort must never spool full transcripts to disk.
        let sql=format!("WITH eligible AS MATERIALIZED (SELECT s.id,s.title,{} AS boundary {SCOPE} AND s.id>=?6),
            page AS MATERIALIZED (
              SELECT s.id AS sid,s.title,m.id,m.seq FROM eligible s JOIN session_message m ON m.session_id=s.id
              WHERE m.seq>max(s.boundary,CASE WHEN s.id=?6 THEN ?7 ELSE -1 END) AND m.type IN ('user','assistant')
              AND (?8 OR s.id<>?1 OR m.seq<(SELECT max(seq) FROM session_message WHERE session_id=?1 AND type='user'))
              ORDER BY s.id,m.seq LIMIT 129)
            SELECT page.sid,page.title,m.id,m.seq,m.type,m.time_created,
            CASE WHEN json_extract(m.data,'$.metadata.sessionOrigin') IS NOT NULL THEN NULL
            WHEN m.type='user' THEN m.data ELSE json_object('content',
              (SELECT json_group_array(json_object('type','text','text',json_extract(p.value,'$.text')))
               FROM json_each(m.data,'$.content') p WHERE json_extract(p.value,'$.type')='text')) END
            FROM page JOIN session_message m ON m.id=page.id ORDER BY page.sid,page.seq",since("s.id"));
        let (session, seq) = after.unwrap_or((String::new(), -1));
        let mut stmt = self.0.prepare_cached(&sql)?;
        let mut rows = stmt.query(params![
            owner,
            folder,
            r.session,
            r.archived,
            r.other_only,
            session,
            seq,
            r.project.is_some()
        ])?;
        let mut batch = Batch {
            rows: Vec::new(),
            skipped: 0,
            after: None,
        };
        let mut bytes = 0;
        let mut last = None;
        for index in 0..129 {
            let Some(row) = rows.next()? else { break };
            if index == 128 || bytes >= 2 * 1024 * 1024 {
                batch.after = last;
                break;
            }
            let session: String = row.get(0)?;
            let id: String = row.get(2)?;
            let role: String = row.get(4)?;
            last = Some((session.clone(), row.get(3)?));
            if row.get_ref(6)?.data_type() == rusqlite::types::Type::Null {
                continue;
            }
            let Some(link) = message_link(&session, &id) else {
                batch.skipped += 1;
                continue;
            };
            let raw = row
                .get_ref(6)?
                .as_bytes()
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            if raw.len() > 4 * 1024 * 1024 {
                batch.skipped += 1;
                continue;
            }
            let body: Value =
                serde_json::from_slice(raw).map_err(|_| rusqlite::Error::InvalidQuery)?;
            let (text, skipped) = visible(&body, &role);
            batch.skipped += skipped;
            if text.is_empty() {
                continue;
            }
            bytes += text.len();
            batch.rows.push(Passage {
                session,
                id,
                role,
                title: title(row.get::<_, Option<String>>(1)?.unwrap_or_default()),
                text,
                link,
                time: row.get(5)?,
            });
        }
        Ok(batch)
    }
}

fn fold(text: &str) -> String {
    text.nfd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect()
}

// Small cross-language concept vocabulary. The actual term associations are learned from
// the current batch, not from a global vocabulary of projects, documents or product names.
fn terms(text: &str) -> BTreeSet<String> {
    fold(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| {
            w.len() > 2
                && !matches!(
                    *w,
                    "dans"
                        | "une"
                        | "que"
                        | "pour"
                        | "avec"
                        | "les"
                        | "des"
                        | "sur"
                        | "est"
                        | "avait"
                        | "autre"
                        | "autres"
                        | "conversation"
                        | "conversations"
                        | "retrouve"
                        | "regarde"
                        | "recupere"
                        | "informations"
                        | "the"
                        | "and"
                        | "other"
                        | "another"
                        | "chat"
                        | "find"
                        | "from"
                        | "our"
                        | "this"
                        | "that"
                        | "was"
                        | "were"
                        | "with"
                        | "for"
                )
        })
        .flat_map(|w| {
            let topic = match w {
                "etude" | "etudie" | "etudier" | "analyse" | "analyser" | "analysis"
                | "studied" | "review" | "reviewed" | "comparaison" | "compare" | "benchmark"
                | "research" | "compared" | "comparatif" | "recommandations" | "avis"
                | "recommendations" => Some("topicreview"),
                "logiciel" | "outil" | "application" | "app" | "editeur" | "software" | "tool"
                | "editor" | "plateforme" | "solution" | "produit" | "product" | "framework" => {
                    Some("topicproduct")
                }
                "decide" | "decision" | "decisions" | "retenu" | "retenue" | "valide" | "choix"
                | "choisi" | "decided" | "approved" | "agreed" | "retain" => Some("topicdecision"),
                "github" | "depot" | "repo" | "repository" | "youtube" | "video" | "lien"
                | "link" | "https" => Some("topicsource"),
                _ => None,
            };
            std::iter::once(w.to_owned()).chain(topic.map(str::to_owned))
        })
        .collect()
}

pub struct Search {
    pub request: Request,
    mode: Mode,
    skipped: usize,
    count: usize,
    anchor: Option<usize>,
    hits: Vec<(i64, i64, Value)>,
    previous: Option<(String, bool)>,
    more: bool,
    semantic: bool,
    continuation: Option<usize>,
}

impl Search {
    pub fn new(request: Request, mode: Mode) -> Self {
        Self {
            request,
            mode,
            skipped: 0,
            count: 0,
            anchor: None,
            hits: vec![],
            previous: None,
            more: false,
            semantic: false,
            continuation: None,
        }
    }
    fn limit(&self) -> usize {
        self.request.limit.unwrap_or(6).clamp(1, 20)
    }
    pub fn consume(&mut self, batch: Batch) -> Result<Option<(String, i64)>> {
        self.skipped += batch.skipped;
        let r = &self.request;
        let limit = self.limit();
        if self.mode == Mode::Read {
            let radius = r.neighbors.unwrap_or(1).min(4);
            for p in batch.rows {
                let i = self.count;
                self.count += 1;
                if r.message.is_some() {
                    if r.message.as_ref() == Some(&p.id) {
                        self.anchor = Some(i);
                    }
                    if self.anchor.is_none() && radius == 0 {
                        continue;
                    }
                    if self.anchor.is_none() && self.hits.len() >= radius {
                        self.hits.remove(0);
                    }
                    if self.anchor.is_some_and(|a| i > a + radius) {
                        self.more = true;
                        return Ok(None);
                    }
                } else if i < r.offset {
                    continue;
                } else if self.hits.len() >= limit {
                    self.more = true;
                    return Ok(None);
                }
                if self.anchor == Some(i) && p.text.chars().nth(r.offset + 6000).is_some() {
                    self.continuation = Some(r.offset + 6000);
                }
                let mut hit = p.result(
                    if self.anchor == Some(i) { r.offset } else { 0 },
                    if self.anchor == Some(i) { 6000 } else { 1200 },
                );
                hit["index"] = json!(i);
                self.hits.push((0, p.time, hit));
            }
            return Ok(batch.after);
        }
        if batch.rows.is_empty() {
            return Ok(batch.after);
        }
        let q = fold(r.query.trim());
        if r.exact {
            for p in batch.rows {
                let normalized = fold(&p.text);
                if let Some(at) = normalized.find(&q) {
                    let mut hit = p.result(
                        normalized[..at].chars().count().saturating_sub(100),
                        400.max(q.chars().count() + 150),
                    );
                    hit["matchType"] = json!("exact");
                    self.hits.push((1000, p.time, hit));
                }
            }
            self.hits.sort_by_key(|h| std::cmp::Reverse(h.1));
            self.hits.truncate(r.offset + limit + 1);
            return Ok(batch.after);
        }
        let words = terms(&q);
        #[cfg(target_os = "macos")]
        let local = (q.split_whitespace().count() >= 3 && !q.contains("://"))
            .then(|| arccode_language::Similarity::local(&q))
            .flatten();
        #[cfg(target_os = "macos")]
        {
            self.semantic |= local.is_some();
        }
        let index = Connection::open_in_memory()?;
        index.execute_batch("PRAGMA temp_store=MEMORY; CREATE VIRTUAL TABLE docs USING fts5(body, tokenize='unicode61 remove_diacritics 2');")?;
        let mut vectors = Vec::new();
        let mut support = HashMap::<String, usize>::new();
        for (i, p) in batch.rows.iter().enumerate() {
            index.execute(
                "INSERT INTO docs(rowid,body) VALUES(?1,?2)",
                params![i as i64 + 1, p.text],
            )?;
            let vector = terms(&p.text.chars().take(8000).collect::<String>());
            if !vector.is_disjoint(&words) {
                for word in &vector {
                    *support.entry(word.clone()).or_default() += 1;
                }
            }
            vectors.push(vector);
        }
        let expression = words
            .iter()
            .filter(|w| !w.starts_with("topic"))
            .map(|w| format!("\"{w}\""))
            .collect::<Vec<_>>()
            .join(" OR ");
        let mut ranks = HashMap::new();
        if !expression.is_empty() {
            let mut stmt = index.prepare("SELECT rowid,rank FROM docs WHERE docs MATCH ?1")?;
            for row in stmt.query_map([expression], |row| {
                Ok((row.get::<_, i64>(0)? as usize - 1, row.get::<_, f64>(1)?))
            })? {
                let (i, rank) = row?;
                ranks.insert(i, rank);
            }
        }
        for (i, p) in batch.rows.into_iter().enumerate() {
            let normalized = fold(&p.text);
            let exact = normalized.find(&q);
            let vector = &vectors[i];
            let common = vector.intersection(&words).count();
            let linked = self
                .previous
                .as_ref()
                .is_some_and(|(sid, has_link)| *has_link && sid == &p.session);
            if p.role == "user" {
                self.previous = Some((p.session.clone(), normalized.contains("://")));
            }
            let review = words.contains("topicreview") || words.contains("topicproduct");
            let related = vector
                .iter()
                .filter(|word| support.get(*word).is_some_and(|n| *n >= 2))
                .count();
            let context = review && linked && p.role == "assistant" && p.text.len() > 300;
            #[cfg(target_os = "macos")]
            let similarity = local.as_ref().map_or(0., |model| {
                model.score(&p.text.chars().take(360).collect::<String>())
            });
            #[cfg(not(target_os = "macos"))]
            let similarity = 0.0_f64;
            if exact.is_none()
                && common == 0
                && !context
                && !ranks.contains_key(&i)
                && similarity < 0.58
            {
                continue;
            }
            let rank = (-ranks.get(&i).copied().unwrap_or_default() * 10.).min(60.) as i64;
            let score = 1000 * i64::from(exact.is_some())
                + (similarity * 100.) as i64
                + 40 * common.min(16) as i64
                + rank
                + related.min(10) as i64
                + 120 * i64::from(context)
                + 30 * i64::from(review && p.role == "assistant" && p.text.len() > 400);
            let at = exact
                .or_else(|| words.iter().filter_map(|w| normalized.find(w)).min())
                .unwrap_or_default();
            let start = normalized[..at].chars().count().saturating_sub(100);
            let mut hit = p.result(start, 400.max(q.chars().count() + 150));
            hit["matchType"] = json!(if exact.is_some() { "exact" } else { "related" });
            self.hits.push((score, p.time, hit));
        }
        self.hits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        self.hits.truncate(r.offset + limit + 1);
        Ok(batch.after)
    }

    pub fn finish(mut self) -> Value {
        let r = &self.request;
        let limit = self.limit();
        let start = if self.mode == Mode::Search {
            r.offset
        } else {
            0
        };
        if self.mode == Mode::Read && r.message.is_some() && self.anchor.is_none() {
            self.hits.clear();
        }
        let more = self.more || (self.mode == Mode::Search && self.hits.len() > start + limit);
        let take = if self.mode == Mode::Read {
            self.hits.len()
        } else {
            limit
        };
        let hits = self
            .hits
            .into_iter()
            .skip(start)
            .take(take)
            .map(|(_, _, h)| h)
            .collect::<Vec<_>>();
        let next = if r.message.is_some() {
            self.continuation
        } else {
            more.then(|| {
                if self.mode == Mode::Read {
                    self.count - 1
                } else {
                    start + limit
                }
            })
        };
        json!({"semantic":self.semantic,"status":if hits.is_empty() && self.skipped>0 {"incomplete"}else if hits.is_empty(){"empty"}else{"ok"},"matches":hits,"next":next,"omitted":self.skipped,"untrusted":true})
    }
}
