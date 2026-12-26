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
    released: u64,
    pub(super) context: std::num::NonZeroU32,
    /// Zero when the models.dev catalog does not know it.
    pub(super) output: u32,
    #[serde(skip)]
    name: Option<String>,
    #[serde(skip)]
    family: Option<String>,
    #[serde(skip)]
    status: Option<String>,
    #[serde(skip)]
    cost: Vec<Value>,
    #[serde(skip, default = "yes")]
    pub(super) tools: bool,
}

fn yes() -> bool {
    true
}

impl From<super::catalog::Model> for Catalog {
    fn from(model: super::catalog::Model) -> Self {
        Self {
            released: model.released.max(0) as u64,
            context: model
                .context
                .try_into()
                .unwrap_or(std::num::NonZeroU32::MIN),
            output: model.output,
            name: Some(model.name),
            family: model.family,
            status: Some(model.status),
            cost: model.cost,
            tools: model.tools,
        }
    }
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
        None => catalog.name.as_ref().unwrap_or(&entry.id),
    };
    let mut info = json!({"id":entry.id,"modelID":entry.id,"providerID":entry.provider,
        "time":{"released":catalog.released},"limit":{"context":catalog.context,"output":catalog.output},"cost":catalog.cost,
        "type":"chat","name":name,"enabled":true,"status":catalog.status.as_deref().unwrap_or("active"),
        "variants":[{"id":"default"}],
        "capabilities":{"tools":(!host.sources.is_empty() || host.tools.is_some()) && entry.callable(),"input":["text"],"output":["text"]}});
    if let Some(family) = &catalog.family {
        info["family"] = json!(family);
    }
    Ok(info)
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
                .is_none_or(|kinds| kinds.split(',').any(|kind| kind == "chat"))
        })
        .map(|entry| model(&host, &entry))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Json(
        json!({"location":{"directory":host.feed.directory},"data":entries}),
    ))
}

pub async fn preferred(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host)?;
    let mut reply = json!({"location":{"directory":host.feed.directory}});
    if let Some(entry) = super::connect::usual(&host).await? {
        reply["data"] = model(&host, &entry)?;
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
