//! Desktop picker projections for a single interactive project. No implicit discovery.
use super::{Reply, Shared, terminal::Scope};
use axum::{
    Json,
    extract::{Path, Query, State},
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    released: std::num::NonZeroU64,
    pub(super) context: std::num::NonZeroU32,
    pub(super) output: std::num::NonZeroU32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filter {
    #[serde(rename = "location[directory]")]
    directory: Option<std::path::PathBuf>,
    types: Option<String>,
}

fn model(host: &Shared, entry: &super::generate::Endpoint) -> Result<Value, super::Failure> {
    let catalog = entry.catalog.as_ref().ok_or_else(|| {
        super::failure(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "ServiceUnavailableError",
            "Model metadata unavailable",
        )
    })?;
    let name = match &entry.client {
        Some(client) if client.provider() == "codex" => "ChatGPT",
        Some(_) => "Claude",
        None => &entry.id,
    };
    Ok(
        json!({"id":entry.id,"modelID":entry.id,"providerID":entry.provider,
        "time":{"released":catalog.released},"limit":{"context":catalog.context,"output":catalog.output},"cost":[],
        "type":"language","name":name,"enabled":true,"status":"active",
        "variants":[{"id":"default"}],
        "capabilities":{"tools":(!host.sources.is_empty() || host.tools.is_some()) && entry.client.is_none() && !entry.stream,"input":["text"],"output":["text"]}}),
    )
}

pub async fn models(State(host): State<Shared>, Query(filter): Query<Filter>) -> Reply {
    let host = host.at(filter.directory.as_deref())?;
    let entries = super::connect::ready(&host)
        .await?
        .into_iter()
        .filter(|_| {
            filter
                .types
                .as_deref()
                .is_none_or(|kind| kind == "language")
        })
        .map(|entry| model(&host, entry))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Json(
        json!({"location":{"directory":host.feed.directory},"data":entries}),
    ))
}

pub async fn preferred(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host)?;
    let mut reply = json!({"location":{"directory":host.feed.directory}});
    if let Some(entry) = super::connect::ready(&host).await?.first() {
        reply["data"] = model(&host, entry)?;
    }
    Ok(Json(reply))
}

fn build() -> Value {
    json!({"id":"build","name":"Build","mode":"primary","hidden":false,
        "request":{"settings":{},"headers":{},"body":{}},"permissions":[]})
}

pub async fn agents(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host)?;
    Ok(Json(
        json!({"location":{"directory":host.feed.directory},"data":[build()]}),
    ))
}
pub async fn agent(
    State(host): State<Shared>,
    Path(id): Path<String>,
    Query(scope): Query<Scope>,
) -> Reply {
    let host = scope.select(&host)?;
    if id != "build" {
        return Err(super::failure(
            axum::http::StatusCode::NOT_FOUND,
            "AgentNotFoundError",
            "Unknown agent",
        ));
    }
    Ok(Json(
        json!({"location":{"directory":host.feed.directory},"data":build()}),
    ))
}

pub async fn config(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host)?;
    // The launcher provides endpoints over stdin. There are no editable config documents.
    Ok(Json(
        json!({"location":{"directory":host.feed.directory},"data":[]}),
    ))
}
