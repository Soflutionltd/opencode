use super::{
    Failure, Host, Reply, Shared,
    catalog::Catalog,
    config::Setup,
    failure, invalid,
    nearby::Nearby,
    policies::{Action, Policies},
};
use arccode_agent_runtime::local;
use arccode_server::conversation::Step;
use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, PoisonError, RwLock},
};
use tokio::sync::Semaphore;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub(super) catalog: Option<super::desktop::Catalog>,
    #[serde(rename = "providerID")]
    pub(super) provider: String,
    pub(super) id: String,
    #[serde(default)]
    pub(super) stream: bool,
    pub(super) port: Option<std::num::NonZeroU16>,
    pub(super) client: Option<super::clients::Client>,
    pub(super) remote: Option<super::remote::Remote>,
    /// Whether the Claude Code program answers.
    #[serde(skip)]
    pub(super) claude: bool,
    /// How hard the model can be asked to think, from the least to the most.
    #[serde(skip)]
    pub(super) variants: Vec<super::variants::Variant>,
    /// The one its provider uses when none is asked.
    #[serde(skip)]
    pub(super) preferred: Option<String>,
}
impl Endpoint {
    /// A model of the catalog, used through the account of its provider.
    pub(super) fn listed(provider: &str, model: super::catalog::Model) -> Self {
        Self {
            provider: provider.into(),
            id: model.id.clone(),
            stream: false,
            port: None,
            client: None,
            remote: Some(super::remote::Remote::connected(
                model.api,
                model.base.clone(),
                provider,
                model.traits.clone(),
            )),
            variants: model.variants.clone(),
            preferred: model.preferred.clone(),
            catalog: Some(model.into()),
            claude: false,
        }
    }

    pub(super) fn claude(
        provider: &str,
        id: &str,
        efforts: &[String],
        catalog: super::desktop::Catalog,
    ) -> Self {
        Self {
            provider: provider.into(),
            id: id.into(),
            stream: false,
            port: None,
            client: None,
            remote: None,
            catalog: Some(catalog),
            claude: true,
            variants: efforts
                .iter()
                .map(|own| super::variants::Variant::new(own, json!({"effort":own})))
                .collect(),
            preferred: None,
        }
    }

    /// A model of this computer, which needs no account.
    pub(super) fn nearby(
        provider: &str,
        id: &str,
        remote: super::remote::Remote,
        catalog: super::desktop::Catalog,
    ) -> Self {
        Self {
            provider: provider.into(),
            id: id.into(),
            stream: false,
            port: None,
            client: None,
            remote: Some(remote),
            catalog: Some(catalog),
            claude: false,
            variants: vec![],
            preferred: None,
        }
    }

    /// As the catalog has it. None for a model that is not asked over the network.
    pub(super) fn known(&self) -> Option<super::catalog::Model> {
        let remote = self.remote.as_ref()?;
        let (api, base) = remote.reach();
        let mut own = self.catalog.as_ref()?.known(&self.id, api);
        own.base = base.unwrap_or_default().into();
        own.traits = remote.traits.clone();
        own.variants.clone_from(&self.variants);
        own.preferred.clone_from(&self.preferred);
        Some(own)
    }

    pub(super) fn has(&self, variant: &str) -> bool {
        variant == "default" || self.variant(variant).is_some()
    }

    pub(super) fn variant(&self, id: &str) -> Option<&super::variants::Variant> {
        self.variants.iter().find(|own| own.id == id)
    }

    /// As a session keeps the model it uses.
    pub(super) fn named(&self, variant: Option<&str>) -> Value {
        json!({"providerID":self.provider,"id":self.id,"variant":variant.unwrap_or("default")})
    }

