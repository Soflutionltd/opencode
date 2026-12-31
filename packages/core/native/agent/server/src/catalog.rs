//! Project and session catalog for the standalone HTTP process.
use super::Store;
use rusqlite::{
    Connection, Error, OptionalExtension, Result, Row, params_from_iter, types::ValueRef,
};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::path::Path;

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Filter {
    pub directory: Option<String>,
    pub project: Option<String>,
    pub subpath: Option<String>,
    #[serde(rename = "workspaceID")]
    pub workspace: Option<String>,
    #[serde(rename = "parentID")]
    pub parent: Option<String>,
    #[serde(default)]
    pub roots: bool,
    pub archived: Option<bool>,
    pub search: Option<String>,
    #[serde(default)]
    pub ascending: bool,
    pub anchor: Option<Anchor>,
    pub limit: Option<i64>,
    /// Also those that are not kept.
    #[serde(default)]
    pub passing: bool,
}

#[derive(Deserialize)]
pub struct Anchor {
    pub id: String,
    pub time: i64,
    pub direction: Direction,
}
#[derive(Deserialize, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Previous,
    Next,
}

pub(super) fn row_value(row: &Row<'_>) -> Result<Value> {
    let mut fields = Map::new();
    for (index, key) in row.as_ref().column_names().enumerate() {
        let value = match row.get_ref(index)? {
            ValueRef::Null => continue,
            ValueRef::Integer(value) => Value::from(value),
            ValueRef::Real(value) => Value::from(value),
            ValueRef::Text(text)
                if matches!(
                    key,
                    "sandboxes"
                        | "commands"
                        | "fork_boundary"
                        | "payload"
                        | "metadata"
                        | "revert"
                        | "permission"
                        | "model"
                ) =>
            {
                serde_json::from_slice(text).map_err(|_| Error::InvalidQuery)?
            }
            ValueRef::Text(_) => Value::String(row.get(index)?),
            ValueRef::Blob(_) => return Err(Error::InvalidQuery),
        };
        fields.insert(key.into(), value);
    }
    Ok(Value::Object(fields))
}

// Do not read summary_diffs here. It can dwarf the entire public history page.
const FIELDS:&str="id,project_id,workspace_id,parent_id,fork_session_id,fork_boundary,directory,path,title,
    metadata,cost,tokens_input,tokens_output,tokens_reasoning,tokens_cache_read,tokens_cache_write,
    revert,permission,agent,model,time_created,time_updated,time_busy,time_idle,time_viewed,idle_outcome,time_archived";

