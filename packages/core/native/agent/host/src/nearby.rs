//! Models served on this computer or a machine of the user: Ollama, LM Studio and vLLM. They are asked
//! what they have as `packages/core/src/plugin/provider/local.ts` does.
use super::{
    Shared,
    config::{Address, Setup},
    desktop,
    generate::Endpoint,
    locked,
    remote::Remote,
};
use opencode_ai::Secret;
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

const EVERY: Duration = Duration::from_secs(30);
/// A tunnel can take several seconds to open.
const PATIENCE: Duration = Duration::from_secs(15);
const LIMIT: usize = 16 * 1024 * 1024;
/// The window of a model that does not tell its own.
const WINDOW: u32 = 200_000;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Ollama,
    LmStudio,
    Vllm,
}

const KINDS: [Kind; 3] = [Kind::Ollama, Kind::LmStudio, Kind::Vllm];

impl Kind {
    fn id(self) -> &'static str {
        match self {
            Self::Ollama => "ollama",
            Self::LmStudio => "lmstudio",
            Self::Vllm => "vllm",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Ollama => "Ollama",
            Self::LmStudio => "LM Studio",
            Self::Vllm => "vLLM",
        }
    }

    /// Where it answers unless the user says otherwise.
    fn usual(self) -> &'static str {
        match self {
            Self::Ollama => "http://127.0.0.1:11434/v1",
            Self::LmStudio => "http://127.0.0.1:1234/v1",
            Self::Vllm => "http://127.0.0.1:8000/v1",
        }
    }

    /// Ends of an address that are not part of where its own API is, the longest first.
    fn ends(self) -> &'static [&'static str] {
        match self {
            Self::Ollama => &["/v1", "/api"],
            Self::LmStudio => &["/api/v1", "/v1"],
            Self::Vllm => &["/v1"],
        }
    }
}

/// Where a provider this file knows answers, unless the user says otherwise.
pub fn usual(provider: &str) -> Option<&'static str> {
    let own = KINDS.into_iter().find(|own| own.id() == provider);
    own.map(Kind::usual)
}

/// The name of a provider this file knows.
pub fn named(provider: &str) -> Option<&'static str> {
    let own = KINDS.into_iter().find(|own| own.id() == provider);
    own.map(Kind::name)
}

/// One server to ask.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Place {
    kind: Kind,
    base: String,
    key: String,
    /// Whether the user wrote the address, and so expects an answer.
    written: bool,
}

impl Place {
    fn of(kind: Kind, own: Option<&Address>, usual: bool) -> Option<Self> {
        let written = own.and_then(|own| own.base.as_deref());
        let base = written.or(usual.then(|| kind.usual()))?;
        Some(Self {
            kind,
            base: base.trim_end_matches('/').into(),
            key: own.and_then(|own| own.key.clone()).unwrap_or_default(),
            written: written.is_some(),
        })
    }

    fn at(&self, path: &str) -> Option<Url> {
        let mut url = Url::parse(&self.base).ok()?;
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        let own = url.path().trim_end_matches('/').to_owned();
        let ends = self.kind.ends().iter();
        let own = ends.map(|end| own.strip_suffix(end)).find_map(|own| own);
        let start = own.map_or_else(
            || url.path().trim_end_matches('/').to_owned(),
            str::to_owned,
        );
        url.set_path(&format!("{start}{path}"));
        url.set_query(None);
        url.set_fragment(None);
        Some(url)
    }

