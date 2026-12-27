//! Providers and models the user configures, over those of the catalog, as
//! `packages/core/src/config/plugin/provider.ts` does.
use super::{
    api::{Api, Vendor, Wire, remembers},
    catalog,
    generate::Endpoint,
    remote::Traits,
    variants::{Reasoning, Subject, Variant},
};
use indexmap::IndexMap;
use opencode_ai::Secret;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

type Fields = Map<String, Value>;
type Headers = BTreeMap<String, String>;

/// A provider as one file configures it. What is missing stays as it was.
#[derive(Deserialize, Default)]
pub struct Provider {
    pub canonical: Option<String>,
    pub name: Option<String>,
    /// Environment variables that hold its key.
    pub env: Option<Vec<String>>,
    package: Option<String>,
    #[serde(default)]
    compatibility: Fields,
    #[serde(flatten)]
    request: Request,
    pub identity: Option<String>,
    pub discovery: Option<Value>,
    #[serde(default)]
    models: IndexMap<String, Model>,
}

/// What is added to requests.
#[derive(Deserialize, Default, Clone)]
struct Request {
    #[serde(default)]
    settings: Fields,
    #[serde(default)]
    headers: Headers,
    #[serde(default)]
    body: Fields,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Model {
    #[serde(rename = "modelID")]
    model: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    family: Option<String>,
    name: Option<String>,
    release_date: Option<String>,
    #[serde(default)]
    compatibility: Fields,
    package: Option<String>,
    #[serde(flatten)]
    request: Request,
    #[serde(default)]
    capabilities: Capabilities,
    variants: Option<Vec<Choice>>,
    #[serde(default, deserialize_with = "one_or_more")]
    cost: Option<Vec<Price>>,
    disabled: Option<bool>,
    #[serde(default)]
    limit: Limit,
}

#[derive(Deserialize, Default)]
struct Capabilities {
    tools: Option<bool>,
    input: Option<Vec<String>>,
    temperature: Option<bool>,
    reasoning: Option<Reasoning>,
}

#[derive(Deserialize)]
struct Choice {
    id: String,
    #[serde(flatten)]
    request: Request,
}

#[derive(Deserialize)]
struct Price {
    tier: Option<Value>,
    input: f64,
    output: f64,
    #[serde(default)]
    cache: Cache,
}

#[derive(Deserialize, Default)]
struct Cache {
    read: Option<f64>,
    write: Option<f64>,
}

#[derive(Deserialize, Default)]
struct Limit {
    context: Option<u32>,
    input: Option<u32>,
    output: Option<u32>,
}

fn one_or_more<'de, D: Deserializer<'de>>(input: D) -> Result<Option<Vec<Price>>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Prices {
        Each(Vec<Price>),
        One(Price),
    }
    Ok(match Option::<Prices>::deserialize(input)? {
        None => None,
        Some(Prices::Each(all)) => Some(all),
        Some(Prices::One(own)) => Some(vec![own]),
    })
}

/// Read by the service itself, not by the provider.
const CONNECTION: [&str; 11] = [
    "apiKey",
    "authToken",
    "accessToken",
    "baseURL",
    "timeout",
    "headerTimeout",
    "chunkTimeout",
    "compaction",
    "cache",
    "transport",
    "tls",
];

/// What the part before the last one says stays, unless the last one says something else.
pub fn merge(base: &mut Fields, over: &Fields) {
    for (name, value) in over {
        match (base.get_mut(name), value) {
            (Some(Value::Object(base)), Value::Object(over)) => merge(base, over),
            _ => drop(base.insert(name.clone(), value.clone())),
        }
    }
}

fn head(base: &mut Headers, over: &Headers) {
    for (name, value) in over {
        base.insert(name.to_lowercase(), value.clone());
    }
}

impl Request {
    fn over(&mut self, own: &Self) {
        merge(&mut self.settings, &own.settings);
        head(&mut self.headers, &own.headers);
        merge(&mut self.body, &own.body);
    }

