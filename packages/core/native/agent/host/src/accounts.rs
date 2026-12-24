//! Account identities are opaque aliases. Only the trusted launcher supplies paths.
use super::{Reply, Shared, Store, failure, generate::Models, terminal::Scope};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub fn bind(store: &mut Store, models: &Models) -> Result<(), &'static str> {
    let bindings = models
        .entries
        .iter()
        .filter_map(|entry| {
            let account = entry.client.as_ref()?.account.as_ref()?;
            let hash = Sha256::digest(account.directory.as_os_str().as_encoded_bytes());
            Some((entry.provider.as_str(), hash.to_vec()))
        })
        .collect::<Vec<_>>();
    store
        .bind_accounts(&bindings)
        .map_err(|_| "account profile changed")
}
fn catalog(host: &Shared) -> BTreeMap<&str, Value> {
    let mut providers = BTreeMap::new();
    for entry in &host.models.entries {
        let id = entry.provider.as_str();
        let mut info = json!({"id":id,"name":id,"activation":"enabled","package":"arccode:local"});
        if let Some(client) = &entry.client {
            let canonical = client.provider();
            let name = if canonical == "codex" {
                "ChatGPT"
            } else {
                "Claude"
            };
            info["canonical"] = json!(canonical);
            info["package"] = json!(format!("arccode:{canonical}"));
            info["name"] = json!(name);
            if let Some(account) = &client.account {
                info["name"] = json!(format!("{name} ({})", account.id));
                info["experimental"] = json!({"identity":account.id});
            }
        }
        providers.insert(id, info);
    }
    providers
}
pub async fn list(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    scope.check(&host)?;
    Ok(Json(
        json!({"location":{"directory":host.feed.directory},"data":catalog(&host).into_values().collect::<Vec<_>>()}),
    ))
}
pub async fn one(
    State(host): State<Shared>,
    Path(provider): Path<String>,
    Query(scope): Query<Scope>,
) -> Reply {
    scope.check(&host)?;
    let info = catalog(&host).remove(provider.as_str()).ok_or_else(|| {
        failure(
            StatusCode::NOT_FOUND,
            "ProviderNotFoundError",
            "Unknown provider",
        )
    })?;
    Ok(Json(
        json!({"location":{"directory":host.feed.directory},"data":info}),
    ))
}
