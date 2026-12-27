//! Models and prices from models.dev, for the providers whose API this service speaks.
use super::{
    Host, Shared,
    api::Api,
    chatgpt::Method,
    cloud,
    generate::Endpoint,
    remote::Traits,
    studio::{Kind, Maker, Sdk},
    variants::{Reasoning, Subject, Variant},
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    num::NonZeroU16,
    path::{Path, PathBuf},
    sync::{Arc, PoisonError, RwLock},
    time::Duration,
};

const SOURCE: &str = "https://models.opencode.ai";
const QUERY: &str = "/experimental/v2.0/api.json?type=chat,image,video,decision&include=openai-codex,openai-chatgpt";
const EVERY: Duration = Duration::from_secs(5 * 60);
const LIMIT: usize = 64 * 1024 * 1024;
/// Deprecated names of other providers, and providers that need more than a key.
const SKIPPED: [&str; 4] = [
    "azure-cognitive-services",
    "google-vertex-anthropic",
    "codex",
    "claude",
];

/// Asks for the catalog at launch.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    /// A port of this computer that stands in for models.dev, for fixtures.
    port: Option<NonZeroU16>,
}

/// What is kept on disk: only what this service uses, a fraction of the source.
#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Saved {
    /// The service that wrote it: another one may read the source differently.
    version: String,
    etag: Option<String>,
    providers: Vec<Provider>,
    /// The OpenAI models each kind of ChatGPT account opens, and what they can be shown there.
    plans: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    makers: Vec<Maker>,
}

#[derive(Serialize, Deserialize)]
pub struct Provider {
    pub id: String,
    pub name: String,
    /// Environment variables that hold its key.
    pub env: Vec<String>,
    models: Vec<Model>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// Pickers show the newest model of each family first.
    pub family: Option<String>,
    pub api: Api,
    pub base: String,
    pub released: i64,
    pub context: u32,
    /// The longest prompt, when it is less than the window. Zero when unknown.
    pub input: u32,
    /// What it can be shown besides text.
    pub media: Vec<String>,
    /// Zero when unknown.
    pub output: u32,
    pub tools: bool,
    pub status: String,
    pub cost: Vec<Value>,
    /// Whether nothing about it has a price.
    pub free: bool,
    pub variants: Vec<Variant>,
    /// The variant its provider uses when none is asked.
    pub preferred: Option<String>,
    #[serde(default)]
    pub traits: Traits,
}

#[derive(Default)]
pub struct Loaded {
    pub providers: BTreeMap<String, Provider>,
    /// Newest first.
    pub models: Vec<Arc<Endpoint>>,
    /// Those that do not chat, newest first.
    pub makers: Vec<Arc<Maker>>,
    /// Those of OpenAI as each kind of ChatGPT account uses them, by name.
    pub plans: BTreeMap<Method, Plan>,
}

#[derive(Default)]
pub struct Plan {
    /// What the catalog says it opens. Empty when it does not say.
    pub listed: BTreeSet<String>,
    pub models: BTreeMap<String, Arc<Endpoint>>,
}

impl Plan {
    /// Whether the account opens a model, as far as the catalog tells.
    pub fn opens(&self, id: &str) -> bool {
        if !self.listed.is_empty() {
            return self.listed.contains(id);
        }
        let own = self.models.get(id).and_then(|own| own.remote.as_ref());
        own.is_none_or(|own| {
            let base = own.traits.model.as_deref().unwrap_or(id);
            // Codex refuses GPT 5.5 and older ones.
            let version = base
                .strip_prefix("gpt-")
                .and_then(|own| own.split('-').next());
            let mut version = version.unwrap_or_default().split('.');
            let mut number = || {
                version
                    .next()
                    .map_or(Some(0), |own| own.parse::<u32>().ok())
            };
            let recent = number().zip(number()).is_some_and(|own| own > (5, 5));
            recent && base != "gpt-5.6" && own.traits.body["reasoning"]["mode"] != "pro"
        })
    }
}

/// Claude models take a million tokens, and every step pays for all of them again. Anthropic's own
/// program works in about this much.
pub const CLAUDE: u32 = 432_000;