    /// Whether tools can be offered. Clients with their own tool protocol never receive ours.
    pub(super) fn callable(&self) -> bool {
        self.client.is_none()
            && !self.stream
            && self.catalog.as_ref().is_none_or(|catalog| catalog.tools)
    }
}
pub struct Models {
    /// Those of the launch configuration.
    pub(super) entries: Vec<Arc<Endpoint>>,
    pub(super) catalog: Catalog,
    pub(super) nearby: Nearby,
    pub(super) slots: Semaphore,
    pub(super) workers: Semaphore,
    /// The kind of ChatGPT account OpenAI is used through, if any.
    pub(super) signed: RwLock<Option<super::chatgpt::Method>>,
    /// The models the Azure account has, once it says them.
    pub(super) deployed: RwLock<Option<Vec<super::cloud::Deployment>>>,
    /// Those of the Copilot account, once it says them.
    pub(super) copilot: RwLock<Option<Vec<Arc<Endpoint>>>>,
    /// Set when Claude subscriptions can be used.
    pub(super) claude: Option<Arc<super::claude::Claude>>,
}
impl Models {
    pub fn new(entries: Vec<Endpoint>, catalog: Catalog) -> Result<Self, &'static str> {
        let mut keys = HashSet::new();
        let mut profiles = HashSet::new();
        let mut external = HashSet::new();
        for entry in &entries {
            if entry
                .catalog
                .as_ref()
                .is_some_and(|limits| limits.output == 0 || limits.output > limits.context.get())
            {
                return Err("invalid model limits");
            }
            if let Some(client) = &entry.client {
                external.insert(&entry.provider);
                if let Some(account) = &client.account
                    && !profiles.insert(&account.directory)
                {
                    return Err("duplicate account directory");
                }
            }
        }
        for entry in &entries {
            let direct = entry.port.is_some()
                || (!entry.stream
                    && entry
                        .remote
                        .as_ref()
                        .is_some_and(super::remote::Remote::valid));
            match (&entry.port, &entry.client, &entry.remote) {
                (Some(_), None, None) | (None, None, Some(_))
                    if direct
                        && !matches!(
                            entry.provider.as_str(),
                            "codex" | "claude" | "claude-agent"
                        )
                        && !external.contains(&entry.provider)
                        && !entry.provider.starts_with("claude.")
                        && !entry.provider.starts_with("codex.") => {}
                (None, Some(client), None)
                    if !entry.stream && client.valid(&entry.provider, &entry.id) => {}
                _ => return Err("invalid model transport"),
            }
            if [&entry.provider, &entry.id]
                .iter()
                .any(|key| key.trim().is_empty() || key.chars().any(char::is_control))
                || !keys.insert((&entry.provider, &entry.id))
            {
                return Err("invalid local model");
            }
        }
        Ok(Self {
            entries: entries.into_iter().map(Arc::new).collect(),
            nearby: Nearby::new(catalog.real()),
            catalog,
            slots: Semaphore::new(64),
            workers: Semaphore::new(4),
            signed: RwLock::default(),
            deployed: RwLock::default(),
            copilot: RwLock::default(),
            claude: None,
        })
    }

    /// Those of the launch configuration these policies leave.
    pub fn configured(&self, policies: &Policies) -> Vec<Arc<Endpoint>> {
        // A model without an account of its own is known by its provider.
        let open = |entry: &&Arc<Endpoint>| {
            let account = entry
                .remote
                .as_ref()
                .and_then(|own| own.integration.as_ref());
            !policies.denies(Action::Provider, &entry.provider)
                && (account.is_some() || !policies.integration(&entry.provider, None))
        };
        self.entries.iter().filter(open).cloned().collect()
    }

    /// Every model these policies leave. A configured one hides its catalog entry.
    pub fn all(&self, setup: &Setup) -> Vec<Arc<Endpoint>> {
        let policies = &setup.policies;
        let catalog = self.catalog.current();
        let signed = *self.signed.read().unwrap_or_else(PoisonError::into_inner);
        let plan = signed.and_then(|method| catalog.plans.get(&method));
        let own = |entry: &&Arc<Endpoint>| {
            let same = |own: &Arc<Endpoint>| own.provider == entry.provider && own.id == entry.id;
            !self.entries.iter().any(same)
        };
        let mut denied = BTreeMap::new();
        let mut open = |entry: &&Arc<Endpoint>| {
            let provider = &entry.provider;
            let denied = denied
                .entry(provider.clone())
                .or_insert_with(|| policies.denies(Action::Provider, provider));
            !*denied
        };
        let configured = setup.providers.iter();
        let configured = configured.filter(|(id, _)| !policies.denies(Action::Provider, id));
        let configured = configured.map(|(id, own)| (id.as_str(), own));
        let configured = configured.collect::<Vec<_>>();
        let listed = catalog
            .models
            .iter()
            .filter(|entry| open(entry) && own(entry))
            .map(|entry| {
                let plan = plan.filter(|_| entry.provider == "openai");
                let own = plan.and_then(|plan| plan.models.get(&entry.id));
                own.unwrap_or(entry).clone()
            });
        let mut listed = listed.collect::<Vec<_>>();
        let deployed = self.deployed.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(deployed) = &*deployed {
            listed = available(listed, deployed);
        }
        drop(deployed);
        let copilot = self.copilot.read().unwrap_or_else(PoisonError::into_inner);
        if let Some(copilot) = &*copilot {
            listed.retain(|entry| entry.provider != super::copilot::ID);
            let copilot = copilot.iter().filter(|entry| open(entry) && own(entry));
            listed.extend(copilot.cloned());
        }
        drop(copilot);
        let mut near = self.nearby.models(setup);
        near.retain(|entry| {
            !policies.denies(Action::Provider, &entry.provider)
                && !policies.integration(&entry.provider, None)
                && own(&entry)
        });
        let mut known = self.configured(policies);
        let mut last = near;
        if !configured.is_empty() {
            listed.append(&mut last);
            listed = super::own::apply(&configured, listed);
            listed.retain(|entry| own(&entry));
        }
        known.extend(listed);
        if let Some(claude) = &self.claude
            && !policies.denies(Action::Provider, super::claude::ID)
        {
            known.extend(claude.models());
        }
        known.extend(last);
        known
    }
}
/// Those of Azure under the names the user gave them, and none that they did not make available.
fn available(
    listed: Vec<Arc<Endpoint>>,
    deployed: &[super::cloud::Deployment],
) -> Vec<Arc<Endpoint>> {
    let mut found = Vec::new();
    for entry in listed {
        if entry.provider != "azure" {
            found.push(entry);
            continue;
        }
        let same = |own: &&super::cloud::Deployment| {
            // Azure writes some models in another way than the catalog. Their name then says it.
            own.model.eq_ignore_ascii_case(&entry.id) || own.name.eq_ignore_ascii_case(&entry.id)
        };
        for own in deployed.iter().filter(same) {
            let Some(mut model) = entry.known() else {
                continue;
            };
            let id = own.name.to_lowercase();
            if id != entry.id {
                model.name = format!("{} ({})", model.name, own.name);
            }
            model.id = id;
            model.traits.model = Some(own.name.clone());
            found.push(Arc::new(Endpoint::listed("azure", model)));
        }
    }
    found
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Model {
    #[serde(rename = "providerID")]
    pub(super) provider: String,
    pub(super) id: String,
    pub(super) variant: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    prompt: String,
    model: Option<Model>,
}

fn unavailable() -> Failure {
    failure(
        StatusCode::SERVICE_UNAVAILABLE,
        "ServiceUnavailableError",
        "Local generation unavailable",
    )
}
pub(super) fn select(host: &Host, requested: Option<Model>) -> Result<Arc<Endpoint>, Failure> {
    let known = host.models.all(&host.setup);
    let default = known.first().ok_or_else(unavailable)?;
    let entry = if let Some(model) = requested {
        let error = |tag: &str, status: StatusCode| {
            Failure(
                status,
                json!({"_tag":tag,"providerID":model.provider,"modelID":model.id,"message":"Local model unavailable"}),
            )
        };
        if !known.iter().any(|entry| entry.provider == model.provider) {
            return Err(error("ProviderNotFoundError", StatusCode::NOT_FOUND));
        }
        let entry = known
            .iter()
            .find(|entry| entry.provider == model.provider && entry.id == model.id)
            .ok_or_else(|| error("ModelNotFoundError", StatusCode::NOT_FOUND))?;
        if model
            .variant
            .as_deref()
            .is_some_and(|variant| !entry.has(variant))
        {
            return Err(Failure(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({"_tag":"UnsupportedModelError","providerID":model.provider,"modelID":model.id,"capability":"variant","message":"Unsupported local variant"}),
            ));
        }
        entry
    } else {
        default
    };
    Ok(entry.clone())
}
pub async fn text(State(host): State<Shared>, input: Result<Json<Input>, JsonRejection>) -> Reply {
    let Json(input) = input.map_err(|_| invalid())?;
    let models = &host.models;
    let variant = input.model.as_ref().and_then(|own| own.variant.clone());
    let entry = match input.model {
        None if host.interactive.is_some() => super::connect::preferred(&host).await?,
        chosen => select(&host, chosen)?,
    };
    let _slot = models.slots.try_acquire().map_err(|_| unavailable())?;
    if entry.claude {
        let step = Step {
            messages: vec![json!({"role":"user","content":input.prompt})],
            model: entry.named(variant.as_deref()),
            ..Step::default()
        };
        let text = super::interactive::alone(&host, "", &entry, &step, None).await?;
        return Ok(Json(json!({"data":{"text":text.answer()}})));
    }
    if let Some(remote) = &entry.remote {
        let access = super::connect::access(&host, &entry, remote, None).await?;
        let text = remote
            .text(&entry, &access, input.prompt, variant.as_deref())
            .await?;
        return Ok(Json(json!({"data":{"text":text}})));
    }
    let text = local::generate(
        entry.port.ok_or_else(unavailable)?.get(),
        &entry.id,
        &input.prompt,
    )
    .await
    .map_err(|err| {
        let reason = match err {
            local::Failure::Status(401 | 403) => "authentication",
            local::Failure::Status(429) => "rate_limit",
            local::Failure::Status(400 | 422) => "invalid_request",
            local::Failure::Status(503) => "overloaded",
            local::Failure::ContentFilter => "content_filter",
            _ => "provider",
        };
        let mut error = json!({
            "_tag": "ProviderRequestError",
            "providerID": entry.provider,
            "reason": reason,
            "message": "Local generation failed"
        });
        if let local::Failure::Status(code) = err {
            error["status"] = json!(code);
        }
        Failure(StatusCode::BAD_GATEWAY, error)
    })?;
    Ok(Json(json!({"data":{"text":text}})))
}
#[cfg(test)]
mod tests {
    #[test]
    fn loopback_must_not_impersonate_account_providers() {
        for id in ["codex", "claude", "codex.home", "claude.dev"] {
            let model = serde_json::from_value(
                serde_json::json!({"id":"default","providerID":id,"port":9001}),
            )
            .unwrap();
            assert!(super::Models::new(vec![model], Default::default()).is_err());
        }
    }
}