    /// Settings of the AI SDK that belong to other parts of a request.
    fn sorted(mut self) -> Self {
        let mut headers = Headers::new();
        let mut name = |setting: &str, header: &str| {
            if let Some(Value::String(own)) = self.settings.remove(setting) {
                headers.insert(header.into(), own);
            }
        };
        name("appName", "x-openrouter-title");
        name("appUrl", "http-referer");
        if let Some(Value::Object(own)) = self.settings.remove("headers") {
            let own = own.into_iter();
            headers.extend(
                own.filter_map(|(name, own)| Some((name.to_lowercase(), own.as_str()?.into()))),
            );
        }
        head(&mut headers, &self.headers);
        self.headers = headers;
        if let Some(Value::Object(mut body)) = self.settings.remove("extraBody") {
            merge(&mut body, &self.body);
            self.body = body;
        }
        self
    }
}

/// The package this service has for one of a configuration. Those of the AI SDK have an equivalent.
fn package(name: &str, provider: &str, model: &str) -> Option<Api> {
    let own = match name.strip_prefix("@opencode-ai/ai/") {
        Some(own) => format!("@opencode/ai/{own}"),
        None => name.to_owned(),
    };
    // A provider with one language is named without it.
    let named = |own: &str| {
        Api::named(own, model).or_else(|| Api::named(own.strip_suffix("/chat")?, model))
    };
    if let Some(own) = named(&own) {
        return Some(own);
    }
    let own = own.strip_prefix("aisdk:").unwrap_or(&own);
    let host = match provider {
        "alibaba"
        | "alibaba-cn"
        | "alibaba-coding-plan"
        | "alibaba-coding-plan-cn"
        | "alibaba-token-plan"
        | "alibaba-token-plan-cn" => Some(("alibaba", true)),
        "kimi-for-coding" | "moonshotai" | "moonshotai-cn" => Some(("moonshot", true)),
        "meta" => Some(("meta", true)),
        "minimax" | "minimax-cn" | "minimax-coding-plan" | "minimax-cn-coding-plan" => {
            Some(("minimax", true))
        }
        "cloudflare-ai-gateway" | "cloudflare-workers-ai" | "google-vertex" => {
            Some((provider, false))
        }
        "zai-coding-plan" | "zhipuai-coding-plan" => Some(("zai-coding-plan", true)),
        "baseten" => Some(("baseten", false)),
        "cohere" => Some(("cohere", false)),
        "deepseek" => Some(("deepseek", false)),
        "digitalocean" => Some(("digitalocean", false)),
        "fireworks-ai" => Some(("fireworks", false)),
        "zai" | "zhipuai" => Some(("zai", false)),
        _ => None,
    };
    let host = host.and_then(|(host, all)| {
        Some(match own {
            "@ai-sdk/openai-compatible" => format!("{host}/chat"),
            "@ai-sdk/mistral" if host == "google-vertex" => format!("{host}/mistral"),
            "@ai-sdk/anthropic" | "@ai-sdk/openai" if host == "cloudflare-ai-gateway" => {
                host.into()
            }
            "@ai-sdk/anthropic" if all => format!("{host}/messages"),
            "@ai-sdk/openai" if all => format!("{host}/responses"),
            _ => return None,
        })
    });
    let own = host.or_else(|| {
        let own = match own {
            "@ai-sdk/alibaba" => "alibaba/chat",
            "@ai-sdk/amazon-bedrock" => "amazon-bedrock",
            "@ai-sdk/amazon-bedrock/mantle" => "amazon-bedrock/mantle",
            "@ai-sdk/azure" => "azure/responses",
            "@ai-sdk/google-vertex" => "google-vertex",
            "@ai-sdk/google-vertex/anthropic" => "google-vertex/messages",
            "ai-gateway-provider" => "cloudflare-ai-gateway",
            "@ai-sdk/anthropic" => "anthropic",
            "@ai-sdk/cerebras" => "cerebras",
            "@ai-sdk/cohere" => "cohere",
            "@ai-sdk/deepinfra" => "deepinfra",
            "@ai-sdk/google" => "google",
            "@ai-sdk/groq" => "groq",
            "@ai-sdk/mistral" => "mistral",
            "@ai-sdk/openai" => "openai",
            "@ai-sdk/openai-compatible" => "openai-compatible",
            "@ai-sdk/togetherai" => "togetherai",
            "@ai-sdk/xai" => "xai",
            "@ai-sdk/gateway" => "vercel-ai-gateway",
            "@openrouter/ai-sdk-provider" => "openrouter",
            "venice-ai-sdk-provider" => "venice",
            _ => return None,
        };
        Some(own.to_owned())
    })?;
    let own = format!("@opencode/ai/providers/{own}");
    named(&own)
}

