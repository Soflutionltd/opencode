//! Models that make images and videos, or that sort content, and the tools that use them. Behaves as
//! `packages/core/src/generate.ts` and `video-generation.ts` do.
use super::{
    Failure, Shared,
    api::Api,
    builtin::Halt,
    codemode::Item,
    connect::{self, Access, Plan},
    interactive::{Call, skipped},
    remote::{CODEX, FILES, Remote, Traits, Trouble, reason},
    shell::locked,
};
use arccode_agent_engine::provider::Reconnect;
use opencode_ai::{
    AiError, Client, HttpOptions, Model, Secret, Timeout, TimeoutConfig,
    providers::{
        baseten::Baseten, byteplus::BytePlus, deepinfra::DeepInfra, digitalocean::DigitalOcean,
        google::Google, meta::Meta, minimax::MiniMax, openai::OpenAi,
        openai_compatible::OpenAiCompatible, opencode::OpenCode, openrouter::OpenRouter,
        typesafe_ai::TypeSafeAi, vercel_ai_gateway::VercelAiGateway, volcengine::Volcengine,
        xai::Xai, zai::Zai,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::watch, task::JoinSet};

mod classify;
mod making;

pub use making::recover;

/// How often something refused is asked for again.
const RETRIES: u32 = 3;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Image,
    Video,
    Decision,
}

impl Kind {
    const ALL: [Self; 3] = [Self::Image, Self::Video, Self::Decision];

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Decision => "decision",
        }
    }

    fn tool(self) -> &'static str {
        match self {
            Self::Image => "generate_image",
            Self::Video => "generate_video",
            Self::Decision => "classify",
        }
    }
}

/// Whose requests a model takes. Only those that need nothing but a key and an address.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, Debug)]
#[serde(rename_all = "kebab-case")]
pub enum Sdk {
    Baseten,
    Byteplus,
    Deepinfra,
    Digitalocean,
    Google,
    Meta,
    Minimax,
    Openai,
    OpenaiCompatible,
    Opencode,
    Openrouter,
    TypesafeAi,
    VercelAiGateway,
    Volcengine,
    Xai,
    Zai,
}

impl Sdk {
    /// The one the catalog names, when it makes things of this kind.
    pub fn named(name: &str, kind: Kind) -> Option<Self> {
        let name = name.strip_prefix("@opencode/ai/providers/")?;
        let (maker, made) = name.split_once('/')?;
        if made.strip_suffix('s') != Some(kind.name()) {
            return None;
        }
        let sdk = serde_json::from_value::<Self>(json!(maker)).ok()?;
        let known = match kind {
            Kind::Image => matches!(
                sdk,
                Self::Deepinfra
                    | Self::Digitalocean
                    | Self::Google
                    | Self::Meta
                    | Self::Minimax
                    | Self::Openai
                    | Self::OpenaiCompatible
                    | Self::Openrouter
                    | Self::VercelAiGateway
                    | Self::Xai
                    | Self::Zai
            ),
            Kind::Video => matches!(
                sdk,
                Self::Byteplus
                    | Self::Google
                    | Self::Meta
                    | Self::Minimax
                    | Self::Openrouter
                    | Self::Volcengine
                    | Self::Xai
            ),
            Kind::Decision => matches!(
                sdk,
                Self::Baseten
                    | Self::Digitalocean
                    | Self::Google
                    | Self::Openai
                    | Self::Opencode
                    | Self::Openrouter
                    | Self::TypesafeAi
                    | Self::VercelAiGateway
            ),
        };
        known.then_some(sdk)
    }
}

/// A model that does not chat.
#[derive(Clone, Serialize, Deserialize)]
pub struct Maker {
    pub provider: String,
    pub id: String,
    pub name: String,
    pub family: Option<String>,
    pub kind: Kind,
    pub sdk: Sdk,
    pub base: String,
    pub released: i64,
    pub status: String,
    /// Whether it can be shown images.
    pub images: bool,
    pub cost: Vec<Value>,
    pub free: bool,
}

/// A model ready to be asked, and what goes with each request.
struct Reach {
    client: &'static Client,
    model: Model,
    http: HttpOptions,
    key: Secret,
}

impl Maker {
    fn reference(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }

