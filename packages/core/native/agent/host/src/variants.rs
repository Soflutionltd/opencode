//! How hard a model of the catalog can be asked to think, as `packages/core/src/variant.ts` tells for
//! the connections this service has.

use super::remote::Api;
use opencode_ai::{
    ProviderOptions, Request,
    providers::{
        anthropic::AnthropicOptions,
        google::GeminiOptions,
        openai::{OpenAiChatOptions, OpenAiResponsesOptions},
    },
};
use regex::Regex;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Variant {
    pub id: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub settings: Map<String, Value>,
    /// Added to the request as it is.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub body: Map<String, Value>,
}

impl Variant {
    pub fn new(id: &str, settings: Value) -> Self {
        Self {
            id: id.into(),
            settings: fields(settings),
            body: Map::new(),
        }
    }

    fn body(id: &str, body: Value) -> Self {
        Self {
            id: id.into(),
            settings: Map::new(),
            body: fields(body),
        }
    }
}

fn fields(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(fields) => fields,
        _ => Map::new(),
    }
}

/// What the catalog says about thinking.
#[derive(Deserialize, Default, Clone)]
pub struct Reasoning {
    supported: bool,
    #[serde(default)]
    toggle: bool,
    effort: Option<Vec<String>>,
    budget: Option<Budget>,
    #[serde(default)]
    default: Value,
}

#[derive(Deserialize, Default, Clone, Copy)]
struct Budget {
    min: Option<u64>,
    max: Option<u64>,
}

/// What a variant is made for.
pub struct Subject<'a> {
    pub api: Api,
    pub provider: &'a str,
    pub id: &'a str,
    /// The longest reply.
    pub output: u64,
}

#[derive(Clone, Copy)]
enum Support<'a> {
    Toggle,
    Effort(&'a [String]),
    Budget(Budget),
}

const CLAUDE_MOST: u64 = 32_000;

impl Reasoning {
    pub fn variants(&self, subject: &Subject) -> Vec<Variant> {
        if !self.supported {
            return vec![];
        }
        let efforts = self.effort.iter().flatten();
        let efforts = efforts.filter(|own| *own != "default").cloned();
        let efforts = efforts.collect::<Vec<_>>();
        let switch = if self.toggle {
            subject.offer(Support::Toggle)
        } else {
            vec![]
        };
        let main = match (&self.effort, self.budget) {
            (Some(_), _) => subject.offer(Support::Effort(&efforts)),
            (None, Some(budget)) => subject.offer(Support::Budget(budget)),
            (None, None) => switch.clone(),
        };
        let mut all: Vec<Variant> = Vec::new();
        let off = switch.into_iter().filter(|own| own.id == "none");
        for own in off.chain(main) {
            if all.iter().all(|known| known.id != own.id) {
                all.push(own);
            }
        }
        all
    }

    /// The one the provider uses when nothing is asked, if it can be chosen too.
    pub fn preferred(&self, variants: &[Variant]) -> Option<String> {
        let id = match (self.default["type"].as_str()?, &self.default["value"]) {
            ("effort", Value::String(id)) => id.as_str(),
            ("toggle", Value::Bool(true)) => "thinking",
            ("toggle", Value::Bool(false)) => "none",
            _ => return None,
        };
        let known = self.supported && variants.iter().any(|own| own.id == id);
        known.then(|| id.to_owned())
    }
}