/// A model while the files that configure it are read.
#[derive(Clone)]
struct Draft {
    /// As the catalog has it, or as any model is until told otherwise.
    own: catalog::Model,
    package: Option<String>,
    api: Option<Api>,
    base: Option<String>,
    request: Request,
    compatibility: Fields,
    /// Set once its variants are said by a file.
    told: bool,
    /// What its variants were made for. None when it has no other source than the files.
    source: Option<Api>,
    kind: String,
    enabled: bool,
}

impl Draft {
    fn new(id: &str) -> Self {
        Self {
            own: catalog::Model {
                id: id.into(),
                name: id.into(),
                family: None,
                api: Api::COMPATIBLE,
                base: String::new(),
                released: 0,
                context: 200_000,
                input: 0,
                media: vec!["image".into()],
                output: 32_000,
                tools: true,
                status: "active".into(),
                cost: vec![],
                free: false,
                variants: vec![],
                preferred: None,
                traits: Traits::default(),
            },
            package: None,
            api: None,
            base: None,
            request: Request::default(),
            compatibility: Fields::new(),
            told: false,
            source: None,
            kind: "chat".into(),
            enabled: true,
        }
    }

    fn known(id: &str, own: catalog::Model) -> Self {
        Self {
            api: Some(own.api),
            base: Some(own.base.clone()),
            source: Some(own.api),
            own: catalog::Model {
                // Its name for the provider is not the one it is given here.
                traits: Traits {
                    model: Some(own.traits.model.clone().unwrap_or_else(|| own.id.clone())),
                    ..own.traits.clone()
                },
                id: id.into(),
                ..own
            },
            ..Self::new(id)
        }
    }

    /// What its provider calls it.
    fn model(&self) -> &str {
        self.own.traits.model.as_deref().unwrap_or(&self.own.id)
    }

    fn api(&self, provider: &Held) -> Option<Api> {
        let named = |name: &String| package(name, &provider.canonical, self.model());
        match (&self.package, self.api) {
            (Some(own), _) => named(own),
            (None, Some(own)) => Some(own),
            (None, None) => provider.package.as_ref().map_or(provider.api, named),
        }
    }

    fn over(&mut self, provider: &Held, config: &Model) {
        let own = &mut self.own;
        if let Some(kind) = &config.kind {
            self.kind.clone_from(kind);
        }
        if config.family.is_some() {
            own.family.clone_from(&config.family);
        }
        if let Some(name) = config.name.as_ref().filter(|name| !name.is_empty()) {
            own.name.clone_from(name);
        }
        if config.model.is_some() {
            own.traits.model.clone_from(&config.model);
        }
        if let Some(day) = &config.release_date {
            let day = match day.len() {
                7 => format!("{day}-01"),
                _ => day.clone(),
            };
            own.released = catalog::released(&day);
        }
        merge(&mut self.compatibility, &config.compatibility);
        if config.package.is_some() {
            self.package.clone_from(&config.package);
        }
        self.request.over(&config.request);
        let can = &config.capabilities;
        own.tools = can.tools.unwrap_or(own.tools);
        if let Some(input) = &can.input {
            own.media = catalog::media(input);
            // The short name is the one files use.
            if input.iter().any(|own| own == "pdf") {
                own.media.push("pdf".into());
            }
        }
        if can.temperature.is_some() {
            own.traits.capabilities.temperature = can.temperature;
        }
        let limit = &config.limit;
        own.context = limit.context.unwrap_or(own.context).max(1);
        own.input = limit.input.unwrap_or(own.input);
        own.output = limit.output.unwrap_or(own.output);
        self.think(provider, config);
        let own = &mut self.own;
        for choice in config.variants.iter().flatten() {
            let at = own.variants.iter().position(|own| own.id == choice.id);
            let at = at.unwrap_or_else(|| {
                own.variants.push(Variant::new(&choice.id, json!({})));
                own.variants.len() - 1
            });
            let request = choice.request.clone().sorted();
            merge(&mut own.variants[at].settings, &request.settings);
            merge(&mut own.variants[at].body, &request.body);
            head(&mut own.variants[at].headers, &request.headers);
        }
        if let Some(cost) = &config.cost {
            let price = |own: &Price| {
                let cache = &own.cache;
                let mut price = json!({"input":own.input,"output":own.output,
                    "cache":{"read":cache.read.unwrap_or_default(),"write":cache.write.unwrap_or_default()}});
                if let Some(tier) = &own.tier {
                    price["tier"] = tier.clone();
                }
                price
            };
            own.cost = cost.iter().map(price).collect();
            // Only the catalog says that a model is given away.
            own.free = false;
        }
        if let Some(disabled) = config.disabled {
            self.enabled = !disabled;
        }
    }