impl Model {
    /// Leaves out the part of the window that costs more: longer prompts have a higher price, or use
    /// up a ChatGPT plan faster. As `openai-context-caps.ts` and `claude-context-caps.ts` do.
    pub(super) fn capped(mut self, provider: &str, signed: bool) -> Self {
        let window = |own: &Self| match own.input {
            0 => own.context,
            input => input.min(own.context),
        };
        let openai = provider == "openai";
        let parts = self.id.strip_prefix("gpt-").map(|own| {
            let (version, rest) = own.split_once('-').unwrap_or((own, ""));
            let kind = rest.split(|c: char| !c.is_alphanumeric()).next();
            let digits = version
                .split(|c: char| !c.is_ascii_digit() && c != '.')
                .next();
            let mut digits = digits.unwrap_or_default().split('.');
            let mut number = || digits.next().and_then(|own| own.parse::<u32>().ok());
            ((number(), number()), kind.unwrap_or_default())
        });
        let large = parts
            .is_some_and(|((major, _), kind)| major.is_some() && matches!(kind, "sol" | "terra"));
        let input = if openai && (signed || large) {
            match parts {
                Some(_) if self.id.contains("-astra") => Some(272_000),
                Some(((Some(major), minor), _)) if (major, minor.unwrap_or_default()) < (6, 1) => {
                    Some(272_000)
                }
                _ => Some(500_000),
            }
        } else {
            self.standard()
        };
        if let Some(input) = input.filter(|input| *input < window(&self)) {
            self.context = self.context.min(input.saturating_add(self.output));
            self.input = input;
        }
        let claude = self
            .family
            .as_ref()
            .is_some_and(|own| own.starts_with("claude"));
        if claude && window(&self) > CLAUDE {
            self.context = CLAUDE;
        }
        self
    }

    /// Where the first price increase of a GPT model starts, whoever sells it.
    fn standard(&self) -> Option<u32> {
        let family = self.family.as_deref().unwrap_or_default();
        let named =
            |own: &str| own.starts_with("gpt-") || own.contains("/gpt-") || own.contains(".gpt-");
        if family != "gpt" && !family.starts_with("gpt-") && !named(&self.id) {
            return None;
        }
        let base = self.cost.iter().find(|own| own["tier"].is_null())?;
        let dearer = |own: &&Value| {
            let prices = ["/input", "/output", "/cache/read", "/cache/write"];
            let price = |own: &Value, path: &str| own.pointer(path).and_then(Value::as_f64);
            prices
                .into_iter()
                .any(|path| price(own, path) > price(base, path))
        };
        let tiers = self
            .cost
            .iter()
            .filter(|own| !own["tier"].is_null())
            .filter(dearer);
        let sizes = tiers.filter_map(|own| own["tier"]["size"].as_u64()?.try_into().ok());
        sizes.filter(|size| *size > 0).min()
    }
}

impl From<Saved> for Loaded {
    fn from(saved: Saved) -> Self {
        let mut models = Vec::new();
        let mut plans = Method::ALL.map(|method| {
            let known = saved.plans.get(match method {
                Method::Sharing => "openai-chatgpt",
                _ => "openai-codex",
            });
            let listed = known.into_iter().flat_map(|own| own.keys().cloned());
            let listed = listed.collect::<BTreeSet<_>>();
            (method, known, BTreeMap::new(), listed)
        });
        let mut providers = BTreeMap::new();
        for mut provider in saved.providers {
            for model in std::mem::take(&mut provider.models) {
                if provider.id == "openai" {
                    for (method, known, models, _) in &mut plans {
                        let mut own = model.clone().capped(&provider.id, true);
                        // The plan covers what it uses.
                        own.cost = vec![];
                        let base = own.traits.model.as_ref().unwrap_or(&own.id);
                        let media = known.and_then(|all| all.get(&own.id).or(all.get(base)));
                        if let Some(media) = media {
                            own.media.clone_from(media);
                        }
                        if *method == Method::Sharing {
                            own.traits.capabilities.reasoning_updates = Some(false);
                        }
                        let own = Endpoint::listed(&provider.id, own);
                        models.insert(own.id.clone(), Arc::new(own));
                    }
                }
                let model = model.capped(&provider.id, false);
                models.push((model.released, Endpoint::listed(&provider.id, model)));
            }
            providers.insert(provider.id.clone(), provider);
        }
        models.sort_by_key(|(released, _)| std::cmp::Reverse(*released));
        let mut makers = saved.makers;
        makers.sort_by_key(|own| std::cmp::Reverse(own.released));
        Self {
            makers: makers.into_iter().map(Arc::new).collect(),
            providers,
            models: models
                .into_iter()
                .map(|(_, model)| Arc::new(model))
                .collect(),
            plans: plans
                .into_iter()
                .map(|(method, _, models, listed)| (method, Plan { listed, models }))
                .collect(),
        }
    }
}

