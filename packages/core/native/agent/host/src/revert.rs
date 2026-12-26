//! What the model changed, and going back to an earlier message with or without the files. Behaves as
//! `packages/core/src/session/{diff,revert}.ts`.
use super::{Failure, Reply, Shared, failure, interactive, read::require_session, unavailable};
use arccode_server::revert::Range;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, future::Future};

/// The whole file.
const WHOLE: u32 = 1_000_000;

fn unknown(sid: &str, mid: &str) -> Failure {
    let text = format!("Message not found: {mid}");
    let mut missing = failure(StatusCode::NOT_FOUND, "MessageNotFoundError", &text);
    missing.1["sessionID"] = json!(sid);
    missing.1["messageID"] = json!(mid);
    missing
}

fn broken(reason: String) -> Failure {
    eprintln!("ArcCode could not read or restore the changes it keeps: {reason}");
    failure(
        StatusCode::INTERNAL_SERVER_ERROR,
        "UnknownError",
        "Unexpected server error. Check server logs for details.",
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Compared {
    from: Option<String>,
    to: Option<String>,
    context: Option<u32>,
}

pub async fn diff(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Query(query): Query<Compared>,
) -> Reply {
    let live = host.live()?;
    let main = host.clone();
    let host = host.owner(&sid).await?;
    // Read first: a run that ends meanwhile has recorded everything.
    let running = live.lock().await.runs(&sid);
    let range = host
        .read(move |db| {
            require_session(db, &sid)?;
            let range = db.worked(&sid, query.from.as_deref(), query.to.as_deref());
            match range.map_err(|_| unavailable())? {
                Range::Missing(mid) => Err(unknown(&sid, &mid)),
                Range::Wrong(field, text) => {
                    let mut wrong = failure(StatusCode::BAD_REQUEST, "InvalidRequestError", &text);
                    wrong.1["field"] = json!(field);
                    Err(wrong)
                }
                Range::Known {
                    from,
                    to,
                    open,
                    directory,
                } => Ok((from, to, open, directory)),
            }
        })
        .await?;
    let (Some(from), mut to, open, directory) = range else {
        return Ok(Json(json!({"data":[]})));
    };
    // The states of the files are kept where they were made.
    let host = match directory {
        Some(directory) => main.at(Some(&directory)).await?,
        None => host,
    };
    let folder = &host.feed.directory;
    if running && open {
        to = host.snapshots.capture(folder).await.or(to);
    }
    let Some(to) = to else {
        return Ok(Json(json!({"data":[]})));
    };
    let lines = query.context.unwrap_or(WHOLE).min(WHOLE);
    let rows = host.snapshots.diff(folder, [&from, &to], lines, None).await;
    Ok(Json(json!({"data":rows.map_err(broken)?})))
}

/// Does something to a session at rest, which stays so until it is done.
async fn alone<T: Send + 'static>(
    host: Shared,
    sid: String,
    work: impl Future<Output = Result<T, Failure>> + Send + 'static,
) -> Result<T, Failure> {
    let owner = sid.clone();
    host.read(move |db| require_session(db, &owner)).await?;
    // Files must not stay half restored because a client left.
    let task = async move {
        if !host.live()?.lock().await.hold(&sid) {
            return Err(interactive::busy(&sid));
        }
        let done = tokio::spawn(work).await;
        let mut state = host.live()?.lock().await;
        let owner = sid.clone();
        let ready = host.persist(move |db| db.can_resume(&owner).map_err(|_| unavailable()));
        let ready = ready.await.unwrap_or(true);
        state.free(&sid);
        // Looking for work in vain would refuse what the user does next.
        if ready {
            interactive::wake(&mut state, &host, sid);
        }
        done.map_err(|_| unavailable())?
    };
    tokio::spawn(task).await.map_err(|_| unavailable())?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    #[serde(rename = "messageID")]
    message: String,
    files: Option<bool>,
}

/// Goes back to a message, and by default gives the files changed since the content they had.
pub async fn stage(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Target>,
) -> Reply {
    host.live()?;
    let host = host.owner(&sid).await?;
    let revert = alone(host.clone(), sid.clone(), take_back(host, sid, input)).await?;
    Ok(Json(json!({"data":revert})))
}

/// The files of an earlier step back, which `original` still has.
fn restored(revert: &Value, original: &str) -> BTreeMap<String, String> {
    let files = revert["files"].as_array().into_iter().flatten();
    let files = files.filter_map(|file| file["file"].as_str());
    files
        .map(|file| (file.to_owned(), original.to_owned()))
        .collect()
}

async fn take_back(host: Shared, sid: String, input: Target) -> Result<Value, Failure> {
    let with_files = input.files != Some(false);
    let (owner, mid) = (sid.clone(), input.message.clone());
    let (last, next) = host
        .persist(move |db| {
            let next = db.changed_since(&owner, &mid).map_err(|_| unavailable())?;
            let next = next.ok_or_else(|| unknown(&owner, &mid))?;
            let last = db.staged_revert(&owner).map_err(|_| unavailable())?;
            Ok((last.unwrap_or_default(), next))
        })
        .await?;
    let next = if with_files { next } else { BTreeMap::new() };
    let folder = &host.feed.directory;
    let original = match last["snapshot"].as_str() {
        Some(tree) => Some(tree.to_owned()),
        None if with_files => host.snapshots.capture(folder).await,
        None => None,
    };
    let mut files = original
        .as_deref()
        .map_or_else(BTreeMap::new, |original| restored(&last, original));
    files.extend(next.clone());
    let restore = host.snapshots.restore(folder, &files).await;
    restore.map_err(broken)?;
    let mut revert = json!({"messageID":input.message,"files":[]});
    if let Some(original) = original.filter(|_| with_files) {
        let now = host.snapshots.capture(folder).await;
        let now = now.unwrap_or_else(|| original.clone());
        let names = next.into_keys().collect::<Vec<_>>();
        let rows = host
            .snapshots
            .diff(folder, [&original, &now], 3, Some(&names));
        revert["files"] = rows.await.map_err(broken)?.into();
        revert["snapshot"] = json!(original);
    }
    let (owner, own) = (sid.clone(), revert.clone());
    let staged = host.persist(move |db| db.stage_revert(&owner, &own).map_err(|_| unavailable()));
    let (recorded, body) = staged.await?;
    host.feed.committed(&sid, recorded, body);
    Ok(revert)
}

/// Gives back what was taken back.
pub async fn clear(
    State(host): State<Shared>,
    Path(sid): Path<String>,
) -> Result<StatusCode, Failure> {
    host.live()?;
    let host = host.owner(&sid).await?;
    let (shared, owner) = (host.clone(), sid.clone());
    let work = async move {
        let (host, sid) = (shared, owner);
        let owner = sid.clone();
        let last = host.persist(move |db| db.staged_revert(&owner).map_err(|_| unavailable()));
        let Some(last) = last.await? else {
            return Ok(());
        };
        if let Some(original) = last["snapshot"].as_str() {
            let files = restored(&last, original);
            let done = host.snapshots.restore(&host.feed.directory, &files).await;
            done.map_err(broken)?;
        }
        let owner = sid.clone();
        let cleared = host.persist(move |db| db.clear_revert(&owner).map_err(|_| unavailable()));
        let (recorded, body) = cleared.await?;
        host.feed.committed(&sid, recorded, body);
        Ok(())
    };
    alone(host, sid, work).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Forgets what was taken back.
pub async fn commit(
    State(host): State<Shared>,
    Path(sid): Path<String>,
) -> Result<StatusCode, Failure> {
    host.live()?;
    let host = host.owner(&sid).await?;
    let (shared, owner) = (host.clone(), sid.clone());
    let work = async move {
        let sid = owner.clone();
        let done = shared.persist(move |db| db.commit_revert(&owner).map_err(|_| unavailable()));
        if let Some((recorded, body)) = done.await? {
            shared.feed.committed(&sid, recorded, body);
            super::goals::reconcile(&shared, &sid).await?;
        }
        Ok(())
    };
    alone(host, sid, work).await?;
    Ok(StatusCode::NO_CONTENT)
}