    /// Its variants are written for the way it is asked, so another way needs others.
    fn think(&mut self, provider: &Held, config: &Model) {
        let Some(api) = self.api(provider) else {
            return;
        };
        let subject = Subject {
            api,
            provider: &provider.canonical,
            id: self.own.traits.model.as_deref().unwrap_or(&self.own.id),
            output: self.own.output.into(),
        };
        let variants = match (&config.capabilities.reasoning, &config.variants) {
            (Some(own), _) => own.variants(&subject),
            (None, Some(_)) => {
                self.told = true;
                return;
            }
            (None, None) => {
                let moved = !self.own.variants.is_empty() && self.source != Some(api);
                let fresh = self.source.is_none() && !self.told;
                if !moved && !fresh {
                    return;
                }
                subject.usual()
            }
        };
        self.told = true;
        let kept = self.own.preferred.take();
        self.own.preferred = kept.filter(|id| variants.iter().any(|own| own.id == *id));
        self.own.variants = variants;
    }

    fn finish(mut self, id: &str, provider: &Held) -> Option<Endpoint> {
        let api = self.api(provider)?;
        let mut request = provider.request.clone();
        request.over(&Request {
            headers: self.own.traits.headers.clone(),
            body: match &self.own.traits.body {
                Value::Object(own) => own.clone(),
                _ => Fields::new(),
            },
            ..Request::default()
        });
        request.over(&self.request);
        let mut request = request.sorted();
        let text = |own: Option<&Value>| own?.as_str().map(str::to_owned);
        let written = text(self.request.settings.get("baseURL"));
        let common = text(provider.request.settings.get("baseURL"));
        let base = written.or(self.base).or(common).or(provider.base.clone());
        let base = match base {
            Some(base) => Some(filled(&base)?),
            None if api.needs_address() => return None,
            None => None,
        };
        let key = ["apiKey", "authToken", "accessToken"].iter();
        let key = key.filter_map(|name| text(request.settings.get(*name)));
        let key = key.filter(|key| !key.is_empty()).map(Secret::new).next();
        let mut told = provider.compatibility.clone();
        merge(&mut told, &self.compatibility);
        if request.settings.remove("includeUsage") == Some(Value::Bool(false)) {
            told.entry("streamUsage").or_insert(Value::Bool(false));
        }
        let traits = &mut self.own.traits;
        adapt(traits, &told);
        if api.wire == Wire::Chat && remembers(&provider.canonical) {
            traits.capabilities.affinity.get_or_insert(true);
        }
        traits.headers = request.headers;
        traits.body = match request.body.is_empty() {
            true => Value::Null,
            false => request.body.into(),
        };
        traits.settings = request.settings;
        self.own.api = api;
        self.own.output = self.own.output.min(self.own.context);
        let mut own = Endpoint::listed(id, self.own);
        if let Some(remote) = &mut own.remote {
            remote.own(base, key);
        }
        Some(own)
    }
}

/// `${NAME}` in an address stands for a variable of the environment.
fn filled(base: &str) -> Option<String> {
    let mut parts = base.split("${");
    let mut full = parts.next()?.to_owned();
    let mut waiting = false;
    for part in parts {
        let (name, rest) = part.split_once('}')?;
        // The account may say it.
        if super::cloud::later(name) {
            waiting = true;
            full.push_str("${");
            full.push_str(name);
            full.push('}');
        } else {
            full.push_str(&std::env::var(name).ok()?);
        }
        full.push_str(rest);
    }
    if waiting {
        return Some(full);
    }
    let known = url::Url::parse(&full).is_ok_and(|own| matches!(own.scheme(), "http" | "https"));
    known.then_some(full)
}

