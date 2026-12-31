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
use std::{collections::BTreeSet, time::Duration};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Boundary {
    before: Option<String>,
}

/// Tells a copy that the original goes on without it.
const FORKED: &str = include_str!("fork-notice.txt");

/// Starts another conversation with this one's history, before a message or whole.
pub async fn fork(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Boundary>,
) -> Reply {
    host.live()?;
    let host = host.owner(&sid).await?;
    let feed = host.feed.clone();
    let made = host.persist(move |db| {
        require_session(db, &sid)?;
        match db.fork_native(&sid, input.before.as_deref(), None).map_err(|_| unavailable())? {
            Fork::Made { row, recorded, body } => {
                if let Some(child) = row["id"].as_str() {
                    feed.committed(child, recorded, body);
                }
                Ok(row)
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
    });
    let row = made.await?;
    let child = row["id"].as_str().unwrap_or_default().to_owned();
    let notice = json!({"text":FORKED,"description":"Fork notice"});
    let name = format!("msg_fork_notice_{child}");
    super::interactive::deliver(&host, child, name, notice, false).await?;
    Ok(Json(json!({"data":session_info(row)})))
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
        super::goals::reconcile(&host, &sid).await?;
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
            let changed = changed.map_err(|_| unavailable())?.ok_or_else(|| {
                let way = if steer { "steer" } else { "queue" };
                let text = format!("Pending input cannot change to {way}: {mid}");
                let mut error = failure(StatusCode::CONFLICT, "ConflictError", &text);
                error.1["resource"] = json!(mid);
                error
            })?;
            let chosen = match steer {
                true => db.take_choice(&owner, Some(&mid)),
                false => Ok(vec![]),
            };
            Ok((changed, chosen.map_err(|_| unavailable())?))
        });
        let ((recorded, body), chosen) = changed.await?;
        host.feed.committed(&sid, recorded, body);
        for (recorded, body) in chosen {
            host.feed.committed(&sid, recorded, body);
        }
        if steer {
            interactive::wake(&mut state, &host, sid.clone());
            drop(state);
            interactive::attend(&host, sid).await?;
        }
        Ok(StatusCode::NO_CONTENT)
    };
    tokio::spawn(work).await.map_err(|_| unavailable())?
}

/// Deletes a conversation and those it started, once their work has stopped.
pub async fn remove(
    State(host): State<Shared>,
    Path(sid): Path<String>,
) -> Result<StatusCode, Failure> {
    host.live()?;
    let place = host.owner(&sid).await?;
    let owner = sid.clone();
    host.read(move |db| require_session(db, &owner)).await?;
    // A conversation must not stay half stopped because a client left.
    let work = async move {
        let mut held = BTreeSet::new();
        let removed = clear(&host, &place, &sid, &mut held).await;
        let mut state = host.live()?.lock().await;
        for sid in &held {
            state.free(sid);
        }
        removed.map(|()| StatusCode::NO_CONTENT)
    };
    tokio::spawn(work).await.map_err(|_| unavailable())?
}

async fn clear(
    host: &Shared,
    place: &Shared,
    sid: &str,
    held: &mut BTreeSet<String>,
) -> Result<(), Failure> {
    loop {
        let mut state = host.live()?.lock().await;
        if state.stopping() {
            return Err(unavailable());
        }
        let owner = sid.to_owned();
        // Read each time: what still works may start others.
        let family = host.read(move |db| {
            require_session(db, &owner)?;
            db.family(&owner).map_err(|_| unavailable())
        });
        let family = family.await?;
        let mut hosts = host.others();
        hosts.push(host.clone());
        let mut rest = true;
        for kin in &family {
            if !held.contains(&kin.id) && state.holds(&kin.id) {
                // Something else is being done to it.
                rest = false;
                continue;
            }
            held.insert(kin.id.clone());
            // The conversation this one worked for goes on, and is told.
            rest &= state.silence(&kin.id, kin.id != sid);
            rest &= !host.works.leave(&kin.id);
            for host in &hosts {
                rest &= !host.shells.leave(&kin.id);
            }
        }
        if !rest {
            drop(state);
            tokio::time::sleep(Duration::from_millis(10)).await;
            continue;
        }
        for kin in &family {
            state.permissions.leave(&kin.id);
            host.forms.leave(&kin.id);
            host.searches.forget(&kin.id);
        }
        if let Some(claude) = &host.models.claude {
            for kin in &family {
                claude.remove(&kin.id).await;
            }
        }
        let owner = sid.to_owned();
        let removed = host.persist(move |db| db.remove_native(&owner).map_err(|_| unavailable()));
        for (recorded, body) in removed.await? {
            let own = body["sessionID"].as_str().unwrap_or_default().to_owned();
            place.feed.committed(&own, recorded, body);
            host.browsers.forget(&own).await;
            if let Some(terminals) = &host.persistent {
                terminals.leave(host, &own).await;
            }
        }
        if place.passing() {
            super::passing::close(host, place).await?;
        }
        return Ok(());
    }
}