impl Subject<'_> {
    fn offer(&self, support: Support) -> Vec<Variant> {
        match self.api {
            Api::Openai => match support {
                Support::Effort(all) => all.iter().map(|own| responses(own)).collect(),
                _ => vec![],
            },
            Api::Anthropic => self.claude(support),
            Api::Google => self.gemini(support),
            Api::OpenaiCompatible if self.provider == "nvidia" => self.nvidia(support),
            Api::OpenaiCompatible => chat(support),
        }
    }

    fn claude(&self, support: Support) -> Vec<Variant> {
        let info = Claude::of(self.id);
        let adaptive = json!({"type":"adaptive","display":"summarized"});
        let off = || Variant::new("none", json!({"thinking":{"type":"disabled"}}));
        let budget = |tokens: u64| json!({"type":"enabled","budgetTokens":tokens});
        let manual = || Some(self.output.saturating_sub(1).min(16_000)).filter(|own| *own >= 1024);
        match support {
            Support::Effort(all) => {
                let first = info.family == "opus" && (info.major, info.minor) == (4, 5);
                if info.manual() && !first {
                    return self.claude(Support::Budget(Budget {
                        min: Some(1024),
                        max: None,
                    }));
                }
                let thinking = match first.then(manual) {
                    None => adaptive,
                    Some(Some(tokens)) => budget(tokens),
                    Some(None) => return vec![],
                };
                let all = all.iter().filter(|own| !info.always || *own != "none");
                all.map(|own| match own.as_str() {
                    "none" => off(),
                    own => Variant::new(own, json!({"thinking":thinking,"effort":own})),
                })
                .collect()
            }
            Support::Toggle if info.always => vec![],
            Support::Toggle => {
                let thinking = match info.manual().then(manual) {
                    None => adaptive,
                    Some(Some(tokens)) => budget(tokens),
                    Some(None) => return vec![],
                };
                vec![
                    off(),
                    Variant::new("thinking", json!({"thinking":thinking})),
                ]
            }
            Support::Budget(own) => self.budgets(own, CLAUDE_MOST, |id, tokens| {
                Variant::new(id, json!({"thinking":budget(tokens)}))
            }),
        }
    }

    fn gemini(&self, support: Support) -> Vec<Variant> {
        let budget = |id: &str, shown: bool, tokens: i64| {
            let config = json!({"includeThoughts":shown,"thinkingBudget":tokens});
            Variant::new(id, json!({"thinkingConfig":config}))
        };
        match support {
            Support::Effort(all) => {
                let level = |own: &String| {
                    let config = json!({"includeThoughts":true,"thinkingLevel":own});
                    Variant::new(own, json!({"thinkingConfig":config}))
                };
                all.iter().map(level).collect()
            }
            Support::Toggle => vec![budget("none", false, 0), budget("thinking", true, -1)],
            Support::Budget(own) => self.budgets(own, self.output, |id, tokens| {
                budget(id, true, tokens as i64)
            }),
        }
    }

    /// Each model here has its own words, which go through the template of the conversation.
    fn nvidia(&self, support: Support) -> Vec<Variant> {
        let id = self.id.to_lowercase();
        let has = |part: &str| id.contains(part);
        let template =
            |id: &str, own: Value| Variant::body(id, json!({"chat_template_kwargs":own}));
        let switch = |name: &str| {
            vec![
                template("none", json!({name:false})),
                template("thinking", json!({name:true})),
            ]
        };
        if has("deepseek-v4") {
            return match support {
                Support::Toggle => switch("thinking"),
                Support::Budget(_) => vec![],
                Support::Effort(all) => all
                    .iter()
                    .map(|own| match own.as_str() {
                        "none" => template("none", json!({"thinking":false})),
                        own => template(own, json!({"thinking":true,"reasoning_effort":own})),
                    })
                    .collect(),
            };
        }
        if has("kimi-k2.6") || has("kimi-k2-6") {
            return switch("thinking");
        }
        if has("kimi-k3") {
            return match support {
                Support::Toggle => switch("thinking"),
                own => chat(own),
            };
        }
        if has("minimax-m3") {
            return vec![
                template("none", json!({"thinking_mode":"disabled"})),
                template("thinking", json!({"thinking_mode":"enabled"})),
            ];
        }
        if has("glm") {
            let on = json!({"enable_thinking":true,"clear_thinking":false});
            return vec![
                template("none", json!({"enable_thinking":false})),
                template("thinking", on),
            ];
        }
        match support {
            Support::Effort(_) => chat(support),
            Support::Toggle => switch("enable_thinking"),
            Support::Budget(own) => self.budgets(own, self.output, |id, tokens| {
                let own = json!({"enable_thinking":true});
                Variant::body(
                    id,
                    json!({"chat_template_kwargs":own,"reasoning_budget":tokens}),
                )
            }),
        }
    }

    /// Half of what can be thought, and all of it.
    fn budgets(
        &self,
        own: Budget,
        ceiling: u64,
        spell: impl Fn(&str, u64) -> Variant,
    ) -> Vec<Variant> {
        let limit = ceiling.min(self.output).saturating_sub(1);
        let most = own.max.map_or(limit, |max| max.min(limit));
        if most == 0 {
            return vec![];
        }
        let high = most.div_ceil(2).max(own.min.unwrap_or_default()).min(most);
        vec![spell("high", high), spell("max", most)]
    }
}

