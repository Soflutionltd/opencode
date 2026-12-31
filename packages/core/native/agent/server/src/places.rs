//! The projects the user's folders belong to. Behaves as `packages/core/src/project.ts`.
use super::{
    Store,
    catalog::{PROJECTS, row_value},
    conversation::{Recorded, event, now},
};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::path::{Path, PathBuf};

/// What the projects of chats that are not kept start with.
pub const PASSING: &str = "scratch-passing-";

/// The project of what is not in one.
const GLOBAL: &str = "global";

/// What a folder belongs to.
#[derive(Clone)]
pub struct Found {
    pub id: String,
    /// The name an earlier version gave it.
    pub previous: Option<String>,
    /// The top of this checkout.
    pub directory: PathBuf,
    /// The main checkout, when this one is linked to it.
    pub canonical: PathBuf,
    pub vcs: Option<&'static str>,
}

/// What clients are told once a project is known.
#[derive(Default)]
pub struct Known {
    /// The project, when something in it changed.
    pub updated: Option<Value>,
    pub resolved: Vec<(Recorded, Value)>,
}

pub fn hashed(text: &str) -> String {
    let bytes = Sha1::digest(text.as_bytes());
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The project of a folder nothing else names.
pub fn folder_id(directory: &Path) -> String {
    hashed(&format!("directory:{}", directory.display()))
}

fn text(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| rusqlite::Error::InvalidPath(path.to_owned()))
}

fn project(db: &Connection, id: &str) -> Result<Option<Value>> {
    db.prepare_cached(&format!("SELECT * FROM ({PROJECTS}) WHERE id=?2"))?
        .query_row(params![true, id], row_value)
        .optional()
}

/// Projects of plain folders that turned out to be inside this checkout.
fn adopted(db: &Connection, own: &str, root: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut query =
        db.prepare_cached("SELECT id,worktree FROM project WHERE vcs IS NULL AND id<>?")?;
    let plain = query
        .query_map([own], |row| {
            Ok((row.get(0)?, PathBuf::from(row.get::<_, String>(1)?)))
        })?
        .collect::<Result<Vec<(String, PathBuf)>>>()?;
    let marked = |folder: &&Path| {
        [".git", ".hg"]
            .iter()
            .any(|name| folder.join(name).exists())
    };
    let inside = plain.into_iter().filter(|(_, folder)| {
        folder.starts_with(root)
            && folder
                .ancestors()
                .find(marked)
                .is_some_and(|top| top.canonicalize().is_ok_and(|top| top == root))
    });
    Ok(inside.collect())
}

