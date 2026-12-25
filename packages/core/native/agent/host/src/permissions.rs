use super::interactive::key;
use super::{Failure, Reply, Shared, failure, invalid, read::require_session, unavailable};
use arccode_agent_engine::control::ApprovalIndex;
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::sync::oneshot;

struct Pending {
    request: Value,
    sender: Option<oneshot::Sender<bool>>,
}

#[derive(Default)]
pub struct Approvals {
    index: ApprovalIndex,
    entries: BTreeMap<String, Pending>,
}
impl Approvals {
    pub fn pending(&self, sid: &str) -> bool {
        self.entries
            .values()
            .any(|entry| entry.request["sessionID"] == sid)
    }
    pub fn ask(
        &mut self,
        sid: &str,
        request: Value,
        sender: Option<oneshot::Sender<bool>>,
    ) -> Result<String, Failure> {
        let key = request["id"].as_str().ok_or_else(invalid)?.to_owned();
        if self.entries.len() >= 256 {
            return Err(unavailable());
        }
        if !self.index.insert(key.clone(), sid.into(), None, true) {
            return Err(failure(
                StatusCode::CONFLICT,
                "ConflictError",
                "Request already exists",
            ));
        }
        self.entries
            .insert(key.clone(), Pending { request, sender });
        Ok(key)
    }
    pub fn cancel(&mut self, sid: &str) {
        for key in self.index.session(sid) {
            if self
                .entries
                .get(&key)
                .is_some_and(|pending| pending.sender.is_none())
            {
                continue;
            }
            self.index.remove(&key);
            self.entries.remove(&key);
        }
    }
    fn owned(&self, sid: &str, key: &str) -> Result<&Pending, Failure> {
        self.entries.get(key).filter(|entry|entry.request["sessionID"]==sid)
            .ok_or_else(||Failure(StatusCode::NOT_FOUND,json!({"_tag":"PermissionNotFoundError","requestID":key,"sessionID":sid,"message":"Unknown permission request"})))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    id: Option<String>,
    action: String,
    resources: Vec<String>,
}

pub async fn create(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(ask): Json<Ask>,
) -> Reply {
    if ask.action.trim().is_empty()
        || ask.resources.is_empty()
        || ask.resources.len() > 128
        || ask.action.len() > 256
        || ask
            .resources
            .iter()
            .any(|name| name.trim().is_empty() || name.len() > 4096)
    {
        return Err(invalid());
    }
    let host = host.owner(&sid).await?;
    let key = key(ask.id, "per")?;
    let mut state = host.live()?.lock().await;
    if state.permissions.entries.contains_key(&key) {
        return Err(failure(
            StatusCode::CONFLICT,
            "ConflictError",
            "Request already exists",
        ));
    }
    let effect = super::edits::effect(&host, &sid, &ask.action, &ask.resources).await?;
    if effect != "ask" {
        return Ok(Json(json!({"data":{"id":key,"effect":effect}})));
    }
    let request = json!({"id":key,"sessionID":sid,"action":ask.action,"resources":ask.resources});
    state.permissions.ask(&sid, request.clone(), None)?;
    host.feed.send("permission.asked", &request);
    Ok(Json(json!({"data":{"id":key,"effect":"ask"}})))
}
pub async fn list(State(host): State<Shared>, Path(sid): Path<String>) -> Reply {
    let owner = sid.clone();
    host.read(move |db| require_session(db, &owner)).await?;
    let live = host.live()?.lock().await;
    let entries = live
        .permissions
        .entries
        .values()
        .filter(|item| item.request["sessionID"] == sid)
        .map(|item| &item.request)
        .collect::<Vec<_>>();
    Ok(Json(json!({"data":entries})))
}
pub async fn get(State(host): State<Shared>, Path((sid, key)): Path<(String, String)>) -> Reply {
    let live = host.live()?.lock().await;
    Ok(Json(
        json!({"data":live.permissions.owned(&sid,&key)?.request}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    decision: String,
}
pub async fn reply(
    State(host): State<Shared>,
    Path((sid, key)): Path<(String, String)>,
    Json(answer): Json<Decision>,
) -> Result<StatusCode, Failure> {
    let host = host.owner(&sid).await?;
    let allow = match answer.decision.as_str() {
        "once" => true,
        "reject" => false,
        _ => return Err(invalid()),
    };
    let mut state = host.live()?.lock().await;
    let approvals = &mut state.permissions;
    approvals.owned(&sid, &key)?;
    if !approvals.index.claim(&key) {
        return Err(invalid());
    }
    let pending = approvals.entries.remove(&key).ok_or_else(invalid)?;
    approvals.index.remove(&key);
    if let Some(sender) = pending.sender {
        sender.send(allow).map_err(|_| invalid())?;
    }
    host.feed.send(
        "permission.replied",
        &json!({"sessionID":sid,"requestID":key,"reply":answer.decision}),
    );
    Ok(StatusCode::NO_CONTENT)
}