impl Store {
    pub fn reader(path: &Path, data_dir: &Path) -> Result<Self> {
        if !data_dir.is_absolute() || !data_dir.is_dir() {
            return Err(Error::InvalidPath(data_dir.to_owned()));
        }
        match Self::open_reader(path, data_dir) {
            Err(error)
                if error.sqlite_error_code() == Some(rusqlite::ErrorCode::CannotOpen)
                    && path.is_file() =>
            {
                // macOS SQLite can refuse a closed WAL database after the last client
                // removed its sidecars. Let SQLite initialize its own locks, never
                // treat the live file as immutable or copy an incomplete journal.
                let bootstrap = Connection::open_with_flags(
                    path,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
                        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?;
                bootstrap.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")?;
                bootstrap.query_row("SELECT 1 FROM sqlite_schema LIMIT 1", [], |_| Ok(()))?;
                let reader = Self::open_reader(path, data_dir)?;
                drop(bootstrap);
                Ok(reader)
            }
            outcome => outcome,
        }
    }

    fn open_reader(path: &Path, data_dir: &Path) -> Result<Self> {
        use rusqlite::OpenFlags;
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(std::time::Duration::from_secs(3))?;
        db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")?;
        db.prepare(&format!("SELECT {FIELDS} FROM session_v2 LIMIT 0"))?;
        db.prepare("SELECT id,session_id,type,seq,time_created,time_updated,data FROM session_message LIMIT 0")?;
        db.prepare("SELECT message_id,session_id,ordinal,data FROM session_part LIMIT 0")?;
        db.prepare(PROJECTS)?;
        Ok(Self(db, Some(data_dir.join("blobs"))))
    }

    pub fn projects(&self, archived: bool) -> Result<Vec<Value>> {
        self.0
            .prepare_cached(PROJECTS)?
            .query_map([archived], row_value)?
            .collect()
    }
    /// The model of the last conversation used, leaving out subagents and archived ones.
    pub fn recent_model(&self) -> Result<Option<Value>> {
        self.0
            .prepare_cached("SELECT model FROM session_v2 WHERE parent_id IS NULL AND time_archived IS NULL AND model IS NOT NULL ORDER BY time_updated DESC LIMIT 1")?
            .query_row([], |row| row.get::<_, String>(0))
            .optional()
            .map(|text| text.and_then(|text| serde_json::from_str(&text).ok()))
    }
    /// The conversation it works for, and the one it was copied from.
    pub fn origin(&self, id: &str) -> Result<(Option<String>, Option<String>)> {
        let query = "SELECT parent_id,fork_session_id FROM session_v2 WHERE id=?";
        let mut query = self.0.prepare_cached(query)?;
        let found = query.query_row([id], |row| Ok((row.get(0)?, row.get(1)?)));
        Ok(found.optional()?.unwrap_or_default())
    }

    pub fn session_exists(&self, id: &str) -> Result<bool> {
        self.0
            .prepare_cached("SELECT 1 FROM session_v2 WHERE id=?")?
            .exists([id])
    }

    pub fn inbox(&self, id: &str) -> Result<Vec<Value>> {
        self.0
            .prepare_cached(
                "SELECT id,session_id AS sessionID,type,payload,delivery,time_created
                FROM session_inbox WHERE session_id=? ORDER BY enqueued_seq ASC",
            )?
            .query_map([id], row_value)?
            .collect()
    }

    pub fn session(&self, id: &str) -> Result<Option<Value>> {
        self.0
            .prepare_cached(&format!("SELECT {FIELDS} FROM session_v2 WHERE id=?"))?
            .query_row([id], row_value)
            .optional()
    }
    /// Only traverse links within the visible root's project, workspace and folder.
    pub fn phone_missions(&self, roots: &[Value]) -> Result<Vec<Value>> {
        let ids = roots
            .iter()
            .filter_map(|row| row["id"].as_str())
            .collect::<Vec<_>>();
        let query = "WITH RECURSIVE tree(id, root_id, project_id, directory, workspace_id) AS (
            SELECT id,id,project_id,directory,workspace_id FROM session_v2
            WHERE id IN (SELECT value FROM json_each(?)) AND parent_id IS NULL AND time_archived IS NULL
            AND (project_id NOT GLOB 'scratch-*' OR project_id GLOB 'scratch-code-*')
            UNION ALL
            SELECT child.id,tree.root_id,tree.project_id,tree.directory,tree.workspace_id
            FROM tree JOIN session_v2 child ON child.parent_id=tree.id AND child.time_archived IS NULL
            AND child.project_id=tree.project_id AND child.directory=tree.directory
            AND child.workspace_id IS tree.workspace_id)
            SELECT child.id,tree.root_id,child.parent_id,child.project_id,child.directory,child.title,
            child.model,child.time_updated,child.time_idle,child.time_viewed,child.idle_outcome
            FROM tree JOIN session_v2 child ON tree.id=child.id WHERE tree.id<>tree.root_id
            ORDER BY child.time_updated DESC,child.id DESC";
        self.0
            .prepare_cached(query)?
            .query_map([serde_json::json!(ids).to_string()], row_value)?
            .collect()
    }

    pub fn sessions(&self, filter: &Filter) -> Result<Vec<Value>> {
        let mut query = format!("SELECT {FIELDS} FROM session_v2 WHERE 1");
        let mut args = Vec::<rusqlite::types::Value>::new();
        for (column, value) in [
            ("directory", &filter.directory),
            ("project_id", &filter.project),
            ("workspace_id", &filter.workspace),
            ("parent_id", &filter.parent),
        ] {
            if let Some(value) = value {
                query.push_str(&format!(" AND {column}=?"));
                args.push(value.clone().into());
            }
        }
        if !filter.passing && filter.project.is_none() && filter.directory.is_none() {
            query.push_str(" AND project_id NOT GLOB 'scratch-passing-*'");
        }
        if filter.roots {
            query.push_str(" AND parent_id IS NULL");
        }
        if let Some(archived) = filter.archived {
            query.push_str(if archived {
                " AND time_archived IS NOT NULL"
            } else {
                " AND time_archived IS NULL"
            });
        }
        if let (Some(project), Some(subpath)) = (&filter.project, &filter.subpath) {
            if subpath.is_empty() {
                query.push_str(" AND (path='' OR (path IS NULL AND directory=(SELECT worktree FROM project WHERE id=?)))");
                args.push(project.clone().into());
            } else {
                query.push_str(" AND path=?");
                args.push(subpath.clone().into());
            }
        }
        if let Some(search) = filter.search.as_deref().filter(|s| !s.is_empty()) {
            query.push_str(" AND title GLOB ?");
            args.push(title_pattern(search).into());
        }
        let previous = filter
            .anchor
            .as_ref()
            .is_some_and(|a| matches!(a.direction, Direction::Previous));
        let asc = filter.ascending != previous;
        if let Some(anchor) = &filter.anchor {
            query.push_str(if asc {
                " AND (time_updated,id)>(?,?)"
            } else {
                " AND (time_updated,id)<(?,?)"
            });
            args.extend([anchor.time.into(), anchor.id.clone().into()]);
        }
        query.push_str(if asc {
            " ORDER BY time_updated ASC,id ASC"
        } else {
            " ORDER BY time_updated DESC,id DESC"
        });
        if let Some(limit) = filter.limit {
            if limit < 1 {
                return Err(Error::InvalidQuery);
            }
            query.push_str(" LIMIT ?");
            args.push(limit.into());
        }
        let mut rows = self
            .0
            .prepare_cached(&query)?
            .query_map(params_from_iter(args), row_value)?
            .collect::<Result<Vec<_>>>()?;
        if previous {
            rows.reverse();
        }
        Ok(rows)
    }
}