    async fn ask(
        &self,
        http: &reqwest::Client,
        path: &str,
        body: Option<Value>,
    ) -> Result<Vec<u8>, &'static str> {
        let url = self.at(path).ok_or("address")?;
        let mut request = match &body {
            Some(body) => http
                .post(url)
                .header("content-type", "application/json")
                .body(body.to_string()),
            None => http.get(url),
        };
        if !self.key.is_empty() {
            request = request.bearer_auth(&self.key);
        }
        let request = request.header("accept", "application/json");
        let mut reply = request.send().await.map_err(|_| "network")?;
        if !reply.status().is_success() {
            return Err("status");
        }
        let mut whole = Vec::new();
        while let Some(chunk) = reply.chunk().await.map_err(|_| "network")? {
            if whole.len() + chunk.len() > LIMIT {
                return Err("size");
            }
            whole.extend_from_slice(&chunk);
        }
        Ok(whole)
    }

    async fn discover(
        &self,
        http: &reqwest::Client,
        shows: &Mutex<Shows>,
    ) -> Result<Vec<Found>, &'static str> {
        let read = |_| "format";
        let mut all = match self.kind {
            Kind::Ollama => self.ollama(http, shows).await?,
            Kind::LmStudio => {
                let body = self.ask(http, "/api/v1/models", None).await?;
                let list = serde_json::from_slice::<Studio>(&body).map_err(read)?;
                let list = list.models.into_iter();
                list.filter(|own| own.kind == "llm" && !own.key.is_empty())
                    .map(Found::from)
                    .collect()
            }
            Kind::Vllm => {
                self.ask(http, "/health", None).await?;
                let body = self.ask(http, "/v1/models", None).await?;
                let list = serde_json::from_slice::<Served>(&body).map_err(read)?;
                let list = list.data.into_iter();
                // Tools depend on how the server was started, which it does not tell.
                list.filter(|own| own.owner == "vllm" && !own.id.is_empty())
                    .map(|own| Found {
                        name: own.id.clone(),
                        id: own.id,
                        context: own.context,
                        tools: true,
                        ..Found::default()
                    })
                    .collect()
            }
        };
        all.sort_by(|one, other| one.id.cmp(&other.id));
        all.dedup_by(|one, other| one.id == other.id);
        Ok(all)
    }

    /// Each model is described apart, once for each of its versions.
    async fn ollama(
        &self,
        http: &reqwest::Client,
        shows: &Mutex<Shows>,
    ) -> Result<Vec<Found>, &'static str> {
        let body = self.ask(http, "/api/tags", None).await?;
        let list = serde_json::from_slice::<Tags>(&body).map_err(|_| "format")?;
        let mut all = Vec::new();
        let mut kept = HashMap::new();
        for own in list.models.into_iter().filter(|own| !own.model.is_empty()) {
            let version = (own.model.clone(), own.digest.clone());
            let known = locked(shows)
                .get(self)
                .and_then(|known| known.get(&version).cloned());
            let show = match known {
                Some(show) => show,
                None => {
                    let asked = Some(json!({"model":own.model}));
                    // One that cannot be described is left out until the next time.
                    let Ok(body) = self.ask(http, "/api/show", asked).await else {
                        continue;
                    };
                    let Ok(show) = serde_json::from_slice::<Show>(&body) else {
                        continue;
                    };
                    Arc::new(show)
                }
            };
            kept.insert(version, show.clone());
            let can = |what: &str| show.capabilities.iter().any(|own| own == what);
            if !can("completion") {
                continue;
            }
            let mut sizes = show.model_info.iter();
            let context = sizes.find_map(|(name, size)| {
                let size = size.as_u64().filter(|size| *size > 0);
                size.filter(|_| name.ends_with(".context_length"))
            });
            let details = show.details.as_ref().unwrap_or(&own.details);
            let family = Some(&details.family).filter(|own| !own.is_empty());
            all.push(Found {
                name: own.name,
                family: family.or(Some(&own.details.family)).cloned(),
                tools: can("tools"),
                sees: can("vision"),
                context,
                id: own.model,
            });
        }
        locked(shows).insert(self.clone(), kept);
        Ok(all)
    }
}

type Shows = HashMap<Place, HashMap<(String, String), Arc<Show>>>;

#[derive(Default, Clone, PartialEq)]
struct Found {
    id: String,
    name: String,
    family: Option<String>,
    tools: bool,
    sees: bool,
    context: Option<u64>,
}

impl Found {
    fn endpoint(&self, place: &Place) -> Endpoint {
        let name = if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        };
        let catalog = desktop::Catalog::nearby(
            name.clone(),
            self.family.clone().filter(|own| !own.is_empty()),
            self.context
                .map_or(WINDOW, |size| size.try_into().unwrap_or(u32::MAX)),
            self.tools,
            self.sees,
        );
        let remote = Remote::open(place.base.clone(), Secret::new(&place.key));
        Endpoint::nearby(place.kind.id(), &self.id, remote, catalog)
    }
}

#[derive(Deserialize)]
struct Tags {
    models: Vec<Tag>,
}
#[derive(Deserialize)]
struct Tag {
    #[serde(default)]
    name: String,
    model: String,
    #[serde(default)]
    digest: String,
    #[serde(default)]
    details: Details,
}
#[derive(Deserialize, Default)]
struct Details {
    #[serde(default)]
    family: String,
}
#[derive(Deserialize)]
struct Show {
    details: Option<Details>,
    #[serde(default)]
    capabilities: Vec<String>,
    #[serde(default)]
    model_info: Map<String, Value>,
}

#[derive(Deserialize)]
struct Studio {
    models: Vec<Loadable>,
}
#[derive(Deserialize)]
struct Loadable {
    #[serde(rename = "type")]
    kind: String,
    key: String,
    display_name: String,
    architecture: Option<String>,
    loaded_instances: Vec<Instance>,
    max_context_length: Option<u64>,
    capabilities: Option<Able>,
    #[serde(default)]
    has_vision_adapter: bool,
}
#[derive(Deserialize)]
struct Instance {
    config: Loaded,
}
#[derive(Deserialize)]
struct Loaded {
    context_length: u64,
}
#[derive(Deserialize)]
struct Able {
    vision: bool,
}

