use super::{
    Failure, Host, Reply, Shared,
    access::{COMMAND, PROGRAM, Verdict, Wanted, access},
    failure,
    interactive::key,
    invalid,
    read::require_session,
    terminal::Scope,
    unavailable,
};
use arccode_agent_engine::control::ApprovalIndex;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};
use tokio::sync::oneshot;

/// What the user decided about a request a tool waits for.
pub enum Answer {
    Allowed,
    /// Ends the execution.
    Declined,
    /// Refused with advice, which the model can follow.
    Corrected(String),
}

struct Pending {
    request: Value,
    project: String,
    directory: PathBuf,
    sender: Option<oneshot::Sender<Answer>>,
}

/// The request clients show, from what was asked and the verdict that wants an answer.
pub fn request(
    key: &str,
    sid: &str,
    wanted: &Wanted,
    verdict: Verdict,
    source: Option<Value>,
) -> Value {
    let mut request =
        json!({"id":key,"sessionID":sid,"action":wanted.action,"resources":wanted.resources});
    if let Some(source) = source {
        request["source"] = source;
    }
    let Verdict::Ask {
        save,
        metadata,
        message,
    } = verdict
    else {
        return request;
    };
    if metadata.is_object() {
        request["metadata"] = metadata;
    }
    if !save.is_empty() {
        request["save"] = json!(save);
    }
    if let Some(message) = message {
        request["message"] = json!(message);
    }
    request
}

fn strings(value: &Value) -> Vec<String> {
    let items = value.as_array().into_iter().flatten();
    items
        .filter_map(|item| Some(item.as_str()?.to_owned()))
        .collect()
}

#[derive(Default)]
pub struct Approvals {
    index: ApprovalIndex,
    entries: BTreeMap<String, Pending>,
}
impl Approvals {
    /// What waits for an answer, in every folder.
    pub fn all(&self) -> impl Iterator<Item = &Value> {
        self.entries.values().map(|own| &own.request)
    }

