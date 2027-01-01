//! Offline project copy. Only a new staging directory is writable. Never expose this over MCP.
use super::{restricted, sealed, visible, Database, Memory, Value, ORIGIN};
use memorypilot_core::db::SEAL_PREFIX;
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

const KINDS: &str = "'fact','decision','preference','pattern','milestone','bug','architecture','todo','skill','note','snippet','problem','technical','config','resolved','credential'";

/// The notes of a project, or of none.
fn notes(db: &Connection, project: Option<&str>) -> Checked<Notes> {
    let own = match project {
        Some(_) => "project=?1",
        None => "(project IS NULL OR project='') AND ?1 IS NULL",
    };
    let mut statement = db.prepare(&format!("SELECT id,content,kind,tags,source,importance,expires_at,created_at,updated_at,metadata,last_accessed_at,access_count FROM memories WHERE {own} AND kind IN ({KINDS})"))?;
    let mut rows = statement.query([project])?;
    let mut kept = Notes::new();
    while let Some(row) = rows.next()? {
        let mut note = Memory {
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
        if let Some((shown, _)) = hidden(&note)? {
            note.content = shown;
            note.tags.push(sealed::TAG.into());
            note.kind = if note.kind == "credential" { "note".into() } else { note.kind };
            note.metadata = None;
        }
        // Which conversation a note came from stays behind.
        if note.metadata.as_ref().is_some_and(restricted) {
            note.metadata = None;
        }
        // A note can be about transcripts. Those themselves are of another kind, left out above.
        for tag in note.tags.iter_mut().filter(|tag| *tag == "transcript") {
            tag.push('s');
        }
        if !visible(&note) {
            continue;
        }
        note.tags.sort();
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

/// What a note shows and what it keeps encrypted, when it holds a secret.
fn hidden(note: &Memory) -> Checked<Option<(String, String)>> {
    // A note given back its text can still carry what was sealed of it, with a key since replaced.
    let masked = note.content.starts_with(SEAL_PREFIX);
    let own = note.metadata.as_ref().filter(|_| masked);
    let own = own.and_then(|own| own.get("enc")?.as_str());
    let Some(own) = own else {
        return Ok(sealed::hide(&note.content)?);
    };
    // MemoryPilot sealed it with the same key. Its label may leave out too little.
    let (label, _) = sealed::hide(&note.content)?.unwrap_or_else(|| (note.content.clone(), String::new()));
    sealed::opens(own)?;
    Ok(Some((label, own.to_owned())))
}

/// What is encrypted for a note, wherever it comes from.
fn secrets(db: &Connection, note: &Memory) -> Checked<Vec<String>> {
    if !note.tags.iter().any(|tag| tag == sealed::TAG) {
        return Ok(vec![]);
    }
    if db.prepare("SELECT 1 FROM sqlite_master WHERE name='arc_secrets'")?.exists([])? {
        let mut kept = db.prepare_cached("SELECT sealed FROM arc_secrets WHERE id=?1 ORDER BY at, rowid")?;
        let found = kept.query_map([&note.id], |row| row.get(0))?.collect::<Result<_, _>>()?;
        return Ok(found);
    }
    let (content, metadata): (String, Option<String>) =
        db.query_row("SELECT content,metadata FROM memories WHERE id=?1", [&note.id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let metadata = metadata.map(|own| serde_json::from_str(&own)).transpose()?;
    let original = Memory { content, metadata, ..note.clone() };
    Ok(hidden(&original)?.into_iter().map(|(_, own)| own).collect())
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
    if mode == "--stage-common" {
        return common(&args);
    }
    let (args, merged) = match (mode.as_str(), args.as_slice()) {
        ("--merge-project", [first @ .., output]) => (first, Some(output)),
        ("--stage-project" | "--compare-project", fields) => (fields, None),
        _ => return Err("Invalid transfer mode".into()),
    };
    // The user names what was never registered with its folder, or under an earlier name.
    let (args, given) = if mode == "--stage-project" { args.split_at(args.len().min(3)) } else { (args, &[][..]) };
    let mut given = given
        .iter()
        .map(|name| name.to_str().ok_or("Invalid project"))
        .collect::<Result<Vec<_>, _>>()?;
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
    let name = match names.as_slice() {
        [name] => name.as_str(),
        [] if !given.is_empty() => given.remove(0),
        _ => return Err("A unique registered project is required".into()),
    };
    if name.trim().is_empty() || !folder.is_dir() || restricted(&Value::String(name.into())) {
        return Err("Invalid project".into());
    }
    let mut selected = notes(&input, Some(name))?;
    join(&input, &mut selected, &given)?;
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
        if origin.0 != name || origin.1 != fingerprint(path) {
            return Err("Project mismatch".into());
        }
        let local = notes(&arc, Some("workspace"))?;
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

/// Adds the notes of other projects, which say where they come from.
fn join(input: &Connection, selected: &mut Notes, names: &[&str]) -> Checked<()> {
    // Their links change with what comes beside them, so the digest of one project no longer says it.
    if !names.is_empty() {
        selected.values_mut().for_each(|(_, hash)| hash.clear());
    }
    for name in names {
        for (id, (mut note, _)) in notes(input, Some(name))? {
            note.tags.push(format!("{ORIGIN}{name}"));
            note.tags.sort();
            selected.insert(id, (note, String::new()));
        }
    }
    Ok(())
}

/// Notes of no project, and those of projects without a folder here, which say where they come from.
fn common(args: &[PathBuf]) -> Checked<()> {
    let [source, destination, names @ ..] = args else {
        return Err("Expected source, new staging directory and project names".into());
    };
    let mut input = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    input.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA temp_store=MEMORY",
    )?;
    let input = input.transaction()?;
    check(&input)?;
    let mut selected = notes(&input, None)?;
    let names = names.iter().map(|name| name.to_str().ok_or("Invalid project"));
    join(&input, &mut selected, &names.collect::<Result<Vec<_>, _>>()?)?;
    let sources = Sources {
        pilot: &input,
        local: None,
        from_arc: BTreeSet::new(),
    };
    write_copy(destination, "*", "", &selected, &selected, &sources)?;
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
    tx.execute_batch(sealed::TABLE)?;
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
        let kept = secrets(input, note)?;
        if kept.is_empty() && note.tags.iter().any(|tag| tag == sealed::TAG) {
            return Err("A note lost its secret".into());
        }
        for own in kept {
            tx.execute("INSERT INTO arc_secrets(id,sealed) VALUES(?1,?2)", params![note.id, own])?;
        }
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
    let copied = notes(&tx, Some("workspace"))?;
    // A note whose origin was added has the digest of the copy. All else must be the same.
    let same = |id: &String, hash: &String| {
        hash.is_empty()
            && copied.get(id).is_some_and(|(own, _)| {
                selected.get(id).is_some_and(|(note, _)| {
                    (&note.content, &note.kind, &note.tags, &note.updated_at)
                        == (&own.content, &own.kind, &own.tags, &own.updated_at)
                })
            })
    };
    let complete = selected.len() == copied.len()
        && selected.iter().all(|(id, (_, hash))| {
            same(id, hash) || copied.get(id).is_some_and(|(_, own)| own == hash)
        });
    if !complete {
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
