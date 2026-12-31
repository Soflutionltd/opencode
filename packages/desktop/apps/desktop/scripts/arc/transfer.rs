//! Offline project copy. Only a new staging directory is writable. Never expose this over MCP.
use super::{restricted, visible, Database, Memory, Value};
use rusqlite::{params, Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::DirBuilder,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
};

type Checked<T> = Result<T, Box<dyn std::error::Error>>;
type Notes = BTreeMap<String, (Memory, String)>;

fn fingerprint(value: impl AsRef<[u8]>) -> String {
    Sha256::digest(value)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn notes(db: &Connection, project: &str) -> Checked<Notes> {
    let mut statement = db.prepare("SELECT id,content,kind,tags,source,importance,expires_at,created_at,updated_at,metadata,last_accessed_at,access_count FROM memories WHERE project=?1 AND kind IN ('fact','decision','preference','pattern','milestone','bug')")?;
    let mut rows = statement.query([project])?;
    let mut kept = Notes::new();
    while let Some(row) = rows.next()? {
        let note = Memory {
            id: row.get(0)?,
            content: row.get(1)?,
            kind: row.get(2)?,
            project: Some("workspace".into()),
            tags: serde_json::from_str(&row.get::<_, String>(3)?)?,
            source: row.get(4)?,
            importance: row.get(5)?,
            expires_at: row.get(6)?,
            created_at: row.get(7)?,
            updated_at: row.get(8)?,
            metadata: row
                .get::<_, Option<String>>(9)?
                .map(|s| serde_json::from_str(&s))
                .transpose()?,
            last_accessed_at: row.get(10)?,
            access_count: row.get(11)?,
        };
        if !visible(&note) {
            continue;
        }
        let mut fields = serde_json::to_value(&note)?;
        let fields = fields.as_object_mut().ok_or("Invalid memory")?;
        fields.remove("access_count");
        fields.remove("last_accessed_at");
        let digest = fingerprint(serde_json::to_vec(fields)?);
        kept.insert(note.id.clone(), (note, digest));
    }
    let mut links = db.prepare("SELECT target_id,relation_type,valid_from,valid_to,confidence,created_at FROM memory_links WHERE source_id=?1 ORDER BY target_id,relation_type")?;
    let ids = kept.keys().cloned().collect::<BTreeSet<_>>();
    for (id, (_, hash)) in &mut kept {
        let mut rows = links.query([id])?;
        while let Some(row) = rows.next()? {
            let target: String = row.get(0)?;
            let relation: String = row.get(1)?;
            if !ids.contains(&target) || restricted(&Value::String(relation.clone())) {
                continue;
            }
            *hash = fingerprint(serde_json::to_vec(&(
                &*hash,
                target,
                relation,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<f64>>(4)?,
                row.get::<_, String>(5)?,
            ))?);
        }
    }
    Ok(kept)
}

fn check(db: &Connection) -> Checked<()> {
    let status: String = db.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    if status != "ok" || db.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err("Memory integrity check failed".into());
    }
    Ok(())
}

