//! The projects of Arc, where the user files their chats.
use super::{Failure, Reply, Shared, failure, invalid, unavailable};
use arccode_server::{
    binders::{Binder, Binders},
    conversation::{id, now},
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::json;

const NAME: usize = 80;
const DIRECTORY: usize = 4_096;
const MOST: usize = 500;

fn unknown() -> Failure {
    let text = "This project is gone.";
    failure(StatusCode::NOT_FOUND, "ProjectNotFoundError", text)
}

fn named(name: &str) -> Result<String, Failure> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > NAME || name.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok(name.to_owned())
}

/// Changes what is kept, tells every client, and gives it as it stands now.
async fn change(
    host: &Shared,
    change: impl FnOnce(&mut Binders) -> Result<(), Failure> + Send + 'static,
) -> Reply {
    let kept = host.persist(move |db| {
        let kept = db.change_binders(|kept| {
            let mut next = kept.clone();
            change(&mut next)?;
            *kept = next;
            Ok(kept.clone())
        });
        kept.map_err(|_| unavailable())?
    });
    let kept = kept.await?;
    host.feed.send("binders.changed", &json!({}));
    Ok(Json(json!({"data":kept})))
}

pub async fn list(State(host): State<Shared>) -> Reply {
    let kept = host.read(|db| db.binders().map_err(|_| unavailable()));
    Ok(Json(json!({"data":kept.await?})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    name: String,
    /// A chat to file in it at once.
    #[serde(rename = "sessionID")]
    session: Option<String>,
}

pub async fn create(State(host): State<Shared>, Json(input): Json<New>) -> Reply {
    let new = Binder {
        id: id("bnd").map_err(|_| unavailable())?,
        name: named(&input.name)?,
        pinned: false,
        archived: false,
        created: now(),
    };
    if let Some(session) = &input.session {
        chat(&host, session).await?;
    }
    change(&host, move |kept| {
        if kept.projects.len() >= MOST {
            return Err(invalid());
        }
        if let Some(session) = input.session {
            kept.chats.insert(session, new.id.clone());
        }
        kept.projects.push(new);
        Ok(())
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    name: Option<String>,
    pinned: Option<bool>,
    archived: Option<bool>,
}

pub async fn edit(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Json(input): Json<Edit>,
) -> Reply {
    let name = input.name.as_deref().map(named).transpose()?;
    change(&host, move |kept| {
        let own = kept.projects.iter_mut().find(|own| own.id == key);
        let own = own.ok_or_else(unknown)?;
        own.name = name.unwrap_or_else(|| own.name.clone());
        own.pinned = input.pinned.unwrap_or(own.pinned);
        own.archived = input.archived.unwrap_or(own.archived);
        Ok(())
    })
    .await
}

/// Its chats go back to the list.
pub async fn remove(State(host): State<Shared>, Path(key): Path<String>) -> Reply {
    change(&host, move |kept| {
        if !kept.holds(&key) {
            return Err(unknown());
        }
        kept.remove(&key);
        Ok(())
    })
    .await
}

/// Refuses what is not a chat of the user's own.
async fn chat(host: &Shared, sid: &str) -> Result<(), Failure> {
    let owner = sid.to_owned();
    let known = host.read(move |db| {
        let home = db.session_home(&owner).map_err(|_| unavailable())?;
        let origin = db.origin(&owner).map_err(|_| unavailable())?;
        Ok::<_, Failure>(home.is_some() && origin.0.is_none())
    });
    if known.await? { Ok(()) } else { Err(invalid()) }
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum What {
    Chat {
        #[serde(rename = "sessionID")]
        session: String,
    },
    /// A chat that is not started yet.
    Draft { directory: String },
}

#[derive(Deserialize)]
pub struct Place {
    #[serde(flatten)]
    what: What,
    /// None takes it out of its project.
    project: Option<String>,
}

pub async fn place(State(host): State<Shared>, Json(input): Json<Place>) -> Reply {
    match &input.what {
        What::Chat { session } => chat(&host, session).await?,
        What::Draft { directory } => {
            if directory.is_empty() || directory.len() > DIRECTORY {
                return Err(invalid());
            }
        }
    }
    change(&host, move |kept| {
        if input.project.as_ref().is_some_and(|own| !kept.holds(own)) {
            return Err(unknown());
        }
        match (input.what, input.project) {
            (What::Chat { session }, Some(project)) => {
                kept.chats.insert(session, project);
            }
            (What::Chat { session }, None) => {
                kept.chats.remove(&session);
            }
            (What::Draft { directory }, project) => kept.await_chat(directory, project),
        }
        Ok(())
    })
    .await
}