    pub fn pending(&self, sid: &str) -> bool {
        self.entries
            .values()
            .any(|entry| entry.request["sessionID"] == sid)
    }
    pub fn ask(
        &mut self,
        sid: &str,
        host: &Host,
        request: Value,
        sender: Option<oneshot::Sender<Answer>>,
    ) -> Result<String, Failure> {
        let key = request["id"].as_str().ok_or_else(invalid)?.to_owned();
        if self.entries.len() >= 256 {
            return Err(unavailable());
        }
        let message = request["source"]["messageID"].as_str().map(str::to_owned);
        let required = request["metadata"]["required"] == true;
        if !self
            .index
            .insert(key.clone(), sid.into(), message, required)
        {
            return Err(failure(
                StatusCode::CONFLICT,
                "ConflictError",
                "Request already exists",
            ));
        }
        let pending = Pending {
            request,
            project: host.project.clone(),
            directory: host.feed.directory.clone(),
            sender,
        };
        self.entries.insert(key.clone(), pending);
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
    /// Forgets everything a session asked.
    pub fn leave(&mut self, sid: &str) {
        for key in self.index.session(sid) {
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
    #[serde(default)]
    save: Vec<String>,
    #[serde(default)]
    metadata: Value,
    source: Option<Source>,
    /// Accepted for compatibility: this service has one agent.
    #[serde(rename = "agent")]
    _agent: Option<String>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Source {
    r#type: String,
    #[serde(rename = "messageID")]
    message: String,
    id: String,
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
    let wanted = Wanted {
        action: &ask.action,
        resources: &ask.resources,
        save: &ask.save,
        metadata: &ask.metadata,
    };
    let verdict = access(&host, &sid).await?.verdict(&wanted).await?;
    let effect = match &verdict {
        Verdict::Allow => "allow",
        Verdict::Deny(_) => "deny",
        Verdict::Ask { .. } => "ask",
    };
    if effect == "ask" {
        let request = request(
            &key,
            &sid,
            &wanted,
            verdict,
            ask.source.map(|source| json!(source)),
        );
        state.permissions.ask(&sid, &host, request.clone(), None)?;
        host.feed.send("permission.asked", &request);
    }
    Ok(Json(json!({"data":{"id":key,"effect":effect}})))
}

/// Every request waiting in a folder.
pub async fn waiting(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    let live = host.live()?.lock().await;
    let entries = live.permissions.entries.values();
    let entries = entries
        .filter(|item| item.directory == host.feed.directory)
        .map(|item| &item.request)
        .collect::<Vec<_>>();
    Ok(Json(json!({"location":host.location(),"data":entries})))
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
    /// What to do instead, for a refusal.
    message: Option<String>,
}

/// Hands the answer to whoever waits for it.
fn settle(host: &Shared, approvals: &mut Approvals, key: &str, decision: &Decision) {
    approvals.index.remove(key);
    let Some(pending) = approvals.entries.remove(key) else {
        return;
    };
    if let Some(sender) = pending.sender {
        let advice = decision.message.clone().filter(|text| !text.is_empty());
        let answer = match (decision.decision.as_str(), advice) {
            ("reject", Some(advice)) => Answer::Corrected(advice),
            ("reject", None) => Answer::Declined,
            _ => Answer::Allowed,
        };
        // Nobody waits any more when the execution was interrupted meanwhile.
        let _ = sender.send(answer);
    }
    host.feed.send(
        "permission.replied",
        &json!({"sessionID":pending.request["sessionID"],"requestID":key,"reply":decision.decision}),
    );
}

pub async fn reply(
    State(host): State<Shared>,
    Path((sid, key)): Path<(String, String)>,
    Json(answer): Json<Decision>,
) -> Result<StatusCode, Failure> {
    if !matches!(answer.decision.as_str(), "once" | "always" | "reject") {
        return Err(invalid());
    }
    let host = host.owner(&sid).await?;
    let mut state = host.live()?.lock().await;
    let approvals = &mut state.permissions;
    let request = &approvals.owned(&sid, &key)?.request;
    let message = request["source"]["messageID"].as_str().map(str::to_owned);
    let save = strings(&request["save"]);
    let always = answer.decision == "always" && !save.is_empty();
    if always {
        let action = match request["metadata"]["lasting"].as_str() {
            Some(kind @ (COMMAND | PROGRAM)) => kind,
            _ => request["action"].as_str().ok_or_else(invalid)?,
        };
        let action = action.to_owned();
        let project = host.project.clone();
        host.persist(move |db| {
            db.save_permissions(&project, &action, &save)
                .map_err(|_| unavailable())
        })
        .await?;
    }
    settle(&host, approvals, &key, &answer);
    if answer.decision == "reject" {
        for key in approvals.index.siblings(&sid, message.as_deref()) {
            settle(&host, approvals, &key, &answer);
        }
    }
    if !always {
        return Ok(StatusCode::NO_CONTENT);
    }
    // What was just allowed may also answer other conversations of the project.
    for key in approvals.index.recheck() {
        let Some(pending) = approvals.entries.get(&key) else {
            continue;
        };
        let request = &pending.request;
        if pending.project != host.project {
            continue;
        }
        let (Some(owner), Some(action)) =
            (request["sessionID"].as_str(), request["action"].as_str())
        else {
            continue;
        };
        let wanted = Wanted {
            action,
            resources: &strings(&request["resources"]),
            save: &[],
            metadata: &request["metadata"],
        };
        let allowed = match access(&host, owner).await {
            Ok(access) => access.allows(&wanted),
            Err(failure) => Err(failure),
        };
        // It keeps waiting for the user when its rules cannot be read.
        if matches!(allowed, Ok(true)) {
            settle(&host, approvals, &key, &answer);
        }
    }
    Ok(StatusCode::NO_CONTENT)
}