/// How the provider differs from others that speak the same language.
fn adapt(traits: &mut Traits, told: &Fields) {
    let flag = |name: &str, known: Option<bool>| told.get(name).and_then(Value::as_bool).or(known);
    let own = &mut traits.capabilities;
    own.affinity = flag("supportsPromptCacheKey", own.affinity);
    own.stream_usage = flag("streamUsage", own.stream_usage);
    own.reasoning_updates = flag("supportsEffortUpdates", own.reasoning_updates);
    own.system_updates = flag("supportsSystemUpdates", own.system_updates);
    own.reasoning_block_binding = flag("supportsThinkingBlockBinding", own.reasoning_block_binding);
    let targets = match told.get("cacheFormat").and_then(Value::as_str) {
        Some("anthropic") => Some(json!(["tools", "system", "messages"])),
        Some("alibaba") => Some(json!(["system", "messages"])),
        _ => None,
    };
    if let Some(targets) = targets {
        own.explicit_cache = serde_json::from_value(json!({"configured":{"targets":targets}})).ok();
    }
    let own = &mut traits.compatibility;
    own.require_reasoning = flag("requireReasoning", own.require_reasoning);
    own.require_signature = flag("requireSignature", own.require_signature);
    own.require_finish_reason = flag("requireFinishReason", own.require_finish_reason);
    own.require_assistant_after_tool = flag(
        "requireAssistantAfterTool",
        own.require_assistant_after_tool,
    );
    if let Some(name) = told.get("reasoningField").and_then(Value::as_str) {
        own.reasoning_field = Some(name.into());
    }
    if let Some(name) = told.get("maxTokensField") {
        own.max_tokens_field = Deserialize::deserialize(name).ok().or(own.max_tokens_field);
    }
}

/// A provider while its files are read.
#[derive(Default)]
struct Held {
    /// The one whose ways it follows.
    canonical: String,
    package: Option<String>,
    /// How and where most of its models of the catalog are asked.
    api: Option<Api>,
    base: Option<String>,
    compatibility: Fields,
    request: Request,
    models: IndexMap<String, Draft>,
}

impl Held {
    fn listed(id: &str, all: &[Arc<Endpoint>]) -> Self {
        let models = all.iter().filter(|own| own.provider == id);
        let models =
            models.filter_map(|own| Some((own.id.clone(), Draft::known(&own.id, own.known()?))));
        let models = models.collect::<IndexMap<_, _>>();
        let api = most(models.values().filter_map(|own| own.api.map(<&str>::from)));
        let base = most(models.values().filter_map(|own| own.base.as_deref()));
        let near = super::nearby::usual(id);
        Self {
            canonical: id.into(),
            api: api
                .and_then(|own| own.to_owned().try_into().ok())
                .or(near.map(|_| Api::COMPATIBLE)),
            base: base.or(near).map(str::to_owned),
            models,
            ..Self::default()
        }
    }

    fn base(&self, id: &str, config: &Model) -> Option<Draft> {
        let named = config.model.as_ref().and_then(|own| self.models.get(own));
        named.or_else(|| self.models.get(id)).cloned()
    }

    /// `item` replaces how and where the models of the catalog are asked.
    fn moved(item: &Provider, model: &mut Draft) {
        if item.package.is_some() {
            model.package = None;
            model.api = None;
        }
        if item.request.settings.contains_key("baseURL") {
            model.base = None;
            model.request.settings.remove("baseURL");
        }
    }
}

fn most<'a>(all: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut counts = IndexMap::<&str, usize>::new();
    for own in all {
        *counts.entry(own).or_default() += 1;
    }
    let mut best = None;
    for (own, count) in counts {
        if best.is_none_or(|(_, most)| count > most) {
            best = Some((own, count));
        }
    }
    best.map(|(own, _)| own)
}