pub(super) const PROJECTS:&str="SELECT id,worktree,vcs,name,icon_url,icon_url_override,icon_color,time_created,time_updated,
    time_initialized,time_active,time_archived,sandboxes,commands FROM project
    WHERE id NOT LIKE 'scratch-%' AND (? OR time_archived IS NULL) ORDER BY time_active DESC,id ASC";

fn title_pattern(search: &str) -> String {
    let mut glob = String::from("*");
    for ch in search.chars() {
        match ch {
            '%' => glob.push('*'),
            '_' => glob.push('?'),
            '*' | '?' | '[' => glob.push_str(&format!("[{ch}]")),
            _ => {
                let mut cases = vec![ch];
                for mut form in [
                    ch.to_lowercase().to_string().chars(),
                    ch.to_uppercase().to_string().chars(),
                ] {
                    if let Some(first) = form.next()
                        && form.next().is_none()
                        && !cases.contains(&first)
                    {
                        cases.push(first);
                    }
                }
                if cases.len() == 1 {
                    glob.push(ch)
                } else {
                    glob.push('[');
                    glob.extend(cases);
                    glob.push(']');
                }
            }
        }
    }
    glob.push('*');
    glob
}
impl Store {
    pub fn bind_accounts(&mut self, bindings: &[(&str, Vec<u8>)]) -> Result<()> {
        let tx = self.0.transaction()?;
        Self::verify_accounts(&tx, bindings)?;
        tx.commit()
    }

    pub(super) fn verify_accounts(
        tx: &rusqlite::Transaction<'_>,
        bindings: &[(&str, Vec<u8>)],
    ) -> Result<()> {
        if bindings.is_empty() {
            return Ok(());
        }
        tx.execute_batch("CREATE TABLE IF NOT EXISTS native_account (provider TEXT PRIMARY KEY, profile BLOB NOT NULL UNIQUE)")?;
        for (provider, profile) in bindings {
            tx.execute("INSERT INTO native_account(provider,profile) VALUES(?,?) ON CONFLICT(provider) DO NOTHING",rusqlite::params![provider,profile])?;
            if !tx
                .prepare("SELECT 1 FROM native_account WHERE provider=? AND profile=?")?
                .exists(rusqlite::params![provider, profile])?
            {
                return Err(Error::InvalidQuery);
            }
        }
        Ok(())
    }

    pub fn update_native_project(&mut self, id: &str, patch: &Value) -> Result<Option<Value>> {
        let tx = self.0.transaction()?;
        let updated = tx.execute(
            "UPDATE project SET
            worktree=coalesce(json_extract(?1,'$.canonical'),worktree),
            name=nullif(coalesce(json_extract(?1,'$.name'),name),''),
            icon_color=nullif(coalesce(json_extract(?1,'$.icon.color'),icon_color),''),
            icon_url=nullif(coalesce(json_extract(?1,'$.icon.url'),icon_url),''),
            icon_url_override=nullif(coalesce(json_extract(?1,'$.icon.override'),icon_url_override),''),
            commands=CASE WHEN json_extract(?1,'$.commands.start')='' THEN NULL ELSE coalesce(json_extract(?1,'$.commands'),commands) END,
            time_updated=max(time_updated+1,cast(unixepoch('subsec')*1000 as integer))
            WHERE id=?2",
            rusqlite::params![patch.to_string(), id],
        )?;
        if updated == 0 {
            return Ok(None);
        }
        let row = tx.query_row(
            &format!("SELECT * FROM ({PROJECTS}) WHERE id=?2"),
            rusqlite::params![true, id],
            row_value,
        )?;
        tx.commit()?;
        Ok(Some(row))
    }
}
impl Store {
    /// Lock a session to the first observed external account. A fresh chat may use a different account.
    pub fn check_identity(&mut self, sid: &str, provider: &str, signature: &[u8]) -> Result<bool> {
        let tx = self.0.transaction()?;
        if signature.len() != 32 {
            return Err(Error::InvalidQuery);
        }
        tx.execute("UPDATE native_session_identity SET signature=?3 WHERE session_id=?1 AND provider=?2 AND length(signature)=0",rusqlite::params![sid,provider,signature])?;
        let matches=tx.prepare("SELECT 1 FROM native_session_identity WHERE session_id=? AND provider=? AND signature=?")?.exists(rusqlite::params![sid,provider,signature])?;
        tx.commit()?;
        Ok(matches)
    }
}