impl From<Loadable> for Found {
    fn from(own: Loadable) -> Self {
        // One that is loaded has the window it was loaded with.
        let loaded = own.loaded_instances.iter();
        let loaded = loaded.map(|own| own.config.context_length).min();
        let able = own.capabilities.as_ref();
        Self {
            id: own.key,
            name: own.display_name,
            family: own.architecture,
            // It gives tools to any model, trained for them or not.
            tools: true,
            sees: able.map_or(own.has_vision_adapter, |own| own.vision),
            context: loaded.or(own.max_context_length).filter(|size| *size > 0),
        }
    }
}

#[derive(Deserialize)]
struct Served {
    data: Vec<Offered>,
}
#[derive(Deserialize)]
struct Offered {
    id: String,
    #[serde(rename = "owned_by")]
    owner: String,
    #[serde(rename = "max_model_len")]
    context: Option<u64>,
}

struct Known {
    found: Vec<Found>,
    models: Vec<Arc<Endpoint>>,
}

/// What the servers had when they last answered.
#[derive(Default)]
pub struct Nearby {
    /// Whether the usual addresses are tried. Not with a fixture, which must not see this computer.
    usual: bool,
    known: Mutex<HashMap<Place, Known>>,
    silent: Mutex<HashSet<Place>>,
    shows: Mutex<Shows>,
}

impl Nearby {
    pub fn new(usual: bool) -> Self {
        Self {
            usual,
            ..Self::default()
        }
    }

    fn places(&self, setup: &Setup) -> impl Iterator<Item = Place> {
        KINDS.into_iter().filter_map(|kind| {
            let own = setup.addresses.get(kind.id());
            Place::of(kind, own, self.usual)
        })
    }

    /// Those a project can use.
    pub fn models(&self, setup: &Setup) -> Vec<Arc<Endpoint>> {
        let known = locked(&self.known);
        let known = self.places(setup).filter_map(|place| known.get(&place));
        known.flat_map(|own| own.models.iter().cloned()).collect()
    }

    /// Whether what they have changed.
    async fn look(&self, http: &reqwest::Client, place: &Place) -> bool {
        let found = match place.discover(http, &self.shows).await {
            Ok(found) => found,
            // A server that is away for a moment keeps its models.
            Err(stage) => {
                if place.written && locked(&self.silent).insert(place.clone()) {
                    let name = place.kind.name();
                    eprintln!("ArcCode cannot ask {name} for its models: {stage}");
                }
                return false;
            }
        };
        locked(&self.silent).remove(place);
        let mut known = locked(&self.known);
        let before = known.get(place).map(|own| &own.found);
        if before.map_or(found.is_empty(), |before| *before == found) {
            return false;
        }
        let models = found.iter().map(|own| Arc::new(own.endpoint(place)));
        let models = models.collect();
        known.insert(place.clone(), Known { found, models });
        true
    }
}

/// Asks every server the open projects name, until the service stops.
pub async fn follow(host: Shared) {
    let http = reqwest::Client::builder().timeout(PATIENCE).build();
    let Ok(http) = http else {
        eprintln!("ArcCode cannot look for models on this computer");
        return;
    };
    let nearby = &host.models.nearby;
    loop {
        let others = host.others();
        let hosts = std::iter::once(&host).chain(&others);
        let places = hosts.flat_map(|host| nearby.places(&host.setup));
        let places = places.collect::<HashSet<_>>();
        drop(others);
        let looks = places.iter().map(|place| nearby.look(&http, place));
        let changed = futures_util::future::join_all(looks).await;
        if changed.contains(&true) {
            host.listed();
        }
        tokio::time::sleep(EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_leads_to_the_own_api_of_its_server() {
        for (kind, base, path, expected) in [
            (
                Kind::Ollama,
                "http://a:1/v1/",
                "/api/tags",
                "http://a:1/api/tags",
            ),
            (
                Kind::Ollama,
                "http://a:1/x/api",
                "/api/tags",
                "http://a:1/x/api/tags",
            ),
            (
                Kind::LmStudio,
                "http://a:1/api/v1",
                "/api/v1/models",
                "http://a:1/api/v1/models",
            ),
            (
                Kind::Vllm,
                "https://a/p/v1?k=1",
                "/health",
                "https://a/p/health",
            ),
            (Kind::Vllm, "http://a:1", "/health", "http://a:1/health"),
        ] {
            let own = Address {
                base: Some(base.into()),
                key: None,
            };
            let place = Place::of(kind, Some(&own), true).unwrap();
            assert_eq!(place.at(path).unwrap().as_str(), expected);
        }
        assert!(Place::of(Kind::Vllm, None, false).is_none());
        assert_eq!(named("lmstudio"), Some("LM Studio"));
    }
}