/// Every model, with the configured providers over those of the catalog. `all` has the newest first.
pub fn apply(items: &[(&str, &Provider)], all: Vec<Arc<Endpoint>>) -> Vec<Arc<Endpoint>> {
    if items.is_empty() {
        return all;
    }
    let mut held = HashMap::<&str, Held>::new();
    let mut order = Vec::new();
    // First what each provider is and where its models come from, then what each file says of them.
    let mut plans = Vec::new();
    for &(id, item) in items {
        if !held.contains_key(id) {
            order.push(id);
            held.insert(id, Held::listed(id, &all));
        }
        let before = held.get(id).map_or("", |own| own.canonical.as_str());
        let changed = item.canonical.as_deref().filter(|own| *own != before);
        if let Some(source) = changed {
            let copy = match held.get(source) {
                Some(own) => Held {
                    canonical: source.into(),
                    package: own.package.clone(),
                    api: own.api,
                    base: own.base.clone(),
                    compatibility: own.compatibility.clone(),
                    request: own.request.clone(),
                    models: own.models.clone(),
                },
                None => Held::listed(source, &all),
            };
            // Only the models the file names come with it.
            let models = held.remove(id).map(|own| own.models).unwrap_or_default();
            let mut bases = HashMap::new();
            for (name, config) in &item.models {
                bases.insert(name.as_str(), copy.base(name, config));
            }
            held.insert(id, Held { models, ..copy });
            plans.push((id, item, bases));
        } else {
            let source = &held[id];
            let bases = item.models.iter();
            let bases = bases.map(|(name, config)| (name.as_str(), source.base(name, config)));
            let bases = bases.collect();
            plans.push((id, item, bases));
        }
        let Some(own) = held.get_mut(id) else {
            continue;
        };
        if item.package.is_some() {
            own.package.clone_from(&item.package);
        }
        merge(&mut own.compatibility, &item.compatibility);
        own.request.over(&item.request);
        if let Some((_, _, bases)) = plans.last() {
            for name in item.models.keys() {
                if changed.is_some() || !own.models.contains_key(name) {
                    let base = bases.get(name.as_str()).cloned().flatten();
                    let mut model = base.map_or_else(|| Draft::new(name), |own| own.named(name));
                    Held::moved(item, &mut model);
                    own.models.insert(name.clone(), model);
                }
            }
        }
        if item.request.settings.contains_key("baseURL") {
            for model in own.models.values_mut() {
                model.base = None;
            }
        }
    }
    for (id, item, _) in &plans {
        let Some(mut own) = held.remove(id) else {
            continue;
        };
        for (name, config) in &item.models {
            if let Some(mut model) = own.models.shift_remove(name) {
                model.over(&own, config);
                own.models.insert(name.clone(), model);
            }
        }
        held.insert(id, own);
    }
    let mut rest = all;
    rest.retain(|own| !held.contains_key(own.provider.as_str()) || own.remote.is_none());
    for id in order {
        let Some(mut own) = held.remove(id) else {
            continue;
        };
        let models = std::mem::take(&mut own.models);
        let models = models.into_values();
        let models = models.filter(|model| model.enabled && model.kind == "chat");
        rest.extend(
            models
                .filter_map(|model| model.finish(id, &own))
                .map(Arc::new),
        );
    }
    let released = |own: &Arc<Endpoint>| own.catalog.as_ref().map_or(0, |own| own.released());
    rest.sort_by_key(|own| std::cmp::Reverse(released(own)));
    rest
}

impl Draft {
    /// The same model under another name.
    fn named(mut self, id: &str) -> Self {
        self.own.traits.model = Some(self.model().to_owned());
        self.own.id = id.into();
        self
    }
}

/// Settings with the names of the AI SDK, as the API of a model calls them.
pub fn spelled(api: Api, settings: &mut Fields) {
    for name in CONNECTION.into_iter().chain(UNUSED) {
        settings.remove(name);
    }
    if let Some(Value::Bool(off)) = settings.remove("disableParallelToolUse") {
        settings.entry("parallelToolCalls").or_insert(json!(!off));
    }
    if let Some(Value::String(format)) = settings.remove("reasoningFormat")
        && api.vendor == Vendor::Groq
        && matches!(format.as_str(), "parsed" | "hidden")
    {
        settings.insert("includeReasoning".into(), json!(format == "parsed"));
    }
    if api.wire == Wire::Responses
        && let Some(count) = settings.get("logprobs").and_then(Value::as_u64)
    {
        settings.remove("logprobs");
        settings.entry("topLogprobs").or_insert(json!(count));
    }
}