/// The current catalog, replaced as a whole by each refresh.
#[derive(Default)]
pub struct Catalog {
    source: Option<(String, PathBuf)>,
    /// Whether the source is a fixture, whose models may be on this computer too.
    local: bool,
    etag: tokio::sync::Mutex<Option<String>>,
    loaded: RwLock<Arc<Loaded>>,
}

impl Catalog {
    /// Starts with what the last refresh left on disk.
    pub fn open(launch: &Launch, storage: &Path) -> Self {
        let source = match launch.port {
            Some(port) => format!("http://127.0.0.1:{port}"),
            None => SOURCE.into(),
        };
        let file = storage.join("models.json");
        let saved = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok())
            .filter(|saved| saved.version == env!("CARGO_PKG_VERSION"))
            .unwrap_or_default();
        Self {
            source: Some((source, file)),
            local: launch.port.is_some(),
            etag: tokio::sync::Mutex::new(saved.etag.clone()),
            loaded: RwLock::new(Arc::new(saved.into())),
        }
    }

    /// Whether it follows the real source.
    pub fn real(&self) -> bool {
        self.enabled() && !self.local
    }

    pub fn enabled(&self) -> bool {
        self.source.is_some()
    }

    pub fn current(&self) -> Arc<Loaded> {
        self.loaded
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// True when the catalog changed.
    async fn refresh(&self, http: &reqwest::Client) -> Result<bool, &'static str> {
        let Some((source, file)) = &self.source else {
            return Ok(false);
        };
        let mut etag = self.etag.lock().await;
        let mut request = http.get(format!("{source}{QUERY}"));
        if let Some(etag) = &*etag {
            request = request.header("if-none-match", etag);
        }
        let mut reply = request.send().await.map_err(|_| "network")?;
        if reply.status() == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(false);
        }
        if !reply.status().is_success() {
            return Err("status");
        }
        let fresh = reply.headers().get("etag");
        let fresh = fresh.and_then(|tag| tag.to_str().ok()).map(str::to_owned);
        let mut body = Vec::new();
        while let Some(chunk) = reply.chunk().await.map_err(|_| "network")? {
            if body.len() + chunk.len() > LIMIT {
                return Err("size");
            }
            body.extend_from_slice(&chunk);
        }
        let (file, tag) = (file.clone(), fresh.clone());
        let local = self.local;
        let work = tokio::task::spawn_blocking(move || {
            let mut saved = reduce(&body, local)?;
            drop(body);
            saved.etag = tag;
            // Without its copy the next start only has to download it again.
            if let Err(error) = store(&file, &saved) {
                eprintln!("ArcCode cannot keep the model catalog: {error}");
            }
            Some(Loaded::from(saved))
        });
        let loaded = work.await.map_err(|_| "worker")?.ok_or("format")?;
        *self.loaded.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(loaded);
        *etag = fresh;
        Ok(true)
    }
}

/// Keeps the catalog current until the service stops.
pub async fn follow(host: Shared) {
    let http = reqwest::Client::builder()
        .user_agent(concat!(
            "opencode/arccode/",
            env!("CARGO_PKG_VERSION"),
            "/arccode"
        ))
        .timeout(Duration::from_secs(60))
        .gzip(true)
        .build();
    let Ok(http) = http else {
        eprintln!("ArcCode cannot refresh the model catalog");
        return;
    };
    // Tells whether a ChatGPT account is used before the first conversation goes on.
    let _ = super::connect::saved(&host).await;
    loop {
        match host.models.catalog.refresh(&http).await {
            Ok(true) => host.listed(),
            Ok(false) => {}
            Err(stage) => eprintln!("ArcCode cannot refresh the model catalog: {stage}"),
        }
        tokio::time::sleep(EVERY).await;
    }
}

impl Host {
    pub(super) fn listed(&self) {
        let others = self.others();
        for feed in std::iter::once(&self.feed).chain(others.iter().map(|host| &host.feed)) {
            for kind in ["integration.updated", "provider.updated", "model.updated"] {
                feed.send(kind, &json!({}));
            }
        }
    }
}

/// Replaced in one step, so a crash never leaves half a file.
fn store(file: &Path, saved: &Saved) -> std::io::Result<()> {
    let folder = file.parent().unwrap_or(Path::new("."));
    let mut copy = tempfile::NamedTempFile::new_in(folder)?;
    copy.write_all(&serde_json::to_vec(saved)?)?;
    copy.persist(file)?;
    Ok(())
}

