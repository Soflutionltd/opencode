//! The checkouts known of each project. Behaves as `packages/core/src/worktree.ts`.
use super::{Store, conversation::now};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub struct Known {
    pub directory: PathBuf,
    /// Who made it. Nobody made the main ones.
    pub strategy: Option<String>,
}

pub struct Owner {
    pub worktree: PathBuf,
    /// What the user runs in a new worktree.
    pub start: Option<String>,
}

fn add(db: &Connection, project: &str, item: &Known, replace: bool) -> Result<bool> {
    // What is found may be given to who made it, but is never taken from another one.
    let folder = item.directory.to_string_lossy();
    Ok(db.execute("INSERT INTO worktree(project_id,directory,strategy,time_created) VALUES(?1,?2,?3,?4) ON CONFLICT(project_id,directory) DO UPDATE SET strategy=excluded.strategy WHERE ?5 OR (excluded.strategy IS NOT NULL AND strategy IS NULL)",params![project,folder,item.strategy,now(),replace])? > 0)
}

fn drop_one(db: &Connection, project: &str, directory: &Path) -> Result<bool> {
    let query = "DELETE FROM worktree WHERE project_id=? AND directory=?";
    Ok(db.execute(query, params![project, directory.to_string_lossy()])? > 0)
}

impl Known {
    pub fn public(&self) -> Value {
        let mut item = json!({"directory":self.directory});
        if let Some(strategy) = &self.strategy {
            item["strategy"] = json!(strategy);
        }
        item
    }
}

impl Store {
    pub fn project_owner(&self, project: &str) -> Result<Option<Owner>> {
        self.0
            .prepare_cached(
                "SELECT worktree,trim(json_extract(commands,'$.start')) FROM project WHERE id=?",
            )?
            .query_row([project], |row| {
                Ok(Owner {
                    worktree: PathBuf::from(row.get::<_, String>(0)?),
                    start: row
                        .get::<_, Option<String>>(1)?
                        .filter(|text| !text.is_empty()),
                })
            })
            .optional()
    }

    /// The latest first.
    pub fn worktrees(&self, project: &str) -> Result<Vec<Known>> {
        self.0
            .prepare_cached("SELECT directory,strategy FROM worktree WHERE project_id=? ORDER BY time_created DESC,directory")?
            .query_map([project], |row| {
                Ok(Known {
                    directory: PathBuf::from(row.get::<_, String>(0)?),
                    strategy: row.get(1)?,
                })
            })?
            .collect()
    }

    pub fn add_worktree(&mut self, project: &str, item: &Known) -> Result<()> {
        add(&self.0, project, item, true)?;
        Ok(())
    }

    pub fn drop_worktree(&mut self, project: &str, directory: &Path) -> Result<bool> {
        drop_one(&self.0, project, directory)
    }

    /// Notes what was found and what is gone. Whether anything changed.
    pub fn sync_worktrees(
        &mut self,
        project: &str,
        found: &[Known],
        gone: &[PathBuf],
    ) -> Result<bool> {
        let tx = self.0.transaction()?;
        let mut changed = false;
        for item in found {
            changed |= add(&tx, project, item, false)?;
        }
        for directory in gone {
            changed |= drop_one(&tx, project, directory)?;
        }
        tx.commit()?;
        Ok(changed)
    }
}
