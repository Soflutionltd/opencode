//! Account identities are opaque aliases. Only the trusted launcher supplies paths.
use super::{Failure, Reply, Shared, failure, generate::Models, terminal::Scope};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub fn bindings(models: &Models) -> Vec<(&str, Vec<u8>)> {
    models
        .entries
        .iter()
        .filter_map(|entry| {
            let account = entry.client.as_ref()?.account.as_ref()?;
            let hash = Sha256::digest(account.directory.as_os_str().as_encoded_bytes());
            Some((entry.provider.as_str(), hash.to_vec()))
        })
        .collect()
}
/// Configured providers, and those of the catalog that can answer now.
pub async fn catalog(host: &Shared) -> Result<BTreeMap<String, Value>, Failure> {
    let mut providers = BTreeMap::new();
    let ready = super::connect::ready(host).await?;
    let configured = host.models.configured(&host.setup.policies);
    for entry in configured.iter().chain(&ready) {
        let id = entry.provider.as_str();
        if providers.contains_key(id) {
            continue;
        }
        let mut info = json!({"id":id,"name":id,"activation":"enabled","package":"arccode:local"});
        if let Some(integration) = entry.remote.as_ref().and_then(|r| r.integration.as_ref()) {
            info["integrationID"] = json!(integration);
            info["name"] = json!(host.integration_name(integration));
        }
        // One made from another goes by its name, unless it has its own.
        let own = host.setup.providers.iter().filter(|(own, _)| own == id);
        let own = own.map(|(_, own)| own).collect::<Vec<_>>();
        let canonical = own.iter().rev().find_map(|own| own.canonical.as_ref());
        if let Some(canonical) = canonical
            && own.iter().all(|own| own.name.is_none())
        {
            info["name"] = json!(host.integration_name(canonical));
        }
        if let Some(name) = super::nearby::named(id) {
            info["name"] = json!(name);
        }
        if entry.claude {
            info["integrationID"] = json!(id);
            info["name"] = json!(super::claude::NAME);
        }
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
        providers.insert(id.to_owned(), info);
    }
    for own in super::connect::makers(host).await? {
        let id = own.provider.as_str();
        providers.entry(id.to_owned()).or_insert_with(|| {
            json!({"id":id,"name":host.integration_name(id),"activation":"enabled",
                "package":"arccode:local","integrationID":id})
        });
    }
    // Someone with both sees which one uses the Claude plan, and which one is paid by use.
    if providers.contains_key("anthropic")
        && let Some(own) = providers.get_mut(super::claude::ID)
    {
        own["name"] = json!(format!(
            "{} ({})",
            super::claude::NAME,
            super::claude::LOGIN
        ));
    }
    Ok(providers)
}
pub async fn list(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    Ok(Json(
        json!({"location":host.location(),"data":catalog(&host).await?.into_values().collect::<Vec<_>>()}),
    ))
}
pub async fn one(
    State(host): State<Shared>,
    Path(provider): Path<String>,
    Query(scope): Query<Scope>,
) -> Reply {
    let host = scope.select(&host).await?;
    let info = catalog(&host)
        .await?
        .remove(provider.as_str())
        .ok_or_else(|| {
            failure(
                StatusCode::NOT_FOUND,
                "ProviderNotFoundError",
                "Unknown provider",
            )
        })?;
    Ok(Json(json!({"location":host.location(),"data":info})))
}