fn responses(effort: &str) -> Variant {
    let id = if effort == "disabled" {
        "persistent"
    } else {
        effort
    };
    Variant::new(
        id,
        json!({"reasoningEffort":effort,"reasoningSummary":"auto","include":["reasoning.encrypted_content"]}),
    )
}

fn chat(support: Support) -> Vec<Variant> {
    let Support::Effort(all) = support else {
        return vec![];
    };
    let all = all.iter();
    all.map(|own| Variant::new(own, json!({"reasoningEffort":own})))
        .collect()
}

/// What the name of a Claude model says.
struct Claude {
    family: String,
    major: u32,
    minor: u32,
    /// Whether it always thinks.
    always: bool,
}

impl Claude {
    fn of(id: &str) -> Self {
        static NAMES: LazyLock<[Option<Regex>; 2]> = LazyLock::new(|| {
            [
                r"(?:claude-)?(?<family>opus|sonnet|haiku|fable|mythos)-(?<major>\d+)(?:[.-](?<minor>\d+))?",
                r"claude-(?<major>\d+)(?:[.-](?<minor>\d+))?-(?<family>opus|sonnet|haiku|fable|mythos)",
            ]
            .map(|own| Regex::new(own).ok())
        });
        let id = id.to_lowercase();
        let found = NAMES.iter().flatten().find_map(|own| own.captures(&id));
        let part = |name: &str| found.as_ref().and_then(|own| own.name(name));
        let number = |name| part(name).and_then(|own| own.as_str().parse().ok());
        let family = part("family").map_or("", |own| own.as_str()).to_owned();
        Self {
            always: matches!(family.as_str(), "fable" | "mythos") || id.contains("mythos-preview"),
            family,
            major: number("major").unwrap_or_default(),
            minor: number("minor").unwrap_or_default(),
        }
    }

    /// Whether it is told how many tokens to think with.
    fn manual(&self) -> bool {
        (self.major, self.minor) == (3, 7) || (self.major == 4 && self.minor < 6)
    }
}

/// The least a model can think, for work that needs none.
pub fn least(all: &[Variant]) -> Option<&str> {
    let known = |id: &&str| all.iter().any(|own| own.id == *id);
    ["none", "minimal", "low"].into_iter().find(known)
}

/// The same when it is less than what was selected: `low` can make a model think that would not.
pub fn less<'a>(all: &'a [Variant], selected: &str) -> Option<&'a str> {
    let rank = |id: &str| all.iter().position(|own| own.id == id);
    let fits = |id: &&str| rank(id).is_some() && (*id != "low" || rank(id) < rank(selected));
    ["none", "minimal", "low"].into_iter().find(fits)
}

/// Whether OpenAI lets a model be asked for short answers.
pub fn concise(id: &str) -> bool {
    static NAMES: LazyLock<Option<Regex>> = LazyLock::new(|| {
        let own = r"(?:^|[/.])gpt-5(?:\.[1-6](?:[.:-]|$)|-(?:mini|nano)(?:[.:-]|$)|$)";
        Regex::new(own).ok()
    });
    let id = id.to_lowercase();
    if id.contains("gpt-6") {
        return true;
    }
    let other = id.contains("-chat") || id.contains("-image");
    !other && NAMES.as_ref().is_some_and(|own| own.is_match(&id))
}

