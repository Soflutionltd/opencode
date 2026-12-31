use crate::encode;
use rusqlite::{Connection, OptionalExtension, Result, TransactionBehavior, params};

pub fn suspended(db: &Connection) -> Result<String> {
    let ids = db
        .prepare_cached("SELECT id FROM session_v2 WHERE time_suspended IS NOT NULL")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>>>()?;
    encode(&ids)
}

pub fn ringing(db: &Connection, include_muted: bool) -> Result<String> {
    let ids = db
        .prepare_cached(
            "SELECT id FROM session_v2
        WHERE doorbell=1 AND time_suspended IS NULL AND (?1 OR revert IS NULL)",
        )?
        .query_map([include_muted], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>>>()?;
    encode(&ids)
}

// Claim bookkeeping never updates time_updated or consumes a follow-up wake.
pub fn claim(db: &Connection, id: &str, now: i64) -> Result<String> {
    db.prepare_cached(
        "UPDATE session_v2 SET time_suspended=?2 WHERE id=?1 AND time_suspended IS NULL",
    )?
    .execute(params![id, now])?;
    Ok("null".into())
}

pub fn release(db: &Connection, id: &str) -> Result<String> {
    db.prepare_cached("UPDATE session_v2 SET time_suspended=NULL,resume_attempts=0 WHERE id=?1")?
        .execute([id])?;
    Ok("null".into())
}

pub fn count_resume(db: &Connection, id: &str) -> Result<String> {
    let attempts=db.prepare_cached("UPDATE session_v2 SET resume_attempts=resume_attempts+1 WHERE id=?1 RETURNING resume_attempts")?
        .query_row([id],|row|row.get::<_,i64>(0)).optional()?;
    encode(&attempts)
}

pub fn abandon(db: &mut Connection, marker: Option<&str>, keep: &[String]) -> Result<String> {
    let child = marker.map(|name| format!("$.{name}.childID"));
    let structured = marker.map(|name| format!("$.{name}.structured"));
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Freeze the affected set under the write lock. Job-only descendants
    // must be included, but a completed report must never be removed.
    let ids=tx.prepare_cached("WITH RECURSIVE dead_tree(id) AS (
        SELECT s.id FROM session_v2 s
        WHERE NOT EXISTS (SELECT 1 FROM json_each(?1) k WHERE k.value=s.id)
          AND ((s.parent_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM session_v2 p WHERE p.id=s.parent_id))
            OR (?2 IS NOT NULL AND
                (CASE WHEN json_valid(s.metadata) THEN json_extract(s.metadata,?2) END)=s.id AND
                (CASE WHEN json_valid(s.metadata) THEN json_type(s.metadata,?3) END) IN ('true','false')))
        UNION
        SELECT child.id FROM session_v2 child JOIN dead_tree ON child.parent_id=dead_tree.id
        JOIN session_v2 parent ON parent.id=dead_tree.id AND child.directory=parent.directory
            AND child.project_id=parent.project_id AND child.workspace_id IS parent.workspace_id
        WHERE NOT EXISTS (SELECT 1 FROM json_each(?1) k WHERE k.value=child.id)
    )
    SELECT s.id FROM session_v2 s WHERE s.id IN (SELECT id FROM dead_tree)
        AND (s.time_suspended IS NOT NULL OR s.resume_attempts<>0 OR s.doorbell=1
            OR s.id IN (SELECT session_id FROM job) OR s.id IN (SELECT child_session_id FROM job))")?
        .query_map(params![encode(&keep)?,child,structured],|row|row.get::<_,String>(0))?
        .collect::<Result<Vec<_>>>()?;
    let reply = encode(&ids)?;
    if !ids.is_empty() {
        tx.execute(
            "UPDATE session_v2 SET time_suspended=NULL,resume_attempts=0,doorbell=0
            WHERE id IN (SELECT value FROM json_each(?1))
            AND (time_suspended IS NOT NULL OR resume_attempts<>0 OR doorbell=1)",
            [&reply],
        )?;
        tx.execute(
            "DELETE FROM job WHERE status='running'
            AND (session_id IN (SELECT value FROM json_each(?1))
                 OR child_session_id IN (SELECT value FROM json_each(?1)))",
            [&reply],
        )?;
    }
    tx.commit()?;
    Ok(reply)
}