/// Conversations follow the folder they are in when it gets a new name: it did not move.
fn follow(db: &Connection, id: &str, directory: &Path, body: &Value) -> Result<()> {
    let taken = body["adopted"].as_array().into_iter().flatten();
    let taken = taken.filter_map(Value::as_str).collect::<Vec<_>>();
    let former = [body["previous"].as_str().unwrap_or(GLOBAL), GLOBAL];
    let mut query = db.prepare_cached("SELECT s.id,s.directory,s.project_id,p.worktree FROM session_v2 s JOIN project p ON p.id=s.project_id WHERE s.workspace_id IS NULL AND s.project_id<>?")?;
    let rows = query
        .query_map([id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<Vec<(String, String, String, String)>>>()?;
    for (sid, own, owner, canonical) in rows {
        let folder = match owner.as_str() {
            owner if taken.contains(&owner) => PathBuf::from(canonical),
            owner if former.contains(&owner) => PathBuf::from(own),
            _ => continue,
        };
        if let Ok(path) = folder.strip_prefix(directory) {
            db.execute(
                "UPDATE session_v2 SET project_id=?,path=? WHERE id=?",
                params![id, text(path)?, sid],
            )?;
        }
    }
    Ok(())
}

impl Store {
    /// Notes the project of a folder, and gives it the conversations that were already there.
    pub fn resolve_project(&mut self, found: &Found) -> Result<Known> {
        let tx = self.0.transaction()?;
        let at = now();
        let canonical = text(&found.canonical)?;
        let before = tx
            .prepare_cached("SELECT worktree,time_archived IS NOT NULL FROM project WHERE id=?")?
            .query_row([&found.id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
            })
            .optional()?;
        tx.execute("INSERT INTO project(id,worktree,vcs,time_created,time_updated,time_active,sandboxes) VALUES(?1,?2,?3,?4,?4,?4,'[]') ON CONFLICT(id) DO UPDATE SET vcs=excluded.vcs,time_updated=excluded.time_updated WHERE vcs IS NOT excluded.vcs",params![found.id,canonical,found.vcs,at])?;
        let mut known = Known::default();
        if let Some((former, archived)) = before {
            // Copies of a repository share their project. The first one stays while it exists.
            let gone = former != canonical && matches!(Path::new(&former).try_exists(), Ok(false));
            if gone {
                tx.execute(
                    "UPDATE project SET worktree=?,time_updated=? WHERE id=?",
                    params![canonical, at, found.id],
                )?;
            }
            if archived {
                tx.execute(
                    "UPDATE project SET time_archived=NULL WHERE id=?",
                    [&found.id],
                )?;
            }
            if gone || archived {
                known.updated = project(&tx, &found.id)?;
            }
        }
        if found.vcs.is_some() {
            let linked = found.directory != found.canonical;
            let linked = linked.then_some((&found.directory, Some("git")));
            for (directory, strategy) in [(&found.canonical, None)].into_iter().chain(linked) {
                let folder = text(directory)?;
                if tx.execute("INSERT INTO worktree(project_id,directory,strategy,time_created) VALUES(?,?,?,?) ON CONFLICT DO NOTHING",params![found.id,folder,strategy,at])? == 0 {
                    continue;
                }
                let real = directory
                    .canonicalize()
                    .unwrap_or_else(|_| directory.clone());
                let plain = folder_id(&real);
                let previous = found.previous.clone().unwrap_or(if found.id == plain {
                    GLOBAL.into()
                } else {
                    plain
                });
                let mut body = json!({"projectID":found.id,"directory":folder,"previous":previous});
                let adopted = adopted(&tx, &found.id, &real)?;
                if !adopted.is_empty() {
                    let names = adopted.into_iter().map(|(id, _)| id);
                    body["adopted"] = names.collect::<Vec<_>>().into();
                }
                let recorded = event(&tx, &found.id, "worktree.resolved", at, &body)?;
                follow(&tx, &found.id, directory, &body)?;
                known.resolved.push((recorded, body));
            }
        }
        tx.commit()?;
        Ok(known)
    }

    /// Notes that a project is in use, for the order of the list.
    pub fn activate_project(&mut self, id: &str) -> Result<Option<Value>> {
        self.0.execute(
            "UPDATE project SET time_active=? WHERE id=?",
            params![now(), id],
        )?;
        project(&self.0, id)
    }

    /// Puts away the projects whose folders are all gone, unless they were used after `cutoff`.
    /// Opening one again brings it back.
    pub fn sweep_projects(&mut self, cutoff: i64) -> Result<Vec<Value>> {
        let tx = self.0.transaction()?;
        let idle = tx
            .prepare("SELECT id,worktree FROM project WHERE time_archived IS NULL AND id<>'global' AND id NOT LIKE 'scratch-%' AND time_updated<?1 AND time_active<?1")?
            .query_map([cutoff], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<Vec<(String, String)>>>()?;
        // What cannot be read may come back, such as a disk that is not connected.
        let gone = |folder: &str| matches!(Path::new(folder).try_exists(), Ok(false));
        let mut changed = Vec::new();
        for (id, _) in idle.into_iter().filter(|(_, folder)| gone(folder)) {
            let left = tx
                .prepare_cached(
                    "SELECT directory,strategy IS NULL FROM worktree WHERE project_id=?",
                )?
                .query_map([&id], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<Vec<(String, bool)>>>()?;
            let left = left.into_iter().filter(|(folder, _)| !gone(folder));
            let left = left.collect::<Vec<_>>();
            // Only a checkout of its own can stand for the project.
            match left.iter().find(|(_, main)| *main) {
                Some((folder, _)) => tx.execute(
                    "UPDATE project SET worktree=?,time_updated=? WHERE id=?",
                    params![folder, now(), id],
                )?,
                None if left.is_empty() => tx.execute(
                    "UPDATE project SET time_archived=? WHERE id=?",
                    params![now(), id],
                )?,
                None => continue,
            };
            changed.extend(project(&tx, &id)?);
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Forgets the project of a chat that is not kept, once nothing works in it. Gives whether it did.
    pub fn close_passing(&mut self, project: &str) -> Result<bool> {
        let gone = "DELETE FROM project WHERE id=?1 AND id GLOB 'scratch-passing-*' AND NOT EXISTS (SELECT 1 FROM session_v2 WHERE project_id=?1)";
        Ok(self.0.execute(gone, [project])? > 0)
    }

    /// The chats that are not kept and that nobody used since `cutoff`.
    pub fn passed(&self, cutoff: i64) -> Result<Vec<String>> {
        self.0
            .prepare("SELECT id FROM session_v2 WHERE project_id GLOB 'scratch-passing-*' AND parent_id IS NULL AND max(time_updated,coalesce(time_busy,0),coalesce(time_idle,0),coalesce(time_viewed,0))<?")?
            .query_map([cutoff], |row| row.get(0))?
            .collect()
    }

    /// Erases every chat that is not kept: what the service left when it stopped.
    pub fn forget_passing(&mut self) -> Result<()> {
        for sid in self.passed(i64::MAX)? {
            self.remove_native(&sid)?;
        }
        self.0
            .execute("DELETE FROM project WHERE id GLOB 'scratch-passing-*'", [])?;
        Ok(())
    }

    /// The project of a conversation and the folder it works in.
    pub fn session_home(&self, id: &str) -> Result<Option<(String, PathBuf)>> {
        self.0
            .prepare_cached("SELECT project_id,directory FROM session_v2 WHERE id=?")?
            .query_row([id], |row| {
                Ok((row.get(0)?, PathBuf::from(row.get::<_, String>(1)?)))
            })
            .optional()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::Home;

    #[test]
    fn project_inbox_requires_the_approved_folder_and_default_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let mut store =
            Store::interactive_open(&dir.join("interactive.sqlite"), &dir, &[]).unwrap();
        let project = folder_id(&dir);
        let found = Found {
            id: project.clone(),
            previous: None,
            directory: dir.clone(),
            canonical: dir.clone(),
            vcs: None,
        };
        store.resolve_project(&found).unwrap();
        let home = Home {
            project: &project,
            directory: &dir,
            path: Some(""),
        };
        store
            .create_in_project(
                home,
                "ses_box",
                "",
                &json!({"providerID":"local","id":"chat"}),
                &json!({"metadata":{"projectInbox":true}}),
            )
            .unwrap();
        let folder = dir.to_str().unwrap();
        assert_eq!(
            store.project_inbox(&project, folder).unwrap().as_deref(),
            Some("ses_box")
        );
        assert!(store.project_inbox(&project, "another").unwrap().is_none());
        store
            .0
            .execute(
                "UPDATE session_v2 SET workspace_id='private' WHERE id='ses_box'",
                [],
            )
            .unwrap();
        assert!(store.project_inbox(&project, folder).unwrap().is_none());
    }

    #[test]
    fn child_work_stays_in_its_parents_location() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap();
        let mut store =
            Store::interactive_open(&dir.join("interactive.sqlite"), &dir, &[]).unwrap();
        let found = Found {
            id: folder_id(&dir),
            previous: None,
            directory: dir.clone(),
            canonical: dir.clone(),
            vcs: None,
        };
        store.resolve_project(&found).unwrap();
        let home = || Home {
            project: &found.id,
            directory: &dir,
            path: Some(""),
        };
        let model = json!({"providerID":"local","id":"chat"});
        store
            .create_in_project(home(), "ses_owner", "", &model, &json!({}))
            .unwrap();
        store
            .0
            .execute(
                "UPDATE session_v2 SET workspace_id='private' WHERE id='ses_owner'",
                [],
            )
            .unwrap();
        let attrs = json!({"parentID":"ses_owner"});
        let (child, _) = store
            .create_in_project(home(), "ses_task", "", &model, &attrs)
            .unwrap();
        assert_eq!(child["workspace_id"], "private");
        assert_eq!(store.family("ses_owner").unwrap().len(), 2);
        assert!(store.is_child_of("ses_task", "ses_owner").unwrap());
        assert!(store.job("ses_task").unwrap().is_some());
        for change in [
            "workspace_id=NULL",
            "workspace_id='private',directory='other'",
        ] {
            store
                .0
                .execute(
                    &format!("UPDATE session_v2 SET {change} WHERE id='ses_task'"),
                    [],
                )
                .unwrap();
            assert!(!store.is_child_of("ses_task", "ses_owner").unwrap());
            assert!(
                store
                    .create_in_project(home(), "ses_task", "", &model, &attrs)
                    .is_err()
            );
            assert_eq!(store.family("ses_owner").unwrap().len(), 1);
            assert!(
                store
                    .standing("ses_task")
                    .unwrap()
                    .unwrap()
                    .ancestors
                    .is_empty()
            );
            assert!(store.job("ses_task").unwrap().is_none());
            assert!(store.children_beside("ses_owner").unwrap().is_empty());
            assert!(
                crate::resume::again(&store.0, "ses_task", None, "private")
                    .unwrap()
                    .is_none()
            );
            assert!(
                crate::subagents::report(
                    &store.0,
                    "ses_task",
                    &crate::subagents::Report::stopped()
                )
                .unwrap()
                .is_none()
            );
        }
    }

    #[test]
    fn conversations_follow_their_folder_and_projects_come_and_go() {
        let data = tempfile::tempdir().unwrap();
        let data = data.path().canonicalize().unwrap();
        let folder = data.join("work");
        let inner = folder.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        let mut store =
            Store::interactive_open(&data.join("interactive.sqlite"), &data, &[]).unwrap();
        let plain = |directory: &Path| Found {
            id: folder_id(directory),
            previous: None,
            directory: directory.to_owned(),
            canonical: directory.to_owned(),
            vcs: None,
        };
        for (sid, directory) in [("ses_top", &folder), ("ses_inner", &inner)] {
            let found = plain(directory);
            assert!(store.resolve_project(&found).unwrap().resolved.is_empty());
            let home = Home {
                project: &found.id,
                directory,
                path: Some(""),
            };
            let model = json!({"providerID":"local","id":"chat"});
            store
                .create_in_project(home, sid, "", &model, &json!({}))
                .unwrap();
        }

        // The folder becomes a repository: both conversations are now in its project.
        std::fs::create_dir(folder.join(".git")).unwrap();
        let mut found = plain(&folder);
        found.id = "root-commit".into();
        found.vcs = Some("git");
        let known = store.resolve_project(&found).unwrap();
        let (recorded, body) = &known.resolved[0];
        assert_eq!(recorded.kind, "worktree.resolved");
        assert_eq!(body["previous"], *folder_id(&folder));
        let adopted = body["adopted"].as_array().unwrap();
        assert!(adopted.contains(&json!(folder_id(&inner))));
        for (sid, path) in [("ses_top", ""), ("ses_inner", "inner")] {
            let row = store.session(sid).unwrap().unwrap();
            assert_eq!(row["project_id"], "root-commit");
            assert_eq!(row["path"], path);
        }
        assert!(store.resolve_project(&found).unwrap().resolved.is_empty());

        // A copy elsewhere is the same project, and stands for it when the first one is gone.
        let copy = data.join("copy");
        std::fs::create_dir(&copy).unwrap();
        let mut other = found.clone();
        other.directory.clone_from(&copy);
        other.canonical.clone_from(&copy);
        assert!(store.resolve_project(&other).unwrap().updated.is_none());
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(store.sweep_projects(0).unwrap().is_empty());
        let changed = store.sweep_projects(i64::MAX).unwrap();
        let own = changed
            .iter()
            .find(|row| row["id"] == "root-commit")
            .unwrap();
        assert_eq!(own["worktree"], *copy.to_str().unwrap());
        assert!(own["time_archived"].is_null());
        assert_eq!(store.projects(false).unwrap().len(), 1);
        std::fs::remove_dir_all(&copy).unwrap();
        store.sweep_projects(i64::MAX).unwrap();
        assert!(store.projects(false).unwrap().is_empty());
        std::fs::create_dir(&copy).unwrap();
        let back = store.resolve_project(&other).unwrap().updated.unwrap();
        assert!(back["time_archived"].is_null());
    }
}