/// Whether a setting is an option of some API, which is not sent to one that does not have it. Others
/// are sent as they are written.
pub fn option(name: &str) -> bool {
    OPTIONS.contains(&name)
}

/// Only the AI SDK read these.
const UNUSED: [&str; 18] = [
    "encoding",
    "api_keys",
    "compatibility",
    "logitBias",
    "systemMessageMode",
    "forceReasoning",
    "sendReasoning",
    "structuredOutputMode",
    "toolStreaming",
    "threshold",
    "retrievalConfig",
    "searchParameters",
    "includeUsage",
    "name",
    "strictJsonSchema",
    "structuredOutputs",
    "supportsStructuredOutputs",
    "useCompletionUrls",
];
const OPTIONS: [&str; 20] = [
    "reasoningEffort",
    "reasoningSummary",
    "textVerbosity",
    "parallelToolCalls",
    "promptCacheKey",
    "promptCacheRetention",
    "safetyIdentifier",
    "maxToolCalls",
    "topLogprobs",
    "previousResponseId",
    "maxCompletionTokens",
    "effort",
    "cacheControl",
    "contextManagement",
    "safePrompt",
    "documentImageLimit",
    "documentPageLimit",
    "includeReasoning",
    "enableThinking",
    "thinkingBudget",
];

/// A provider in the older form, in the new one.
pub fn renewed(mut old: Value) -> Value {
    let named = |own: Option<&str>| {
        own.map(|own| match own.starts_with("@opencode") {
            true => own.to_owned(),
            false => format!("aisdk:{own}"),
        })
    };
    let npm = old["npm"].as_str().map(str::to_owned);
    let mut options = match old["options"].take() {
        Value::Object(own) => own,
        _ => Fields::new(),
    };
    options.remove("enterpriseUrl");
    let mut own = json!({"name":old["name"],"env":old["env"],"package":named(npm.as_deref())});
    if let Some(Value::Bool(on)) = options.remove("setCacheKey") {
        own["compatibility"] = json!({"supportsPromptCacheKey":on});
    }
    for part in ["headers", "body"] {
        if let Some(Value::Object(mut value)) = options.remove(part) {
            if part == "headers" {
                value.retain(|_, own| own.is_string());
            }
            own[part] = value.into();
        }
    }
    let given = options.get("baseURL").and_then(Value::as_str);
    if given.is_none_or(str::is_empty) && old["api"].is_string() {
        options.insert("baseURL".into(), old["api"].take());
    }
    own["settings"] = options.into();
    if let Value::Object(models) = old["models"].take() {
        let models = models.into_iter();
        let models = models.map(|(id, model)| (id, renewed_model(model, npm.as_deref())));
        own["models"] = Value::Object(models.collect());
    }
    for part in ["name", "env", "package"] {
        if own[part].is_null()
            && let Some(own) = own.as_object_mut()
        {
            own.remove(part);
        }
    }
    own
}

