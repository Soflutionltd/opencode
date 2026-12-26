//! Desktop picker projections for a single interactive project. No implicit discovery.
use super::{Reply, Shared, terminal::Scope};
use axum::{
    Json,
    extract::{Query, State},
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
    /// Zero when only the window is known.
    #[serde(default)]
    input: u32,
    /// What the model can be shown besides text: `image`, `pdf`, `audio`, `video`.
    #[serde(default)]
    pub(super) media: Vec<String>,
    #[serde(skip)]
    name: Option<String>,
    #[serde(skip)]
    family: Option<String>,
    #[serde(skip)]
    status: Option<String>,
    #[serde(skip)]
    pub(super) cost: Vec<Value>,
    #[serde(skip, default = "yes")]
    pub(super) tools: bool,
    /// Whether it costs nothing.
    #[serde(skip)]
    pub(super) free: bool,
}

impl Catalog {
    /// A model of this computer. It costs nothing, but it is not one given away.
    pub(super) fn nearby(
        name: String,
        family: Option<String>,
        context: u32,
        tools: bool,
        sees: bool,
    ) -> Self {
        Self {
            released: 0,
            context: context.try_into().unwrap_or(std::num::NonZeroU32::MIN),
            output: 32_000,
            input: 0,
            media: sees.then(|| "image".into()).into_iter().collect(),
            name: Some(name),
            family,
            status: None,
            cost: vec![],
            tools,
            free: false,
        }
    }

    /// A model of Claude Code, which does not tell how much it can write.
    pub(super) fn claude(
        name: String,
        family: Option<String>,
        hidden: bool,
        context: u32,
        cost: Vec<Value>,
    ) -> Self {
        Self {
            released: 0,
            context: context.try_into().unwrap_or(std::num::NonZeroU32::MIN),
            output: 0,
            input: 0,
            media: vec!["image".into(), "pdf".into()],
            name: Some(name),
            family,
            // Not offered any more, but conversations go on with it.
            status: hidden.then(|| "deprecated".into()),
            cost,
            tools: true,
            free: false,
        }
    }

    pub(super) fn active(&self) -> bool {
        self.status
            .as_deref()
            .is_none_or(|status| status == "active")
    }

    /// The longest prompt the model takes.
    pub(super) fn window(&self) -> u64 {
        let context = self.context.get();
        match self.input {
            0 => context.into(),
            input => input.min(context).into(),
        }
    }

    /// The longest reply it writes.
    pub(super) fn reply(&self) -> u64 {
        match self.output {
            0 => 32_000,
            output => output.min(256_000).into(),
        }
    }

    /// As the catalog has it, but for how it is asked.
    pub(super) fn known(&self, id: &str, api: super::api::Api) -> super::catalog::Model {
        super::catalog::Model {
            id: id.into(),
            name: self.name.clone().unwrap_or_else(|| id.into()),
            family: self.family.clone(),
            api,
            base: String::new(),
            released: self.released as i64,
            context: self.context.get(),
            input: self.input,
            media: self.media.clone(),
            output: self.output,
            tools: self.tools,
            status: self.status.clone().unwrap_or_else(|| "active".into()),
            cost: self.cost.clone(),
            free: self.free,
            variants: vec![],
            preferred: None,
            traits: Default::default(),
        }
    }

    pub(super) fn released(&self) -> u64 {
        self.released
    }

    pub(super) fn family(&self) -> Option<&str> {
        self.family.as_deref()
    }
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
            input: model.input,
            media: model.media,
            name: Some(model.name),
            family: model.family,
            status: Some(model.status),
            cost: model.cost,
            tools: model.tools,
            free: model.free,
        }
    }
}

fn name_of(entry: &super::generate::Endpoint) -> &str {
    entry
        .remote
        .as_ref()
        .map_or(&entry.id, |own| own.name(entry))
}

pub fn model(host: &Shared, entry: &super::generate::Endpoint) -> Result<Value, super::Failure> {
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
    let inputs = ["text"].into_iter();
    let inputs = inputs.chain(catalog.media.iter().map(String::as_str));
    let inputs = inputs.collect::<Vec<_>>();
    let mut info = json!({"id":entry.id,"modelID":name_of(entry),"providerID":entry.provider,
        "time":{"released":catalog.released},"limit":{"context":catalog.context,"output":catalog.output},"cost":catalog.cost,
        "type":"chat","name":name,"enabled":true,"status":catalog.status.as_deref().unwrap_or("active"),
        "variants":entry.variants,
        "capabilities":{"tools":(!host.sources.is_empty() || host.tools.is_some()) && entry.callable(),"input":inputs,"output":["text"]}});
    if let Some(body) = entry.remote.as_ref().map(|own| &own.traits.body)
        && body.is_object()
    {
        info["body"] = body.clone();
    }
    if let Some(preferred) = &entry.preferred {
        info["experimental"] = json!({"defaultVariant":preferred});
    }
    if catalog.input > 0 {
        info["limit"]["input"] = json!(catalog.input);
    }
    if let Some(family) = &catalog.family {
        info["family"] = json!(family);
    }
    Ok(info)
}

/// A client asks for several types by repeating the field.
pub async fn models(
    State(host): State<Shared>,
    Query(filter): Query<Vec<(String, String)>>,
) -> Reply {
    let mut directory = None;
    let mut kinds = Vec::new();
    for (name, value) in &filter {
        match name.as_str() {
            "location[directory]" => directory = Some(std::path::Path::new(value)),
            "types" => kinds.extend(value.split(',')),
            _ => return Err(super::invalid()),
        }
    }
    let host = host.at(directory).await?;
    let wants = |name: &str| kinds.contains(&name) || (kinds.is_empty() && name == "chat");
    let mut entries = Vec::new();
    if wants("chat") {
        for entry in super::connect::ready(&host).await? {
            entries.push(model(&host, &entry)?);
        }
    }
    let makers = super::connect::makers(&host).await?.into_iter();
    let makers = makers.filter(|own| wants(own.kind.name()));
    entries.extend(makers.map(|own| own.describe()));
    Ok(Json(json!({"location":host.location(),"data":entries})))
}

pub async fn preferred(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    let mut reply = json!({"location":host.location()});
    if let Some(entry) = super::connect::usual(&host).await? {
        reply["data"] = model(&host, &entry)?;
    }
    Ok(Json(reply))
}

pub async fn config(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    // The launcher provides endpoints over stdin. There are no editable config documents.
    Ok(Json(json!({"location":host.location(),"data":[]})))
}