    /// As clients list it.
    pub fn describe(&self) -> Value {
        let mut inputs = vec!["text"];
        inputs.extend(self.images.then_some("image"));
        let mut info = json!({"id":self.id,"modelID":self.id,"providerID":self.provider,"type":self.kind,
            "name":self.name,"enabled":true,"status":self.status,"time":{"released":self.released.max(0)},
            "limit":{"context":0,"output":0},"cost":self.cost,"variants":[],
            "capabilities":{"tools":false,"input":inputs,"output":[self.kind]}});
        if let Some(family) = &self.family {
            info["family"] = json!(family);
        }
        info
    }

    fn model(&self, access: &Access) -> Option<Model> {
        let key = access.key.clone();
        let codex = matches!(access.plan, Some(Plan::Codex(_)));
        let base = if codex { CODEX } else { &self.base };
        macro_rules! build {
            ($maker:ident, $kind:ident) => {
                $maker::from_env()
                    .api_key(key)
                    .base_url(base)
                    .$kind(self.id.as_str())
            };
        }
        // The address of an OpenAI handle decides how it speaks, so it is given first.
        let openai = |key| OpenAi::builder().base_url(base).api_key(key).build();
        let compatible = |key| OpenAiCompatible::with_id(&self.provider, base).api_key(key);
        Some(match (self.kind, self.sdk) {
            (Kind::Image, Sdk::Deepinfra) => build!(DeepInfra, image),
            (Kind::Image, Sdk::Digitalocean) => build!(DigitalOcean, image),
            (Kind::Image, Sdk::Google) => build!(Google, image),
            (Kind::Image, Sdk::Meta) => build!(Meta, image),
            (Kind::Image, Sdk::Minimax) => build!(MiniMax, image),
            (Kind::Image, Sdk::Openai) => openai(key).image(self.id.as_str()),
            (Kind::Image, Sdk::OpenaiCompatible) => compatible(key).image(self.id.as_str()),
            (Kind::Image, Sdk::Openrouter) => build!(OpenRouter, image),
            (Kind::Image, Sdk::VercelAiGateway) => build!(VercelAiGateway, image),
            (Kind::Image, Sdk::Xai) => build!(Xai, image),
            (Kind::Image, Sdk::Zai) => build!(Zai, image),
            (Kind::Video, Sdk::Byteplus) => build!(BytePlus, video),
            (Kind::Video, Sdk::Google) => build!(Google, video),
            (Kind::Video, Sdk::Meta) => build!(Meta, video),
            (Kind::Video, Sdk::Minimax) => build!(MiniMax, video),
            (Kind::Video, Sdk::Openrouter) => build!(OpenRouter, video),
            (Kind::Video, Sdk::Volcengine) => build!(Volcengine, video),
            (Kind::Video, Sdk::Xai) => build!(Xai, video),
            (Kind::Decision, Sdk::Baseten) => build!(Baseten, decision),
            (Kind::Decision, Sdk::Digitalocean) => build!(DigitalOcean, decision),
            (Kind::Decision, Sdk::Google) => build!(Google, decision),
            (Kind::Decision, Sdk::Openai) => openai(key).decision(self.id.as_str()),
            (Kind::Decision, Sdk::Opencode) => build!(OpenCode, decision),
            (Kind::Decision, Sdk::Openrouter) => build!(OpenRouter, decision),
            (Kind::Decision, Sdk::TypesafeAi) => build!(TypeSafeAi, decision),
            (Kind::Decision, Sdk::VercelAiGateway) => build!(VercelAiGateway, decision),
            _ => return None,
        })
    }

    async fn reach(&self, host: &Shared, sid: &str, patience: Duration) -> Result<Reach, String> {
        let api = match self.provider.as_str() {
            "openai" => Api::OPENAI,
            _ => Api::COMPATIBLE,
        };
        let remote = Remote::connected(api, self.base.clone(), &self.provider, Traits::default());
        let access = connect::enter(host, &self.provider, &remote, Some(sid), self.free);
        let access = access.await.map_err(|own| super::codemode::reason(&own))?;
        let mut http = HttpOptions::default().timeout(TimeoutConfig {
            total: None,
            headers: Some(Timeout::Duration(patience)),
            chunk: Some(Timeout::Duration(Duration::from_secs(300))),
        });
        for (name, value) in access.headers(&self.provider) {
            http = http.header(name, value);
        }
        Ok(Reach {
            client: FILES.as_ref().map_err(|()| "Requests are unavailable")?,
            model: self
                .model(&access)
                .ok_or("This model cannot be used here")?,
            http,
            key: access.key,
        })
    }
}