fn renewed_model(mut old: Value, npm: Option<&str>) -> Value {
    let own_npm = old["provider"]["npm"].as_str().map(str::to_owned);
    let compatible = own_npm.as_deref().or(npm) == Some("@ai-sdk/openai-compatible");
    // Other fields were sent to such a provider as they were.
    let split = |options: Value| {
        const KEPT: [&str; 13] = [
            "apiKey",
            "baseURL",
            "headers",
            "body",
            "extraBody",
            "timeout",
            "chunkTimeout",
            "headerTimeout",
            "disabled",
            "reasoningEffort",
            "textVerbosity",
            "user",
            "strictJsonSchema",
        ];
        let Value::Object(options) = options else {
            return (Fields::new(), Fields::new());
        };
        let kept = |(name, _): &(String, Value)| !compatible || KEPT.contains(&name.as_str());
        options.into_iter().partition(kept)
    };
    let (mut settings, body) = split(old["options"].take());
    let mut told = Fields::new();
    for part in ["thinking", "reasoningConfig"] {
        if settings
            .get(part)
            .is_some_and(|own| own["blockBinding"] == false)
        {
            told.insert("supportsThinkingBlockBinding".into(), json!(false));
            if let Some(Value::Object(own)) = settings.get_mut(part) {
                own.remove("blockBinding");
                if own.is_empty() {
                    settings.remove(part);
                }
            }
        }
    }
    if let Some(field) = old["interleaved"]
        .as_str()
        .or(old["interleaved"]["field"].as_str())
    {
        told.insert("reasoningField".into(), json!(field));
    }
    if old["provider"]["api"].is_string() {
        settings.insert("baseURL".into(), old["provider"]["api"].take());
    }
    let mut own = json!({"settings":settings,"body":body,"compatibility":told});
    for (from, to) in [
        ("id", "modelID"),
        ("family", "family"),
        ("name", "name"),
        ("headers", "headers"),
    ] {
        if !old[from].is_null() {
            own[to] = old[from].take();
        }
    }
    if let Some(npm) = own_npm {
        own["package"] = json!(match npm.starts_with("@opencode") {
            true => npm,
            false => format!("aisdk:{npm}"),
        });
    }
    own["capabilities"] = json!({"tools":old["tool_call"],"input":old["modalities"]["input"]});
    if let Value::Object(all) = old["variants"].take() {
        let all = all.into_iter().map(|(id, mut options)| {
            if let Some(own) = options.as_object_mut() {
                own.remove("disabled");
            }
            let (settings, body) = split(options);
            json!({"id":id,"settings":settings,"body":body})
        });
        own["variants"] = all.collect();
    }
    let price = |own: &Value| {
        json!({"input":own["input"],"output":own["output"],
            "cache":{"read":own["cache_read"],"write":own["cache_write"]}})
    };
    let cost = &old["cost"];
    if cost.is_object() {
        let mut all = vec![price(cost)];
        if cost["context_over_200k"].is_object() {
            let mut long = price(&cost["context_over_200k"]);
            long["tier"] = json!({"type":"context","size":200_000});
            all.push(long);
        }
        own["cost"] = all.into();
    }
    if old["status"] == "deprecated" {
        own["disabled"] = json!(true);
    }
    for part in ["context", "input", "output"] {
        if let Some(size) = old["limit"][part].as_f64() {
            own["limit"][part] = json!(size as u32);
        }
    }
    own
}

impl Provider {
    /// Its settings, as this file has them.
    pub fn settings(&self) -> &Fields {
        &self.request.settings
    }

    /// Amazon has another name for an address.
    pub fn settle(&mut self, id: &str) {
        let settings = &mut self.request.settings;
        let bedrock = self.package.as_deref().or(self.canonical.as_deref());
        let bedrock = bedrock.unwrap_or(id).contains("amazon-bedrock");
        if bedrock && let Some(own) = settings.remove("endpoint") {
            settings.entry("baseURL").or_insert(own);
        }
    }

    /// The packages this service has no equivalent for.
    pub fn foreign(&self, id: &str) -> Vec<String> {
        let id = self.canonical.as_deref().unwrap_or(id);
        let models = self.models.iter();
        let models = models.map(|(name, own)| (name.as_str(), own.package.as_ref()));
        let all = std::iter::once(("", self.package.as_ref())).chain(models);
        let all = all.filter_map(|(model, own)| Some((model, own?)));
        let all = all.filter(|(model, own)| package(own, id, model).is_none());
        all.map(|(_, own)| own.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_older_form_says_the_same() {
        let own = renewed(json!({"npm":"@ai-sdk/openai-compatible","api":"http://a",
            "options":{"setCacheKey":true,"headers":{"a":"b","c":1}},
            "models":{"m":{"options":{"timeout":5,"other":1},"interleaved":{"field":"thought"},
                "status":"deprecated","cost":{"input":1,"output":2,"context_over_200k":{"input":3,"output":4}}}}}));
        assert_eq!(own["package"], "aisdk:@ai-sdk/openai-compatible");
        assert_eq!(own["settings"], json!({"baseURL":"http://a"}));
        assert_eq!(own["headers"], json!({"a":"b"}));
        assert_eq!(own["compatibility"]["supportsPromptCacheKey"], true);
        let model = &own["models"]["m"];
        assert_eq!(model["settings"], json!({"timeout":5}));
        assert_eq!(model["body"], json!({"other":1}));
        assert_eq!(model["compatibility"]["reasoningField"], "thought");
        assert_eq!(model["disabled"], true);
        assert_eq!(model["cost"][1]["tier"]["size"], 200_000);
        assert!(Provider::deserialize(&own).is_ok());
    }
}
