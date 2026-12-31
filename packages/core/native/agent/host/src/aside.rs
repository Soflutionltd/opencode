//! What clients do with a conversation without writing in it as the user: questions beside it, notices,
//! what the model still reads of it, and the statistics of all of them.
use super::{
    Failure, Reply, Shared, compaction, failure, generate, guidance,
    interactive::{self, Frame, Kind},
    invalid, message,
    read::{missing, require_session},
    shell, unavailable,
};
use arccode_server::{
    attached,
    conversation::now,
    stats::{Asked, Detail},
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use jiff::tz::TimeZone;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Environment {
    variables: BTreeMap<String, String>,
}

/// Commands of this session run with the variables of the terminal it was opened from.
pub async fn environment(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Environment>,
) -> Result<StatusCode, Failure> {
    let wrong = |(name, value): (&String, &String)| {
        name.is_empty() || name.contains(['=', '\0']) || value.contains('\0')
    };
    if input.variables.iter().any(wrong) {
        return Err(invalid());
    }
    let owner = sid.clone();
    host.read(move |db| require_session(db, &owner)).await?;
    shell::locked(&host.surroundings).insert(sid, input.variables);
    Ok(StatusCode::NO_CONTENT)
}

/// The messages after the last summary, and that summary.
pub async fn context(State(host): State<Shared>, Path(sid): Path<String>) -> Reply {
    host.read(move |db| {
        require_session(db, &sid)?;
        let rows = db.context_rows(&sid).map_err(|_| unavailable())?;
        let rows = rows.into_iter().map(|row| message::render(db, row));
        Ok(Json(json!({"data":rows.collect::<Result<Vec<_>, _>>()?})))
    })
    .await
}

#[derive(Deserialize)]
pub struct Range {
    from: Option<f64>,
    to: Option<f64>,
    project: Option<String>,
    timezone: Option<String>,
    tools: Option<String>,
}

pub async fn stats(State(host): State<Shared>, Query(query): Query<Range>) -> Reply {
    let refused = |text: &str| failure(StatusCode::BAD_REQUEST, "InvalidRequestError", text);
    let zone = query.timezone.as_deref().unwrap_or("UTC");
    let asked = Asked {
        from: query.from.map(|from| from as i64),
        to: query.to.map_or_else(now, |to| to as i64),
        project: query.project.filter(|own| !own.is_empty()),
        zone: TimeZone::get(zone).map_err(|_| refused("Unknown time zone"))?,
        detail: match query.tools.as_deref() {
            None | Some("summary") => Detail::Summary,
            Some("none") => Detail::None,
            Some("detail") => Detail::Tools,
            Some(_) => return Err(invalid()),
        },
    };
    if asked.from.is_some_and(|from| from >= asked.to) {
        return Err(refused("from must be before to"));
    }
    host.read(move |db| {
        let stats = db.stats(&asked).map_err(|_| unavailable())?;
        Ok(Json(json!({"data":stats})))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notice {
    id: Option<String>,
    text: String,
    description: Option<String>,
    metadata: Option<serde_json::Map<String, Value>>,
    delivery: Option<String>,
    resume: Option<bool>,
}

/// A message the model reads and the user did not type.
pub async fn synthetic(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Notice>,
) -> Reply {
    host.live()?;
    let host = host.owner(&sid).await?;
    let mid = interactive::key(input.id, "msg")?;
    let delivery = input.delivery.unwrap_or_else(|| "steer".into());
    if !matches!(delivery.as_str(), "steer" | "queue")
        || input.text.len() > 128 * 1024
        // The marks of the service itself, which clients must not give.
        || input.metadata.iter().any(|own| own.contains_key("source"))
    {
        return Err(invalid());
    }
    let mut payload = json!({"text":input.text});
    if let Some(description) = input.description {
        payload["description"] = json!(description);
    }
    if let Some(metadata) = input.metadata {
        payload["metadata"] = json!(metadata);
    }
    let resume = input.resume.unwrap_or(true);
    // As for a prompt, losing the client must not lose the wake.
    let work = async move {
        let mut state = host.live()?.lock().await;
        if state.stopping() {
            return Err(unavailable());
        }
        let owner = sid.clone();
        let admission = host.persist(move |db| {
            require_session(db, &owner)?;
            let found = db.admit_synthetic(&owner, &mid, &payload, &delivery, resume);
            found.map_err(|_| unavailable())?.ok_or_else(|| {
                let text =
                    format!("Synthetic input ID conflicts with an existing durable record: {mid}");
                let mut known = failure(StatusCode::CONFLICT, "ConflictError", &text);
                known.1["resource"] = json!(mid);
                known
            })
        });
        let admission = admission.await?;
        let item = admission.item.clone();
        interactive::noticed(&host, &sid, admission);
        if resume {
            interactive::wake(&mut state, &host, sid);
        }
        Ok(Json(json!({"data":item})))
    };
    tokio::spawn(work).await.map_err(|_| unavailable())?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    prompt: String,
    #[serde(default)]
    files: Vec<super::attach::File>,
    #[serde(default)]
    skills: Vec<super::skills::Named>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SideQuestion {
    question: String,
}

/// A paired phone can ask for text, never attach paths or skills through this route.
pub async fn btw(
    host: State<Shared>,
    session: Path<String>,
    Json(input): Json<SideQuestion>,
) -> Reply {
    let question = input.question.trim();
    if question.is_empty() {
        return Err(invalid());
    }
    generate(host, session, Json(Question {
        prompt: format!("Answer this side question briefly from the existing conversation. Do not use tools or take actions.\n\n{question}"),
        files: Vec::new(),
        skills: Vec::new(),
    })).await
}

/// One answer that knows the conversation and leaves no trace in it but its cost.
pub async fn generate(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Question>,
) -> Reply {
    host.live()?;
    let host = host.owner(&sid).await?;
    if input.prompt.trim().is_empty() || input.prompt.len() > 128 * 1024 {
        return Err(invalid());
    }
    let _servers = host.mcp.as_ref().map(super::mcp::Servers::lease);
    let asked = interactive::compose(&host, input.prompt, input.files, vec![], input.skills);
    let asked = asked.await?;
    let guidance = guidance::current(&host, &sid).await?;
    let owner = sid.clone();
    let step = host.persist(move |db| {
        if !db.session_exists(&owner).map_err(|_| unavailable())? {
            return Err(missing(&owner));
        }
        let step = db.native_history(&owner, guidance.as_ref());
        step.map_err(|_| unavailable())
    });
    let mut step = step.await?;
    let model = serde_json::from_value(step.model.clone()).map_err(|_| invalid())?;
    let endpoint = generate::select(&host, Some(model))?;
    let agent = host.setup.agents.find(&step.agent).ok_or_else(invalid)?;
    // What the conversation is sent with, so that the provider still has it in its cache.
    let (tools, prompt) = interactive::kit(&host, &sid, &endpoint, &agent).await?;
    let (text, media) = attached::user(&asked);
    let mut asked = json!({"role":"user","content":text});
    if !media.is_empty() {
        asked["media"] = media.into();
    }
    step.messages.push(asked);
    let mut frame = Frame {
        kind: Kind::Branch,
        size: None,
        tools: &tools,
        prompt: prompt.as_deref(),
        request: &agent.request,
    };
    frame.size = Some(compaction::size(&step, &frame));
    let turn = {
        let slot = host.models.slots.acquire().await;
        let _slot = slot.map_err(|_| unavailable())?;
        interactive::infer(&host, &sid, &endpoint, &step, &frame, |_| {}).await?
    };
    let (text, usage) = (turn.answer(), turn.usage);
    interactive::spend(&host, &sid, "generate", usage).await?;
    Ok(Json(
        json!({"data":{"text":text,"tokens":usage.tokens(),"cost":usage.cost}}),
    ))
}
