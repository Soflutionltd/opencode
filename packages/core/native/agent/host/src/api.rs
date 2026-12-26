//! Who serves a model, and in which language. Each has the name of its package on the main server.
use opencode_ai::{
    Provider,
    providers::{
        alibaba::Alibaba, anthropic::Anthropic, anthropic_compatible::AnthropicCompatible,
        baseten::Baseten, cerebras::Cerebras, cohere::Cohere, deepinfra::DeepInfra,
        deepseek::DeepSeek, digitalocean::DigitalOcean, fireworks::Fireworks, google::Google,
        groq::Groq, meta::Meta, minimax::MiniMax, mistral::Mistral, moonshot::Moonshot,
        openai::OpenAi, openai_compatible::OpenAiCompatible, openrouter::OpenRouter,
        togetherai::TogetherAi, venice::Venice, vercel_ai_gateway::VercelAiGateway, xai::Xai,
        zai::Zai, zai_coding_plan::ZaiCodingPlan,
    },
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Vendor {
    Alibaba,
    Anthropic,
    /// Another provider that speaks as Anthropic does.
    AnthropicCompatible,
    Baseten,
    Cerebras,
    Cohere,
    Deepinfra,
    Deepseek,
    Digitalocean,
    Fireworks,
    Google,
    Groq,
    Meta,
    Minimax,
    Mistral,
    Moonshot,
    Openai,
    /// Another provider that speaks as OpenAI does.
    OpenaiCompatible,
    Openrouter,
    Togetherai,
    Venice,
    Vercel,
    Xai,
    Zai,
    ZaiCodingPlan,
}

/// The language of the requests.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Wire {
    Chat,
    Responses,
    Messages,
    Gemini,
    /// Mistral's and Cohere's own.
    Mistral,
    Cohere,
}

impl Wire {
    pub fn name(self) -> &'static str {
        match self {
            Self::Chat => "chat-completions",
            Self::Responses => "responses",
            Self::Messages => "messages",
            Self::Gemini => "generate-content",
            Self::Mistral => "mistral-chat",
            Self::Cohere => "cohere-chat",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(try_from = "String", into = "&'static str")]
pub struct Api {
    pub vendor: Vendor,
    pub wire: Wire,
}

/// The first name of a pair is the one that is written.
const NAMES: [(&str, Vendor, Wire); 48] = {
    use Vendor::*;
    use Wire::{Chat, Gemini, Messages, Responses};
    [
        ("alibaba", Alibaba, Chat),
        ("alibaba/chat", Alibaba, Chat),
        ("alibaba/messages", Alibaba, Messages),
        ("alibaba/responses", Alibaba, Responses),
        ("anthropic", Anthropic, Messages),
        ("anthropic-compatible", AnthropicCompatible, Messages),
        ("baseten", Baseten, Chat),
        ("cerebras", Cerebras, Chat),
        ("cohere", Cohere, Wire::Cohere),
        ("cohere/chat", Cohere, Chat),
        ("deepinfra", Deepinfra, Chat),
        ("deepseek", Deepseek, Chat),
        ("digitalocean", Digitalocean, Chat),
        ("digitalocean/responses", Digitalocean, Responses),
        ("fireworks", Fireworks, Chat),
        ("google", Google, Gemini),
        ("groq", Groq, Chat),
        ("meta", Meta, Responses),
        ("meta/chat", Meta, Chat),
        ("meta/messages", Meta, Messages),
        ("meta/responses", Meta, Responses),
        ("minimax", Minimax, Messages),
        ("minimax/chat", Minimax, Chat),
        ("minimax/messages", Minimax, Messages),
        ("minimax/responses", Minimax, Responses),
        ("mistral", Mistral, Wire::Mistral),
        ("moonshot", Moonshot, Chat),
        ("moonshot/chat", Moonshot, Chat),
        ("moonshot/messages", Moonshot, Messages),
        ("moonshot/responses", Moonshot, Responses),
        ("openai", Openai, Responses),
        ("openai/chat", Openai, Chat),
        ("openai/responses", Openai, Responses),
        ("openai-compatible", OpenaiCompatible, Chat),
        ("openai-compatible/responses", OpenaiCompatible, Responses),
        ("openrouter", Openrouter, Chat),
        ("openrouter/responses", Openrouter, Responses),
        ("togetherai", Togetherai, Chat),
        ("venice", Venice, Chat),
        ("venice/responses", Venice, Responses),
        ("vercel-ai-gateway/chat", Vercel, Chat),
        ("vercel-ai-gateway/messages", Vercel, Messages),
        ("vercel-ai-gateway/responses", Vercel, Responses),
        ("xai", Xai, Responses),
        ("zai", Zai, Chat),
        ("zai-coding-plan", ZaiCodingPlan, Chat),
        ("zai-coding-plan/messages", ZaiCodingPlan, Messages),
        ("zai-coding-plan/responses", ZaiCodingPlan, Responses),
    ]
};

impl TryFrom<String> for Api {
    type Error = &'static str;
    fn try_from(name: String) -> Result<Self, Self::Error> {
        let known = NAMES.iter().find(|own| own.0 == name);
        let (_, vendor, wire) = *known.ok_or("unknown provider")?;
        Ok(Self { vendor, wire })
    }
}

impl From<Api> for &'static str {
    fn from(api: Api) -> Self {
        let known = NAMES
            .iter()
            .find(|own| (own.1, own.2) == (api.vendor, api.wire));
        known.map_or("openai-compatible", |own| own.0)
    }
}