/// Asks for a variant. Its body is for the caller, who has other fields to add.
pub fn apply(
    request: Request,
    api: Api,
    settings: &Map<String, Value>,
) -> Result<Request, serde_json::Error> {
    if settings.is_empty() {
        return Ok(request);
    }
    fn read<T: DeserializeOwned>(settings: Map<String, Value>) -> Result<T, serde_json::Error> {
        serde_json::from_value(settings.into())
    }
    let mut settings = settings.clone();
    if let Some(Value::Object(thinking)) = settings.get_mut("thinking")
        && let Some(tokens) = thinking.remove("budgetTokens")
    {
        thinking.insert("budget_tokens".into(), tokens);
    }
    let options: ProviderOptions = match api {
        Api::Openai => read::<OpenAiResponsesOptions>(settings)?.into(),
        Api::Anthropic => read::<AnthropicOptions>(settings)?.into(),
        Api::Google => read::<GeminiOptions>(settings)?.into(),
        Api::OpenaiCompatible => read::<OpenAiChatOptions>(settings)?.into(),
    };
    Ok(request.provider_options(options))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(api: Api, provider: &str, id: &str, output: u64, reasoning: Value) -> Value {
        let reasoning = Reasoning::deserialize(reasoning).unwrap();
        let subject = Subject {
            api,
            provider,
            id,
            output,
        };
        json!(reasoning.variants(&subject))
    }

    #[test]
    fn each_connection_has_its_own_words() {
        let levels = json!({"supported":true,"toggle":true,"effort":["default","none","high"]});
        let own = offered(Api::Openai, "openai", "gpt-6", 9, levels.clone());
        assert_eq!(own[0]["id"], "none");
        assert_eq!(own[1]["settings"]["reasoningEffort"], "high");
        let own = offered(
            Api::Openai,
            "openai",
            "gpt-6",
            9,
            json!({"supported":true,"effort":["disabled"]}),
        );
        assert_eq!(own[0]["id"], "persistent");
        let own = offered(
            Api::Anthropic,
            "anthropic",
            "claude-opus-5-6",
            64_000,
            levels.clone(),
        );
        assert_eq!(own[0]["settings"], json!({"thinking":{"type":"disabled"}}));
        assert_eq!(own[1]["settings"]["thinking"]["type"], "adaptive");
        let own = offered(
            Api::Anthropic,
            "anthropic",
            "claude-fable-5-2",
            64_000,
            levels.clone(),
        );
        assert_eq!(own.as_array().unwrap().len(), 1);
        let own = offered(
            Api::Anthropic,
            "anthropic",
            "claude-haiku-4-5",
            64_000,
            levels.clone(),
        );
        assert_eq!(own[2]["settings"]["thinking"]["budgetTokens"], 31_999);
        assert_eq!(own[1]["settings"]["thinking"]["budgetTokens"], 16_000);
        let own = offered(Api::Google, "google", "gemini", 9, levels.clone());
        assert_eq!(own[0]["settings"]["thinkingConfig"]["thinkingBudget"], 0);
        let own = offered(
            Api::OpenaiCompatible,
            "nvidia",
            "z-ai/glm-5",
            9,
            levels.clone(),
        );
        assert_eq!(
            own[1]["body"]["chat_template_kwargs"]["clear_thinking"],
            false
        );
        let own = offered(Api::OpenaiCompatible, "other", "glm", 9, levels);
        assert_eq!(
            own[1],
            json!({"id":"high","settings":{"reasoningEffort":"high"}})
        );
        let none = offered(
            Api::Google,
            "google",
            "gemini",
            9,
            json!({"supported":false}),
        );
        assert_eq!(none, json!([]));
    }

    #[test]
    fn names_are_given_with_little_thought() {
        let all = |ids: &[&str]| {
            let all = ids.iter().map(|id| Variant::new(id, json!({})));
            all.collect::<Vec<_>>()
        };
        let levels = all(&["low", "medium", "high"]);
        assert_eq!(least(&levels), Some("low"));
        assert_eq!(less(&levels, "medium"), Some("low"));
        assert_eq!(less(&levels, "default"), None);
        assert_eq!(less(&all(&["none", "low"]), "default"), Some("none"));
    }

    #[test]
    fn only_some_openai_models_can_be_brief() {
        for id in [
            "gpt-6.2-sol",
            "gpt-5",
            "gpt-5-mini",
            "gpt-5.5",
            "openai/gpt-5.1-codex",
        ] {
            assert!(concise(id), "{id}");
        }
        for id in ["gpt-5-pro", "gpt-5.1-chat", "gpt-5.9", "gpt-4.1", "o4-mini"] {
            assert!(!concise(id), "{id}");
        }
    }
}