#[derive(Deserialize)]
struct SourceProvider<'a> {
    id: String,
    name: String,
    env: Vec<String>,
    /// In the order of the source, which decides between models of the same day.
    #[serde(borrow)]
    models: IndexMap<String, &'a RawValue>,
}

/// A model that a ChatGPT account opens.
#[derive(Deserialize)]
struct Planned {
    id: String,
    #[serde(default)]
    modalities: Modalities,
    #[serde(default)]
    experimental: Experimental,
}

#[derive(Deserialize, Default)]
struct Experimental {
    #[serde(default)]
    modes: IndexMap<String, Value>,
}

/// Another way to ask for a model, listed as a model of its own.
#[derive(Deserialize)]
struct Mode {
    service_tier: Option<String>,
    cost: Option<Cost>,
    #[serde(default)]
    body: Value,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct SourceModel {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    name: String,
    family: Option<String>,
    release_date: String,
    status: Option<String>,
    modalities: Modalities,
    capabilities: Capabilities,
    #[serde(default)]
    limit: Limits,
    cost: Option<Cost>,
    #[serde(default)]
    experimental: Experimental,
    /// In the order of preference of the source.
    api: IndexMap<String, Value>,
    recommended_api: Option<String>,
}
#[derive(Deserialize, Default)]
struct Modalities {
    input: Vec<String>,
    #[serde(default)]
    output: Vec<String>,
}
#[derive(Deserialize)]
struct Capabilities {
    tools: Supported,
    #[serde(default)]
    reasoning: Value,
}
#[derive(Deserialize)]
struct Supported {
    supported: bool,
}
#[derive(Deserialize, Default)]
struct Limits {
    context: Option<f64>,
    input: Option<f64>,
    output: Option<f64>,
}

#[derive(Deserialize)]
struct Cost {
    text: Option<Text>,
    #[serde(default)]
    multipliers: Vec<Multiplier>,
}
#[derive(Deserialize)]
struct Multiplier {
    when: BTreeMap<String, Value>,
    #[serde(default)]
    factor: Value,
}
#[derive(Deserialize)]
struct Text {
    input: Option<Side>,
    output: Option<Side>,
}
#[derive(Deserialize)]
struct Side {
    unit: Option<String>,
    price: f64,
    #[serde(default)]
    cache: Cache,
    #[serde(default)]
    overrides: Vec<Override>,
}
#[derive(Deserialize, Default)]
struct Cache {
    read: Option<f64>,
    write: Option<Fee>,
    explicit: Option<Explicit>,
}
#[derive(Deserialize)]
struct Explicit {
    write: Option<Fee>,
}
/// One price, or one for each lifetime of the cache.
#[derive(Deserialize)]
#[serde(untagged)]
enum Fee {
    Single(f64),
    Each(IndexMap<String, f64>),
}
#[derive(Deserialize)]
struct Override {
    when: BTreeMap<String, Value>,
    price: Option<f64>,
    #[serde(default)]
    cache: Cache,
}

impl Cache {
    /// There is a single write price here: the first one listed.
    fn write(&self) -> Option<f64> {
        let explicit = self.explicit.as_ref().and_then(|own| own.write.as_ref());
        [self.write.as_ref(), explicit]
            .into_iter()
            .flatten()
            .find_map(|write| match write {
                Fee::Single(price) => Some(*price),
                Fee::Each(prices) => prices.values().next().copied(),
            })
    }
}

/// Entries this service cannot read are skipped, never fatal. An unusable answer gives nothing.
fn reduce(body: &[u8], local: bool) -> Option<Saved> {
    let source: BTreeMap<String, &RawValue> = serde_json::from_slice(body).ok()?;
    let mut saved = Saved {
        version: env!("CARGO_PKG_VERSION").into(),
        ..Saved::default()
    };
    for raw in source.values() {
        let Ok(provider) = serde_json::from_str::<SourceProvider>(raw.get()) else {
            continue;
        };
        if matches!(provider.id.as_str(), "openai-codex" | "openai-chatgpt") {
            let mut models = BTreeMap::new();
            for raw in provider.models.values() {
                let Ok(own) = serde_json::from_str::<Planned>(raw.get()) else {
                    continue;
                };
                let media = media(&own.modalities.input);
                for mode in own.experimental.modes.keys() {
                    models.insert(format!("{}-{mode}", own.id), media.clone());
                }
                models.insert(own.id, media);
            }
            saved.plans.insert(provider.id, models);
            continue;
        }
        if SKIPPED.contains(&provider.id.as_str())
            || ["codex.", "claude."]
                .iter()
                .any(|own| provider.id.starts_with(own))
        {
            continue;
        }
        if provider.env.is_empty() {
            continue;
        }
        let mut models = Vec::new();
        let before = saved.makers.len();
        for raw in provider.models.values() {
            let Ok(source) = serde_json::from_str::<SourceModel>(raw.get()) else {
                continue;
            };
            if source.kind == "chat" {
                models.extend(model(&provider.id, source, raw, local));
            } else {
                saved.makers.extend(maker(&provider.id, source, raw, local));
            }
        }
        if !models.is_empty() || saved.makers.len() > before {
            saved.providers.push(Provider {
                id: provider.id,
                name: provider.name,
                env: provider.env,
                models,
            });
        }
    }
    (!saved.providers.is_empty()).then_some(saved)
}

/// The first of its addresses this service can use, the recommended one before the others.
fn reach<T>(
    source: &SourceModel,
    local: bool,
    blanks: bool,
    known: impl Fn(&str) -> Option<T>,
) -> Option<(T, String, &Value)> {
    let speaks = |entry| {
        let entry: &Value = entry;
        let api = known(entry["sdk"]["opencodeai"].as_str()?)?;
        let base = entry["base_url"].as_str()?;
        let mut parts = base.split("${");
        let mut rest = parts.next()?.to_owned();
        for part in parts {
            let (name, own) = part.split_once('}')?;
            // The others need settings this service does not ask for.
            if !blanks || !cloud::later(name) {
                return None;
            }
            rest.push_str(own);
        }
        let near = local && base.starts_with("http://127.0.0.1:");
        let whole = blanks && base.starts_with("${NEON_AI_GATEWAY_BASE_URL}/");
        let plain = base.starts_with("https://") || near || whole;
        let plain = plain && !rest.contains(['$', '{', '?', '#', '@']);
        plain.then(|| (api, base.to_owned(), entry))
    };
    let recommended = source.recommended_api.as_ref();
    let recommended = recommended.and_then(|name| source.api.get(name));
    let recommended = recommended.and_then(speaks);
    recommended.or_else(|| source.api.values().find_map(speaks))
}

/// Whether it is given away: it has prices, and each of them is zero. One without prices is not known
/// to be free.
fn free(raw: &RawValue) -> bool {
    fn paid(value: &Value) -> Option<bool> {
        match value {
            Value::Object(fields) => fields
                .iter()
                .filter_map(|(name, own)| match own.as_f64() {
                    Some(price) if name == "price" => Some(price != 0.0),
                    _ => paid(own),
                })
                .reduce(|one, other| one || other),
            Value::Array(list) => list
                .iter()
                .filter_map(paid)
                .reduce(|one, other| one || other),
            _ => None,
        }
    }
    let raw = serde_json::from_str::<Value>(raw.get()).unwrap_or_default();
    paid(&raw["cost"]) == Some(false)
}

/// A day of the source, in milliseconds.
pub fn released(day: &str) -> i64 {
    let day = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d");
    let at = day.ok().and_then(|day| day.and_hms_opt(0, 0, 0));
    at.map_or(0, |at| at.and_utc().timestamp_millis())
}

fn status(source: &SourceModel) -> String {
    match source.status.as_deref() {
        Some(status @ ("alpha" | "beta")) => status.into(),
        _ => "active".into(),
    }
}

/// What a model can be shown besides text.
pub fn media(inputs: &[String]) -> Vec<String> {
    let kinds = [
        ("image", "image"),
        ("application/pdf", "pdf"),
        ("audio", "audio"),
        ("video", "video"),
    ];
    let accepted = |(start, _): &(&str, &str)| inputs.iter().any(|input| input.starts_with(start));
    let kinds = kinds.into_iter().filter(accepted);
    kinds.map(|(_, kind)| kind.into()).collect()
}

fn maker(provider: &str, source: SourceModel, raw: &RawValue, local: bool) -> Option<Maker> {
    if source.status.as_deref() == Some("deprecated") {
        return None;
    }
    let kind = Kind::named(&source.kind)?;
    let (sdk, base, _) = reach(&source, local, false, |name| Sdk::named(name, kind))?;
    Some(Maker {
        provider: provider.into(),
        kind,
        sdk,
        base,
        free: free(raw),
        released: released(&source.release_date),
        status: status(&source),
        images: source
            .modalities
            .input
            .iter()
            .any(|own| own.starts_with("image")),
        id: source.id,
        name: source.name,
        family: source.family,
        cost: cost(source.cost.as_ref().and_then(|cost| cost.text.as_ref())),
    })
}

/// A model and the other ways to ask for it.
fn model(provider: &str, source: SourceModel, raw: &RawValue, local: bool) -> Vec<Model> {
    let Some(base) = plain(provider, &source, raw, local) else {
        return vec![];
    };
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let modes = source.experimental.modes.iter().filter_map(|(name, own)| {
        let mode = Mode::deserialize(own).ok()?;
        let mut letters = name.chars();
        let first = letters.next()?.to_uppercase();
        let mut own = base.clone();
        own.traits.model = Some(std::mem::replace(
            &mut own.id,
            format!("{}-{name}", base.id),
        ));
        own.name = format!("{} {first}{}", base.name, letters.as_str());
        own.cost = mode_cost(source.cost.as_ref(), &base.cost, name, &mode, &today);
        own.traits.body = mode.body;
        own.traits.headers = mode.headers;
        Some(own)
    });
    let modes = modes.collect::<Vec<_>>();
    std::iter::once(base).chain(modes).collect()
}

/// Its own prices, or those of the model times what its speed costs that day, or the prices listed for
/// that speed.
fn mode_cost(
    source: Option<&Cost>,
    base: &[Value],
    name: &str,
    mode: &Mode,
    today: &str,
) -> Vec<Value> {
    if let Some(own) = &mode.cost {
        let own = cost(own.text.as_ref()).into_iter().take(1);
        return own.chain(base.iter().skip(1).cloned()).collect();
    }
    let speed = mode.service_tier.as_deref().unwrap_or(name);
    let wanted = |when: &BTreeMap<String, Value>| {
        when.get("service_tier")
            .is_some_and(|own| own["equals"] == speed)
    };
    for own in source.iter().flat_map(|own| &own.multipliers) {
        let known = own
            .when
            .keys()
            .all(|key| key == "service_tier" || key == "date");
        let holds = own.when.get("date").is_none_or(|date| {
            let day = |name: &str| date[name].as_str();
            day("lt").is_none_or(|own| today < own)
                && day("lte").is_none_or(|own| today <= own)
                && day("gt").is_none_or(|own| today > own)
                && day("gte").is_none_or(|own| today >= own)
        });
        if !known || !holds || !wanted(&own.when) {
            continue;
        }
        let mut prices = base.to_vec();
        if let Some(first) = prices.first_mut() {
            for (at, path) in [
                ("/input", &["text", "input", "price"][..]),
                ("/output", &["text", "output", "price"]),
                ("/cache/read", &["text", "input", "cache", "read"]),
                ("/cache/write", &["text", "input", "cache", "write"]),
            ] {
                if let Some(price) = first.pointer_mut(at) {
                    let scaled = price.as_f64().unwrap_or_default() * factor(&own.factor, path);
                    *price = json!((scaled * 1e10).round() / 1e10);
                }
            }
        }
        return prices;
    }
    let text = source.and_then(|own| own.text.as_ref());
    let sides = text.and_then(|own| own.input.as_ref().zip(own.output.as_ref()));
    let Some((input, output)) = sides else {
        return base.to_vec();
    };
    let listed = |prices: &Value| {
        let size = prices["tier"]["size"].as_u64();
        let own = |own: &&Override| {
            wanted(&own.when)
                && own.when.len() == if size.is_some() { 2 } else { 1 }
                && size.is_none_or(|size| own.when.get("context").and_then(passed) == Some(size))
        };
        let mut prices = prices.clone();
        let mut set = |at: &str, price: Option<f64>| {
            if let (Some(price), Some(own)) = (price, prices.pointer_mut(at)) {
                *own = json!(price);
            }
        };
        if let Some(own) = input.overrides.iter().find(own) {
            set("/input", own.price);
            set("/cache/read", own.cache.read);
            set("/cache/write", own.cache.write());
        }
        let own = output.overrides.iter().find(own);
        set("/output", own.and_then(|own| own.price));
        prices
    };
    base.iter().map(listed).collect()
}

/// A price nobody names stays as it is. One for each lifetime of the cache counts as the first.
fn factor(factor: &Value, path: &[&str]) -> f64 {
    let mut own = factor;
    for name in path {
        if own.is_number() {
            break;
        }
        own = &own[*name];
    }
    let first = own.as_object().and_then(|own| own.values().next());
    first.unwrap_or(own).as_f64().unwrap_or(1.0)
}

/// The size of a prompt from which a price holds.
fn passed(size: &Value) -> Option<u64> {
    size["gt"].as_u64().or_else(|| size["gte"].as_u64())
}

/// What some providers need and the catalog does not say.
fn adapt(traits: &mut Traits, provider: &str, id: &str) {
    let claude = id.contains("claude");
    if matches!(provider, "databricks" | "snowflake-cortex") && claude {
        let own = json!({"configured":{"targets":["tools", "system", "messages"]}});
        traits.capabilities.explicit_cache = serde_json::from_value(own).ok();
    }
    if provider == "snowflake-cortex" {
        let own = json!("max_completion_tokens");
        traits.compatibility.max_tokens_field = Deserialize::deserialize(own).ok();
    }
    if provider == "cloudflare-ai-gateway" && id.starts_with("workers-ai/") {
        traits.compatibility.require_assistant_content = Some(true);
    }
}

fn plain(provider: &str, source: &SourceModel, raw: &RawValue, local: bool) -> Option<Model> {
    let text = |kinds: &[String]| kinds.is_empty() || kinds.iter().any(|k| k.starts_with("text"));
    if source.status.as_deref() == Some("deprecated")
        || !text(&source.modalities.input)
        || !text(&source.modalities.output)
    {
        return None;
    }
    let (api, base, entry) = reach(source, local, true, |name| Api::named(name, &source.id))?;
    let mut traits = Traits::default();
    let compatibility = &entry["compatibility"];
    adapt(&mut traits, provider, &source.id);
    traits.compatibility.reasoning_field =
        compatibility["reasoning_field"].as_str().map(Into::into);
    if let Ok(field) = Deserialize::deserialize(&compatibility["max_tokens_field"]) {
        traits.compatibility.max_tokens_field = Some(field);
    }
    // Only a tested yes turns one on.
    let tested = |name: &str| (entry["capabilities"][name] == true).then_some(true);
    traits.capabilities.system_updates = tested("system_updates");
    traits.capabilities.reasoning_updates = tested("effort_updates");
    let context = source.limit.context.filter(|size| *size >= 1.0)? as u32;
    let output = (source.limit.output.unwrap_or_default() as u32).min(context);
    let own = &entry["capabilities"]["reasoning"];
    let own = if own.is_null() {
        &source.capabilities.reasoning
    } else {
        own
    };
    let reasoning = Reasoning::deserialize(own).unwrap_or_default();
    let variants = reasoning.variants(&Subject {
        api,
        provider,
        id: &source.id,
        output: output.into(),
    });
    Some(Model {
        traits,
        preferred: reasoning.preferred(&variants),
        variants,
        free: free(raw),
        released: released(&source.release_date),
        status: status(source),
        id: source.id.clone(),
        name: source.name.clone(),
        family: source.family.clone(),
        api,
        base,
        context,
        input: source.limit.input.unwrap_or_default() as u32,
        media: media(&source.modalities.input),
        output,
        tools: source.capabilities.tools.supported,
        cost: cost(source.cost.as_ref().and_then(|cost| cost.text.as_ref())),
    })
}

/// Prices per million text tokens, then the ones that replace them for long prompts.
fn cost(text: Option<&Text>) -> Vec<Value> {
    let priced = |side: &Side| matches!(side.unit.as_deref(), None | Some("token"));
    let sides = text.and_then(|text| text.input.as_ref().zip(text.output.as_ref()));
    let Some((input, output)) = sides.filter(|(one, two)| priced(one) && priced(two)) else {
        return vec![json!({"input":0,"output":0,"cache":{"read":0,"write":0}})];
    };
    let base = json!({"input":input.price,"output":output.price,
        "cache":{"read":input.cache.read.unwrap_or_default(),"write":input.cache.write().unwrap_or_default()}});
    let mut tiers = BTreeMap::new();
    let changes = input.overrides.iter().map(|change| (change, "input"));
    let changes = changes.chain(output.overrides.iter().map(|change| (change, "output")));
    for (change, side) in changes {
        let size = change
            .when
            .get("context")
            .filter(|_| change.when.len() == 1);
        let size = size.and_then(passed);
        let Some(size) = size else {
            continue;
        };
        let tier = tiers.entry(size).or_insert_with(|| {
            let mut tier = base.clone();
            tier["tier"] = json!({"type":"context","size":size});
            tier
        });
        if let Some(price) = change.price {
            tier[side] = json!(price);
        }
        if side == "input" {
            for (name, price) in [("read", change.cache.read), ("write", change.cache.write())] {
                if let Some(price) = price {
                    tier["cache"][name] = json!(price);
                }
            }
        }
    }
    std::iter::once(base).chain(tiers.into_values()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_stop_where_prompts_cost_more() {
        let cost = |tier: Option<u64>| {
            let mut own = json!({"input":1.0,"output":5.0,"cache":{"read":0.1,"write":0.0}});
            if let Some(size) = tier {
                own["tier"] = json!({"type":"context","size":size});
                own["input"] = json!(2.0);
            }
            own
        };
        let limits = |provider: &str, id: &str, family: &str, signed: bool| {
            let model = json!({"id":id,"name":id,"family":family,"api":"openai","base":"https://a.example",
                "released":0,"context":1_050_000,"input":922_000,"media":[],"output":128_000,"tools":true,
                "status":"active","cost":[cost(None),cost(Some(272_000))],"free":false,"variants":[]});
            let model = serde_json::from_value::<Model>(model).unwrap();
            let model = model.capped(provider, signed);
            (model.context, model.input)
        };
        assert_eq!(
            limits("openai", "gpt-6.3-astra", "gpt-astra", true),
            (400_000, 272_000)
        );
        assert_eq!(
            limits("openai", "gpt-6.2-sol", "gpt-sol", true),
            (628_000, 500_000)
        );
        assert_eq!(
            limits("openai", "gpt-6.2-sol", "gpt-sol", false),
            (628_000, 500_000)
        );
        assert_eq!(
            limits("openai", "gpt-6-luna", "gpt-luna", true),
            (400_000, 272_000)
        );
        assert_eq!(
            limits("openai", "gpt-6.2-luna", "gpt-luna", false),
            (400_000, 272_000)
        );
        assert_eq!(
            limits("other", "openai/gpt-6.2-sol", "", false),
            (400_000, 272_000)
        );
        assert_eq!(limits("openai", "o5", "o", false), (1_050_000, 922_000));
        assert_eq!(
            limits("any", "claude-opus-5-6", "claude-opus", false),
            (432_000, 922_000)
        );
    }

    #[test]
    fn only_usable_models_are_kept() {
        let entry = |id: &str, sdk: &str, url: &str| {
            json!({"id":id,"type":"chat","name":id,"release_date":"2026-09-22",
            "modalities":{"input":["text"],"output":["text"]},"capabilities":{"tools":{"supported":true}},
            "limit":{"context":1000,"output":4000},
            "cost":{"text":{"input":{"price":1,"cache":{"read":0.1,"write":{"5m":1.25,"9h":2.0}},
                "overrides":[{"when":{"context":{"gt":500}},"price":2},{"when":{"service_tier":{"equals":"flex"}},"price":9}]},
                "output":{"price":5}}},
            "api":{"other":{"base_url":url,"sdk":{"opencodeai":format!("@opencode/ai/providers/{sdk}")}}}})
        };
        let mut old = entry("old", "anthropic", "https://a.example/v1");
        old["status"] = json!("deprecated");
        let mut image = entry("image", "anthropic", "https://a.example/v1");
        image["modalities"]["output"] = json!(["image/png"]);
        let body = json!({
            "one":{"id":"one","name":"One","env":["ONE_KEY"],"models":{
                "good":entry("good","anthropic","https://a.example/v1"),
                "unknown":entry("unknown","future","https://a.example/v1"),
                "template":entry("template","openai-compatible","https://${HOST}/v1"),
                "plain":entry("plain","openai-compatible","http://a.example/v1"),
                "broken":{"id":"broken"},"old":old,"image":image}},
            "claude":{"id":"claude","name":"Taken","env":["KEY"],"models":{"a":entry("a","anthropic","https://a.example")}},
            "openai-codex":{"id":"openai-codex","name":"Codex","env":[],"models":{"gpt":{}}},
            "invalid":3
        });
        let saved = reduce(body.to_string().as_bytes(), false).unwrap();
        assert_eq!(saved.providers.len(), 1);
        let [model] = &saved.providers[0].models[..] else {
            panic!("expected one model")
        };
        assert_eq!((model.id.as_str(), model.output), ("good", 1000));
        assert_eq!(model.released, 1_790_035_200_000);
        assert_eq!(model.cost.len(), 2);
        assert_eq!(model.cost[0]["cache"], json!({"read":0.1,"write":1.25}));
        assert_eq!(model.cost[1]["input"], 2.0);
        assert_eq!(model.cost[1]["output"], 5.0);
        assert!(saved.plans["openai-codex"].is_empty());
        assert!(reduce(br#"{"error":"down"}"#, false).is_none());
        assert!(reduce(b"<html>", false).is_none());
    }
}