/// What went wrong, for the model: which size or length a provider refuses is worth knowing. An account
/// problem is only named, and the key is never repeated.
fn told(error: &AiError, key: &Secret) -> String {
    let kind = reason(error);
    let text = error.message();
    if kind == "authentication" || text.is_empty() {
        return format!("Provider request failed: {kind}");
    }
    let text = text.replace(key.expose(), "[key]");
    match text.char_indices().nth(1000) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

/// Waits before the next try, or says why there is none.
async fn again(error: AiError, key: &Secret, before: &mut Reconnect) -> Result<(), String> {
    let next = Trouble::new(&error).wait(before);
    let next = next.filter(|next| next.attempt <= RETRIES + 1);
    let next = next.ok_or_else(|| told(&error, key))?;
    tokio::time::sleep(Duration::from_millis(next.delay.into())).await;
    Ok(())
}

/// The kinds that can be made now.
pub async fn offered(host: &Shared) -> Result<Vec<Kind>, Failure> {
    let makers = connect::makers(host).await?;
    let has = |kind: &Kind| makers.iter().any(|own| own.kind == *kind);
    let off = |kind: &Kind| match kind {
        Kind::Image => host.setup.images.off,
        Kind::Video => host.setup.videos.off,
        Kind::Decision => false,
    };
    let kinds = Kind::ALL.into_iter();
    Ok(kinds.filter(|kind| has(kind) && !off(kind)).collect())
}

pub fn named(name: &str) -> bool {
    Kind::ALL.iter().any(|kind| kind.tool() == name)
}

/// The tools for programs.
pub fn items(kinds: &[Kind]) -> Vec<Item> {
    let tools = kinds.iter().map(|kind| {
        let (description, input, output) = match kind {
            Kind::Decision => classify::about(),
            _ => making::about(*kind),
        };
        Item {
            path: kind.tool().into(),
            id: kind.tool().into(),
            description,
            input,
            output,
            pinned: *kind != Kind::Decision,
            order: 0,
        }
    });
    tools.collect()
}

/// The same for agents that cannot run programs.
pub fn definitions(kinds: &[Kind]) -> Vec<Value> {
    let tools = items(kinds).into_iter().map(|own| {
        json!({"type":"function","function":{"name":own.id,"description":own.description,"parameters":own.input}})
    });
    tools.collect()
}

/// What a call gives: its text, its value for programs and what clients show.
struct Given {
    text: String,
    value: Value,
    metadata: Value,
}

async fn run(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Given, Halt> {
    match call.name.as_str() {
        "classify" => classify::run(host, sid, call).await,
        "generate_image" => making::start(host, sid, mid, call, Kind::Image).await,
        _ => making::start(host, sid, mid, call, Kind::Video).await,
    }
}

/// The recorded state of a direct call.
pub async fn execute(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Value, Failure> {
    match run(host, sid, mid, call).await {
        Ok(given) => Ok(
            json!({"status":"completed","input":call.input,"metadata":given.metadata,
            "content":[{"type":"text","text":given.text}]}),
        ),
        Err(Halt::Refused(reason)) => Ok(skipped(&call.input, &reason)),
        Err(Halt::Ended(failure)) => Err(failure),
    }
}

/// What a program gets.
pub async fn nested(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Value, Halt> {
    run(host, sid, mid, call).await.map(|given| given.value)
}

/// The model a call names, or the best one: the configured one, then the newest of the provider the
/// conversation uses, then the newest. The second value says why the configured one was not used.
async fn choose(
    host: &Shared,
    sid: &str,
    kind: Kind,
    asked: Option<&str>,
    images: bool,
) -> Result<(Arc<Maker>, String), String> {
    let name = kind.name();
    let known = connect::makers(host).await;
    let known = known.map_err(|own| super::codemode::reason(&own))?;
    let known = known.into_iter().filter(|own| own.kind == kind);
    let known = known.collect::<Vec<_>>();
    let able = |own: &&Arc<Maker>| !images || own.images;
    let find = |provider: &str, id: &str| {
        let mut all = known.iter();
        all.find(|own| own.provider == provider && own.id == id)
    };
    if let Some(asked) = asked {
        let (reference, variant) = match asked.split_once('#') {
            Some((reference, variant)) => (reference, Some(variant)),
            None => (asked, None),
        };
        let parts = reference.split_once('/');
        let Some((provider, id)) = parts.filter(|(one, two)| !one.is_empty() && !two.is_empty())
        else {
            return Err(format!(
                "Invalid model \"{asked}\". Use \"providerID/modelID\" or \"providerID/modelID#variant\"."
            ));
        };
        let Some(own) = find(provider, id) else {
            let article = if kind == Kind::Image {
                "an available image"
            } else {
                "an available"
            };
            let rest = if kind == Kind::Image {
                String::new()
            } else {
                format!(" {name}")
            };
            return Err(format!(
                "Model \"{reference}\" is not {article}{rest} model. Use the models tool with type: \"{name}\" to see what is available."
            ));
        };
        if variant.is_some() {
            return Err(format!(
                "Model \"{reference}\" has no variants. Omit the variant."
            ));
        }
        if !able(&own) {
            let others = known.iter().filter(able).take(3);
            let others = others.map(|own| own.reference()).collect::<Vec<_>>();
            let start = format!("Model \"{reference}\" does not accept input images");
            return Err(match others[..] {
                [] => format!("{start}, and no available image model does."),
                _ => format!("{start}. Image models that do: {}.", others.join(", ")),
            });
        }
        return Ok((own.clone(), String::new()));
    }
    let settings = match kind {
        Kind::Image => host.setup.images.model.as_ref(),
        Kind::Video => host.setup.videos.model.as_ref(),
        Kind::Decision => None,
    };
    let preferred = settings.map(|(provider, id)| (provider, id, find(provider, id)));
    if let Some((_, _, Some(own))) = preferred
        && able(&own)
    {
        return Ok((own.clone(), String::new()));
    }
    let row = super::peers::row(host, sid).await;
    let row = row.map_err(|own| super::codemode::reason(&own))?;
    let provider = &row["model"]["providerID"];
    let usable = known.iter().filter(able).collect::<Vec<_>>();
    let same = usable.iter().find(|own| *provider == *own.provider);
    let Some(own) = same.or(usable.first()) else {
        return Err(if known.is_empty() {
            format!("No {name} model is available.")
        } else {
            "None of the available image models accept input images.".into()
        });
    };
    let note = match preferred {
        Some((provider, id, found)) if kind == Kind::Image => {
            let reason = if found.is_some() {
                "doesn't accept input images"
            } else {
                "isn't available"
            };
            format!(" {provider}/{id} {reason}; used {}.", own.reference())
        }
        _ => String::new(),
    };
    Ok(((*own).clone(), note))
}

#[derive(Clone, Copy, PartialEq)]
enum Stop {
    No,
    Cancelled,
    /// Nobody has to be told.
    Quiet,
}

struct Work {
    job: Value,
    stop: watch::Sender<Stop>,
}

/// What is being made, for every folder of the service.
#[derive(Default)]
pub struct Works {
    under: Mutex<BTreeMap<String, Work>>,
    tasks: Mutex<JoinSet<()>>,
}

impl Works {
    pub fn jobs(&self) -> Vec<Value> {
        locked(&self.under)
            .values()
            .map(|own| own.job.clone())
            .collect()
    }

    /// Whether a conversation waits for something.
    pub fn busy(&self, sid: &str) -> bool {
        let under = locked(&self.under);
        under.values().any(|own| own.job["sessionID"] == sid)
    }

    /// Whether there is one of this name.
    pub fn cancel(&self, key: &str, quiet: bool) -> bool {
        let under = locked(&self.under);
        let Some(work) = under.get(key) else {
            return false;
        };
        let how = if quiet { Stop::Quiet } else { Stop::Cancelled };
        work.stop.send_replace(how);
        true
    }

    /// Stops what is made for a conversation, without telling it. Whether there was something.
    pub fn leave(&self, sid: &str) -> bool {
        let under = locked(&self.under);
        let own = under.values().filter(|own| own.job["sessionID"] == sid);
        let mut left = false;
        for work in own {
            work.stop.send_replace(Stop::Quiet);
            left = true;
        }
        left
    }

    /// The next start of the service goes on with what is left.
    pub async fn stop(&self) {
        let mut tasks = std::mem::take(&mut *locked(&self.tasks));
        tasks.shutdown().await;
    }
}