impl Api {
    pub const OPENAI: Self = Self {
        vendor: Vendor::Openai,
        wire: Wire::Responses,
    };
    pub const COMPATIBLE: Self = Self {
        vendor: Vendor::OpenaiCompatible,
        wire: Wire::Chat,
    };

    /// The package of a model of the catalog.
    pub fn named(package: &str, model: &str) -> Option<Self> {
        let name = package.strip_prefix("@opencode/ai/providers/")?;
        // The gateway of Vercel speaks as the maker of the model does.
        let name = match name {
            "vercel-ai-gateway" => match model.split_once('/') {
                Some(("openai", own)) if own.starts_with("gpt-") => "vercel-ai-gateway/responses",
                Some(("spacexai", own)) if own.starts_with("grok-") => {
                    "vercel-ai-gateway/responses"
                }
                Some(("meta", own)) if own.starts_with("muse-") => "vercel-ai-gateway/chat",
                _ => "vercel-ai-gateway/messages",
            },
            "zai/chat" => "zai",
            "zai-coding-plan/chat" => "zai-coding-plan",
            name => name,
        };
        name.to_owned().try_into().ok()
    }

    /// The connection of a provider, without a key yet.
    pub fn provider(self, id: &str, base: Option<&str>) -> Provider {
        macro_rules! own {
            ($vendor:ident) => {
                $vendor::from_env().into_provider()
            };
        }
        let address = base.unwrap_or_default();
        let provider = match self.vendor {
            Vendor::Alibaba => Alibaba::from_base_url(address).into_provider(),
            Vendor::Anthropic => own!(Anthropic),
            Vendor::AnthropicCompatible => {
                AnthropicCompatible::with_id(id, address).into_provider()
            }
            Vendor::Baseten => own!(Baseten),
            Vendor::Cerebras => own!(Cerebras),
            Vendor::Cohere => own!(Cohere),
            Vendor::Deepinfra => own!(DeepInfra),
            Vendor::Deepseek => own!(DeepSeek),
            Vendor::Digitalocean => own!(DigitalOcean),
            Vendor::Fireworks => own!(Fireworks),
            Vendor::Google => own!(Google),
            Vendor::Groq => own!(Groq),
            Vendor::Meta => own!(Meta),
            Vendor::Minimax => own!(MiniMax),
            Vendor::Mistral => own!(Mistral),
            Vendor::Moonshot => own!(Moonshot),
            Vendor::Openai => own!(OpenAi),
            Vendor::OpenaiCompatible => OpenAiCompatible::with_id(id, address).into_provider(),
            Vendor::Openrouter => own!(OpenRouter),
            Vendor::Togetherai => own!(TogetherAi),
            Vendor::Venice => own!(Venice),
            Vendor::Vercel => own!(VercelAiGateway),
            Vendor::Xai => own!(Xai),
            Vendor::Zai => own!(Zai),
            Vendor::ZaiCodingPlan => own!(ZaiCodingPlan),
        };
        match base {
            Some(base) => provider.base_url(base),
            None => provider,
        }
    }

    /// Whether it has no address of its own.
    pub fn needs_address(self) -> bool {
        matches!(
            self.vendor,
            Vendor::Alibaba | Vendor::AnthropicCompatible | Vendor::OpenaiCompatible
        )
    }

    /// How some providers ask to be told who sends requests, as `plugin/provider/attribution.ts` does.
    pub fn courtesy(self, base: Option<&str>) -> &'static [(&'static str, &'static str)] {
        const SITE: (&str, &str) = ("http-referer", "https://opencode.ai/");
        const TITLE: (&str, &str) = ("x-title", "opencode");
        match (self.vendor, base) {
            (Vendor::Openrouter, _) => &[SITE, TITLE],
            (Vendor::Cerebras, _) => &[("x-cerebras-3rd-party-integration", "opencode")],
            (Vendor::OpenaiCompatible, Some(base)) if self.wire == Wire::Chat => match base {
                "https://api.kilo.ai/api/gateway" | "https://zenmux.ai/api/v1" => &[SITE, TITLE],
                "https://integrate.api.nvidia.com/v1" => {
                    &[SITE, TITLE, ("x-billing-invoke-origin", "OpenCode")]
                }
                "https://api.llmgateway.io/v1" => &[SITE, TITLE, ("x-source", "opencode")],
                _ => &[],
            },
            _ => &[],
        }
    }
}

/// Whether a provider without a package of its own finds the prompts it read by their name.
pub fn remembers(provider: &str) -> bool {
    matches!(
        provider,
        "abliteration-ai"
            | "aihubmix"
            | "anyapi"
            | "auriko"
            | "edenai"
            | "jalapeno"
            | "llama"
            | "morph"
            | "snowflake-cortex"
            | "tencent-tokenhub"
            | "upstage"
            | "venice"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_provider_speaks_the_languages_it_is_named_for() {
        for (name, ..) in NAMES {
            let api = Api::try_from(name.to_owned()).unwrap();
            let written: &str = api.into();
            assert_eq!(Api::try_from(written.to_owned()), Ok(api));
            let base = Some("https://a.example/v1");
            let model = opencode_ai::ModelDefinition::api(api.wire.name());
            let model = api.provider("own", base).try_model_with("m", model);
            assert!(model.is_ok(), "{name}");
        }
        let named = |model| Api::named("@opencode/ai/providers/vercel-ai-gateway", model);
        assert_eq!(named("openai/gpt-6").unwrap().wire, Wire::Responses);
        assert_eq!(named("alibaba/qwen").unwrap().wire, Wire::Messages);
        assert!(Api::named("@opencode/ai/providers/future", "m").is_none());
    }
}