pub(super) fn stage() -> Checked<()> {
    let args: Vec<PathBuf> = std::env::args_os().skip(2).map(PathBuf::from).collect();
    let mode = std::env::args().nth(1).ok_or("Missing transfer mode")?;
    let (args, merged) = match (mode.as_str(), args.as_slice()) {
        ("--merge-project", [first @ .., output]) => (first, Some(output)),
        ("--stage-project" | "--compare-project", fields) => (fields, None),
        _ => return Err("Invalid transfer mode".into()),
    };
    let [source, folder, destination] = args else {
        return Err("Expected source, project folder and new staging directory".into());
    };
    let mut input = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    input.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA temp_store=MEMORY",
    )?;
    let input = input.transaction()?;
    check(&input)?;
    let folder = folder.canonicalize()?;
    let path = folder.to_str().ok_or("Invalid project folder")?;
    let mut projects = input.prepare("SELECT name FROM projects WHERE path=?1")?;
    let names = projects
        .query_map([path], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let [name] = names.as_slice() else {
        return Err("A unique registered project is required".into());
    };
    if name.trim().is_empty() || !folder.is_dir() || restricted(&Value::String(name.clone())) {
        return Err("Invalid project".into());
    }
    let selected = notes(&input, name)?;
    if mode != "--stage-project" {
        let mut arc = Connection::open_with_flags(
            destination.join("notes.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        arc.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA temp_store=MEMORY",
        )?;
        let arc = arc.transaction()?;
        check(&arc)?;
        let origin: (String, String) =
            arc.query_row("SELECT project,folder_hash FROM arc_origin", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
        if origin.0 != *name || origin.1 != fingerprint(path) {
            return Err("Project mismatch".into());
        }
        let local = notes(&arc, "workspace")?;
        let changes = delta(&arc, &selected, &local)?;
        let mut counts = BTreeMap::new();
        for action in changes.values() {
            *counts.entry(action).or_insert(0usize) += 1;
        }
        if let Some(output) = merged {
            // Never install a partial result. The two originals retain both sides of any conflict.
            if changes
                .values()
                .any(|action| matches!(*action, "review" | "conflict"))
            {
                return Err(
                    "Unresolved conflicts or missing records; both originals retained".into(),
                );
            }
            let mut combined = selected.clone();
            for (id, (note, _)) in &mut combined {
                if let Some((existing, _)) = local.get(id) {
                    note.access_count = existing.access_count;
                    note.last_accessed_at.clone_from(&existing.last_accessed_at);
                }
            }
            let mut from_arc = BTreeSet::new();
            for (id, action) in &changes {
                if *action != "toPilot" {
                    continue;
                }
                if !selected.contains_key(id) && occupied(&input, id)? {
                    return Err("Source identifier belongs to an excluded record".into());
                }
                from_arc.insert(id.clone());
                combined.insert(
                    id.clone(),
                    local.get(id).ok_or("Missing local note")?.clone(),
                );
            }
            for id in selected.keys().filter(|id| !local.contains_key(*id)) {
                if occupied(&arc, id)? {
                    return Err("Local identifier belongs to an excluded record".into());
                }
            }
            let sources = Sources {
                pilot: &input,
                local: Some(&arc),
                from_arc,
            };
            write_copy(output, name, path, &combined, &selected, &sources)?;
        }
        println!("{}", serde_json::to_string(&counts)?);
        return Ok(());
    }
    let sources = Sources {
        pilot: &input,
        local: None,
        from_arc: BTreeSet::new(),
    };
    write_copy(destination, name, path, &selected, &selected, &sources)?;
    println!("{}", serde_json::json!({"copied":selected.len()}));
    Ok(())
}

fn occupied(db: &Connection, id: &str) -> Checked<bool> {
    Ok(db.prepare("SELECT 1 FROM memories WHERE id=?1 UNION ALL SELECT 1 FROM memories_archive WHERE id=?1")?.exists([id])?)
}

struct Sources<'a> {
    pilot: &'a Connection,
    local: Option<&'a Connection>,
    from_arc: BTreeSet<String>,
}

fn write_copy(
    destination: &std::path::Path,
    name: &str,
    path: &str,
    selected: &Notes,
    baseline: &Notes,
    sources: &Sources<'_>,
) -> Checked<()> {
    DirBuilder::new().mode(0o700).create(destination)?;
    let file = destination.join("pending.sqlite");
    Database::check_schema_at(&file)?;
    let mut output = Connection::open_with_flags(&file, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    output.execute_batch("PRAGMA foreign_keys=ON")?;
    let tx = output.transaction()?;
    tx.execute_batch("CREATE TABLE arc_origin(project TEXT NOT NULL, folder_hash TEXT NOT NULL); CREATE TABLE arc_baseline(id TEXT PRIMARY KEY, digest TEXT NOT NULL)")?;
    tx.execute(
        "INSERT INTO arc_origin VALUES(?1,?2)",
        params![name, fingerprint(path)],
    )?;
    tx.execute_batch("PRAGMA defer_foreign_keys=ON")?;
    // Only records already present on both sides are acknowledged. Outgoing changes
    // remain pending until the next comparison observes them in MemoryPilot.
    for (note, hash) in baseline.values() {
        tx.execute(
            "INSERT INTO arc_baseline VALUES(?1,?2)",
            params![note.id, hash],
        )?;
    }
    for (note, _) in selected.values() {
        let tags = serde_json::to_string(&note.tags)?;
        let meta = note.metadata.as_ref().map(Value::to_string);
        let (dedup, indexed) = memorypilot_core::db::arc_index_fields(&note.content);
        tx.execute("INSERT INTO memories(id,content,kind,project,tags,source,importance,expires_at,created_at,updated_at,metadata,last_accessed_at,access_count,content_hash) VALUES(?1,?2,?3,'workspace',?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",params![note.id,note.content,note.kind,tags,note.source,note.importance,note.expires_at,note.created_at,note.updated_at,meta,note.last_accessed_at,note.access_count,dedup])?;
        tx.execute("INSERT INTO memories_fts(rowid,content,tags,kind,project) VALUES(?1,?2,?3,?4,'workspace')", params![tx.last_insert_rowid(),indexed,tags,note.kind])?;
        let input = if sources.from_arc.contains(&note.id) {
            sources.local.ok_or("Missing local database")?
        } else {
            sources.pilot
        };
        let mut links = input.prepare_cached("SELECT target_id,relation_type,valid_from,valid_to,confidence,created_at FROM memory_links WHERE source_id=?1")?;
        let mut rows = links.query([&note.id])?;
        while let Some(row) = rows.next()? {
            let target: String = row.get(0)?;
            let relation: String = row.get(1)?;
            if !selected.contains_key(&target) || restricted(&Value::String(relation.clone())) {
                continue;
            }
            tx.execute("INSERT INTO memory_links(source_id,target_id,relation_type,valid_from,valid_to,confidence,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",params![note.id,target,relation,row.get::<_,Option<String>>(2)?,row.get::<_,Option<String>>(3)?,row.get::<_,Option<f64>>(4)?,row.get::<_,String>(5)?])?;
        }
    }
    let copied = notes(&tx, "workspace")?;
    if !selected
        .iter()
        .map(|(id, (_, hash))| (id, hash))
        .eq(copied.iter().map(|(id, (_, hash))| (id, hash)))
    {
        return Err("Memory copy mismatch".into());
    }
    check(&tx)?;
    tx.commit()?;
    output.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE")?;
    drop(output);
    std::fs::rename(file, destination.join("notes.sqlite"))?;
    Ok(())
}

// Missing rows require review: a filter, archive or deletion must never silently erase a note.
fn delta(db: &Connection, pilot: &Notes, arc: &Notes) -> Checked<BTreeMap<String, &'static str>> {
    let mut query = db.prepare("SELECT id,digest FROM arc_baseline")?;
    let baseline = query
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    let ids = baseline
        .keys()
        .chain(pilot.keys())
        .chain(arc.keys())
        .collect::<BTreeSet<_>>();
    Ok(ids
        .into_iter()
        .filter_map(|id| {
            let previous = baseline.get(id);
            let left = pilot.get(id).map(|note| &note.1);
            let right = arc.get(id).map(|note| &note.1);
            let action = if previous.is_some() && (left.is_none() || right.is_none()) {
                "review"
            } else if left == right {
                return None;
            } else if previous == left {
                "toPilot"
            } else if previous == right {
                "toArc"
            } else {
                "conflict"
            };
            Some((id.clone(), action))
        })
        .collect())
}
