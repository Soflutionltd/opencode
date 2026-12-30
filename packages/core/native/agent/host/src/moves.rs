//! Taking a conversation to another folder. Behaves as `packages/core/src/session/move.ts`.
use super::{Failure, Shared, failure, files, interactive, read, unavailable};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::VecDeque,
    env,
    path::{Path as Folder, PathBuf},
};

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum When {
    Steer,
    Queue,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Destination {
    directory: String,
    delivery: Option<When>,
}

impl Destination {
    pub fn of(directory: &Folder) -> Self {
        Self {
            directory: directory.to_string_lossy().into_owned(),
            delivery: None,
        }
    }
}

fn refused(text: &str, directory: &Folder) -> Failure {
    let text = format!("{text}: {}", directory.display());
    failure(StatusCode::BAD_REQUEST, "InvalidRequestError", &text)
}

/// The folder as a tool of the conversation would understand it.
fn resolve(from: &Folder, wanted: &str) -> PathBuf {
    let wanted = wanted.trim();
    let own = match wanted.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            env::home_dir().map(|home| home.join(rest.trim_start_matches('/')))
        }
        _ => None,
    };
    files::clean(&from.join(own.unwrap_or_else(|| wanted.into())))
}

pub async fn ask(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(wanted): Json<Destination>,
) -> Result<StatusCode, Failure> {
    host.live()?;
    // As for a prompt, losing the client must not leave its children behind.
    let work = async move {
        let from = directory(&host, &sid).await?;
        let to = resolve(&from, &wanted.directory);
        if let Some(opener) = &host.places.open {
            let private = opener.folders.join(super::passing::FOLDER);
            if from.starts_with(&private) || to.starts_with(&private) {
                return Err(super::invalid());
            }
        }
        let when = wanted.delivery.unwrap_or(When::Steer);
        let mut left = VecDeque::from(carry(&host, &sid, &to, when).await?);
        while let Some(child) = left.pop_front() {
            match carry(&host, &child, &to, when).await {
                Ok(below) => left.extend(below),
                Err(Failure(_, reason)) => eprintln!(
                    "ArcCode could not move a conversation with the one that started it: {}",
                    reason["message"].as_str().unwrap_or_default()
                ),
            }
        }
        Ok(StatusCode::NO_CONTENT)
    };
    tokio::spawn(work).await.map_err(|_| unavailable())?
}

async fn directory(host: &Shared, sid: &str) -> Result<PathBuf, Failure> {
    let sid = sid.to_owned();
    host.read(move |db| {
        let home = db.session_home(&sid).map_err(|_| unavailable())?;
        home.map(|(_, directory)| directory)
            .ok_or_else(|| read::missing(&sid))
    })
    .await
}

/// Moves one conversation, or leaves the move for its next step. Returns those it started beside it.
async fn carry(host: &Shared, sid: &str, to: &Folder, when: When) -> Result<Vec<String>, Failure> {
    let known = std::fs::metadata(to);
    let known = known.map_err(|_| refused("Directory does not exist", to))?;
    if !known.is_dir() {
        return Err(refused("Not a directory", to));
    }
    let target = host.at(Some(to)).await.map_err(|Failure(_, reason)| {
        let reason = reason["message"].as_str().unwrap_or_default();
        eprintln!(
            "ArcCode cannot move a conversation to {}: {reason}",
            to.display()
        );
        refused("Directory is unavailable", to)
    })?;
    let payload = json!({"location":{"directory":target.feed.directory},"projectID":target.project,
        "subpath":target.path().unwrap_or_default()});
    let state = host.live()?.lock().await;
    if state.stopping() {
        return Err(unavailable());
    }
    let running = state.runs(sid);
    if !running && state.holds(sid) {
        return Err(interactive::busy(sid));
    }
    let owner = sid.to_owned();
    let (from, children, told) = host
        .persist(move |db| {
            let home = db.session_home(&owner).map_err(|_| unavailable())?;
            let (_, from) = home.ok_or_else(|| read::missing(&owner))?;
            let children = db.children_beside(&owner).map_err(|_| unavailable())?;
            if !running {
                let told = db.move_now(&owner, &payload);
                return Ok((from, children, told.map_err(|_| unavailable())?));
            }
            let when = match when {
                When::Steer => "steer",
                When::Queue => "queue",
            };
            let waiting = db.admit_move(&owner, &payload, when);
            let waiting = waiting.map_err(|_| unavailable())?;
            let item = waiting.item;
            let body = json!({"sessionID":owner,"inboxID":item["id"],
                "item":{"type":"move","payload":payload,"delivery":when}});
            let told = waiting.enqueued.map(|recorded| (recorded, body));
            Ok((from, children, told.into_iter().collect()))
        })
        .await?;
    // Clients that show the folder it leaves have to hear of it.
    let feed = target.feed.scoped(from);
    if !running && !told.is_empty() {
        host.browsers.leave(sid);
    }
    for (recorded, body) in told {
        feed.committed(sid, recorded, body);
    }
    Ok(children)
}
