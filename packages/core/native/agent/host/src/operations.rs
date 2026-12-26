//! What a client does to a conversation besides writing to it.
use super::{
    Failure, Reply, Shared, failure, interactive,
    read::{require_session, session_info},
    unavailable,
};
use arccode_server::operations::Fork;
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Boundary {
    before: Option<String>,
}

/// Starts another conversation with this one's history, before a message or whole.
pub async fn fork(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Boundary>,
) -> Reply {
    host.live()?;
    let host = host.owner(&sid).await?;
    let feed = host.feed.clone();
    host.persist(move |db| {
        require_session(db, &sid)?;
        match db.fork_native(&sid, input.before.as_deref()).map_err(|_| unavailable())? {
            Fork::Made { row, recorded, body } => {
                if let Some(child) = row["id"].as_str() {
                    feed.committed(child, recorded, body);
                }
                Ok(Json(json!({"data":session_info(row)})))
            }
            Fork::Unknown => Err(Failure(
                StatusCode::NOT_FOUND,
                json!({"_tag":"MessageNotFoundError","sessionID":sid,"messageID":input.before,
                    "message":format!("Message not found: {}", input.before.as_deref().unwrap_or_default())}),
            )),
            Fork::Empty => {
                let text = format!("Cannot fork empty session: {sid}");
                let mut error = failure(StatusCode::BAD_REQUEST, "InvalidRequestError", &text);
                error.1["kind"] = json!("empty_session");
                Err(error)
            }
        }
    })
    .await
}

/// Takes back a message that waits. One that was delivered meanwhile stays.
pub async fn cancel(
    State(host): State<Shared>,
    Path((sid, mid)): Path<(String, String)>,
) -> Result<StatusCode, Failure> {
    host.live()?;
    let host = host.owner(&sid).await?;
    let owner = sid.clone();
    let cancelled = host.persist(move |db| {
        require_session(db, &owner)?;
        db.cancel_native(&owner, &mid).map_err(|_| unavailable())
    });
    if let Some((recorded, body)) = cancelled.await? {
        host.feed.committed(&sid, recorded, body);
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum When {
    Steer,
    Queue,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delivery {
    delivery: When,
}

/// Lets a message that waits join the work under way, or wait for its end.
pub async fn redeliver(
    State(host): State<Shared>,
    Path((sid, mid)): Path<(String, String)>,
    Json(input): Json<Delivery>,
) -> Result<StatusCode, Failure> {
    host.live()?;
    let host = host.owner(&sid).await?;
    let steer = matches!(input.delivery, When::Steer);
    // As for a prompt, losing the client must not lose the wake.
    let work = async move {
        let mut state = host.live()?.lock().await;
        if state.stopping() {
            return Err(unavailable());
        }
        let owner = sid.clone();
        let changed = host.persist(move |db| {
            require_session(db, &owner)?;
            let changed = db.redeliver_native(&owner, &mid, steer);
            changed.map_err(|_| unavailable())?.ok_or_else(|| {
                let way = if steer { "steer" } else { "queue" };
                let text = format!("Pending input cannot change to {way}: {mid}");
                let mut error = failure(StatusCode::CONFLICT, "ConflictError", &text);
                error.1["resource"] = json!(mid);
                error
            })
        });
        let (recorded, body) = changed.await?;
        host.feed.committed(&sid, recorded, body);
        if steer {
            interactive::wake(&mut state, &host, sid);
        }
        Ok(StatusCode::NO_CONTENT)
    };
    tokio::spawn(work).await.map_err(|_| unavailable())?
}
