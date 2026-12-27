//! How hard a model of the catalog can be asked to think, as `packages/core/src/variant.ts` tells for
//! the connections this service has.

use super::api::{Api, Vendor, Wire};
use opencode_ai::{
    ProviderOptions, Request,
    providers::{
        alibaba::AlibabaChatOptions,
        amazon_bedrock::BedrockConverseOptions,
        anthropic::AnthropicOptions,
        cohere::CohereOptions,
        google::GeminiOptions,
        groq::GroqOptions,
        minimax::MiniMaxChatOptions,
        mistral::MistralOptions,
        moonshot::MoonshotChatOptions,
        openai::{OpenAiChatOptions, OpenAiResponsesOptions},
        openrouter::OpenRouterOptions,
        venice::VeniceOptions,
        vercel_ai_gateway::VercelAiGatewayOptions,
        xai::XaiResponsesOptions,
        zai::ZaiChatOptions,
    },
};
use regex::Regex;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, sync::LazyLock};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Variant {
    pub id: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub settings: Map<String, Value>,
    /// Added to the request as it is.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub body: Map<String, Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
}

impl Variant {
    pub fn new(id: &str, settings: Value) -> Self {
        Self {
            id: id.into(),
            settings: fields(settings),
            body: Map::new(),
            headers: BTreeMap::new(),
        }
    }

    fn body(id: &str, body: Value) -> Self {
        Self {
            id: id.into(),
            settings: Map::new(),
            body: fields(body),
            headers: BTreeMap::new(),
        }
    }

    fn with(mut self, settings: Value) -> Self {
        self.settings.extend(fields(settings));
        self
    }
}

fn each(all: &[String], spell: impl Fn(&str) -> Variant) -> Vec<Variant> {
    all.iter().map(|own| spell(own)).collect()
}

/// Told by the kind of thinking it asks for.
fn switched(id: &str, kind: &str) -> Variant {
    Variant::new(id, json!({"thinking":{"type":kind}}))
}

fn switch(kind: &str) -> Vec<Variant> {
    vec![switched("none", "disabled"), switched("thinking", kind)]
}

fn budget(id: &str, tokens: u64) -> Variant {
    Variant::new(
        id,
        json!({"thinking":{"type":"enabled","budgetTokens":tokens}}),
    )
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
const ALIBABA_MOST: u64 = 64_000;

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
    /// Those of a model whose abilities nobody told.
    pub fn usual(&self) -> Vec<Variant> {
        const SHORT: &[&str] = &["low", "high", "max"];
        const LAST: &[&str] = &["high", "max"];
        const MOST: &[&str] = &["low", "medium", "high"];
        const ALL: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh"];
        let id = self.id.to_lowercase();
        let has = |all: &[&str]| all.iter().any(|own| id.contains(own));
        let claude = || match Claude::of(self.id) {
            Claude {
                major: 4, minor: 6, ..
            } => &["low", "medium", "high", "max"][..],
            _ => &["low", "medium", "high", "xhigh", "max"],
        };
        let efforts = match (self.api.vendor, self.api.wire) {
            (Vendor::Alibaba, wire @ (Wire::Chat | Wire::Messages)) => {
                let fixed = ["-thinking", "qwq", "deepseek-r1", "minimax-m2"];
                if wire == Wire::Chat && has(&fixed) {
                    return vec![];
                }
                if has(&["glm", "deepseek"]) {
                    LAST
                } else {
                    &["low", "medium", "xhigh"]
                }
            }
            (Vendor::Deepseek, _) => SHORT,
            (Vendor::Minimax, Wire::Messages) => return self.offer(Support::Toggle),
            (Vendor::Moonshot, Wire::Chat) if has(&["k2.5", "k2-5", "k2.6", "k2-6"]) => {
                return self.offer(Support::Toggle);
            }
            (Vendor::Moonshot, Wire::Chat | Wire::Messages) => SHORT,
            (Vendor::Zai | Vendor::ZaiCodingPlan, Wire::Chat) => {
                if has(&["glm-5.2", "glm-5-2", "glm-5p2", "glm5.2"])
                    && self.api.vendor == Vendor::Zai
                {
                    LAST
                } else {
                    let older = self.offer(Support::Toggle);
                    if !older.is_empty() {
                        return older;
                    }
                    SHORT
                }
            }
            (Vendor::ZaiCodingPlan, Wire::Messages) => {
                if has(&["glm-5.3", "glm-5-3", "glm-5p3"]) {
                    SHORT
                } else {
                    LAST
                }
            }
            (Vendor::OpenaiCompatible, Wire::Chat) if self.provider == "nvidia" => {
                if has(&["deepseek-v4"]) {
                    &["none", "high", "max"]
                } else if has(&["kimi-k3"]) {
                    SHORT
                } else if has(&["qwen", "gemma", "nemotron"]) {
                    return self.offer(Support::Toggle);
                } else {
                    MOST
                }
            }
            (Vendor::Vercel, Wire::Messages) if !self.id.starts_with("anthropic/") => MOST,
            (_, Wire::Messages) => claude(),
            (Vendor::Vercel, Wire::Responses) if self.id.starts_with("openai/gpt-") => ALL,
            (
                Vendor::Digitalocean
                | Vendor::OpenaiCompatible
                | Vendor::Openrouter
                | Vendor::Venice
                | Vendor::Vercel
                | Vendor::Vertex
                | Vendor::Xai,
                Wire::Responses,
            ) => MOST,
            (_, Wire::Responses) => ALL,
            _ => MOST,
        };
        let efforts = efforts.iter().map(|own| (*own).to_owned());
        self.offer(Support::Effort(&efforts.collect::<Vec<_>>()))
    }

    fn offer(&self, support: Support) -> Vec<Variant> {
        match (self.api.vendor, self.api.wire) {
            (Vendor::Alibaba, Wire::Chat) => self.alibaba(support),
            (Vendor::Alibaba, Wire::Messages) => match support {
                Support::Effort(all) => each(all, |own| match own {
                    "none" => switched(own, "disabled"),
                    own => Variant::new(own, json!({"thinking":{"type":"enabled"},"effort":own})),
                }),
                Support::Toggle => switch("enabled"),
                Support::Budget(own) => self.budgets(own, ALIBABA_MOST, budget),
            },
            (Vendor::Baseten, Wire::Chat) => self.baseten(support),
            (Vendor::Cohere, Wire::Cohere) => match support {
                Support::Effort(_) => vec![],
                Support::Toggle => switch("enabled"),
                Support::Budget(own) => self.budgets(own, self.output, |id, tokens| {
                    Variant::new(
                        id,
                        json!({"thinking":{"type":"enabled","tokenBudget":tokens}}),
                    )
                }),
            },
            (Vendor::Deepinfra, Wire::Chat) => {
                let named = |own: &&str| self.id.to_lowercase().contains(own);
                let fixed = ["k2.7-code", "k2-7-code"].iter().any(named);
                let set =
                    |id: &str, on: bool| Variant::body(id, json!({"reasoning":{"enabled":on}}));
                match support {
                    _ if fixed && self.id.to_lowercase().contains("kimi") => vec![],
                    Support::Toggle => vec![set("none", false), set("thinking", true)],
                    own => chat(own),
                }
            }
            (Vendor::Deepseek, Wire::Chat) => {
                let set = |id: &str, on: &str| Variant::body(id, json!({"thinking":{"type":on}}));
                match support {
                    Support::Effort(all) => each(all, |own| match own {
                        "none" => set(own, "disabled"),
                        own => set(own, "enabled").with(json!({"reasoningEffort":own})),
                    }),
                    Support::Toggle => vec![set("none", "disabled"), set("thinking", "enabled")],
                    Support::Budget(_) => vec![],
                }
            }
            (Vendor::Minimax, Wire::Messages) => match support {
                Support::Toggle if !self.old_minimax() => switch("adaptive"),
                _ => vec![],
            },
            (Vendor::Moonshot, Wire::Chat) => {
                let id = self.id.to_lowercase();
                let has = |all: &[&str]| all.iter().any(|own| id.contains(own));
                let choice = has(&["k2.5", "k2-5", "k2.6", "k2-6"]);
                match support {
                    _ if has(&["k2-thinking", "k2.7-code", "k2-7-code"]) => vec![],
                    Support::Toggle if choice => switch("enabled"),
                    Support::Effort(_) if !choice => chat(support),
                    _ => vec![],
                }
            }
            (Vendor::Moonshot, Wire::Messages) => match support {
                Support::Effort(all) if !self.id.to_lowercase().contains("kimi-k2") => {
                    each(all, |own| Variant::new(own, json!({"effort":own})))
                }
                _ => vec![],
            },
            (Vendor::Openrouter, Wire::Chat) => {
                let set = |id: &str, own: Value| Variant::new(id, json!({"reasoning":own}));
                match support {
                    Support::Effort(all) => each(all, |own| set(own, json!({"effort":own}))),
                    Support::Toggle => vec![
                        set("none", json!({"enabled":false})),
                        set("thinking", json!({"enabled":true})),
                    ],
                    Support::Budget(own) => self.budgets(own, self.output, |id, tokens| {
                        set(id, json!({"max_tokens":tokens}))
                    }),
                }
            }
            (Vendor::Venice, Wire::Chat) => match support {
                Support::Toggle => vec![
                    Variant::new("none", json!({"reasoning":{"enabled":false}})),
                    Variant::new("thinking", json!({"reasoning":{"enabled":true}})),
                ],
                own => chat(own),
            },
            (Vendor::Vercel, Wire::Messages) if self.id.starts_with("anthropic/") => {
                self.claude(support)
            }
            (Vendor::Vercel, Wire::Messages | Wire::Chat) => match support {
                Support::Effort(_) => chat(support),
                Support::Toggle => switch("adaptive"),
                Support::Budget(own) => {
                    let alibaba = self.id.starts_with("alibaba/");
                    let most = if alibaba { ALIBABA_MOST } else { self.output };
                    self.budgets(own, most, budget)
                }
            },
            (Vendor::Zai | Vendor::ZaiCodingPlan, Wire::Chat) => self.zai(support),
            (Vendor::ZaiCodingPlan, Wire::Messages) => {
                let id = self.id.to_lowercase();
                let forced = ["glm-5.3", "glm-5-3", "glm-5p3"];
                let forced = forced.iter().any(|own| id.contains(own));
                match support {
                    Support::Effort(all) => each(all, |own| {
                        let kind = match own {
                            "none" | "minimal" => "disabled",
                            _ => "enabled",
                        };
                        Variant::new(own, json!({"thinking":{"type":kind},"effort":own}))
                    }),
                    Support::Toggle if !forced => switch("enabled"),
                    _ => vec![],
                }
            }
            (Vendor::OpenaiCompatible, Wire::Chat) if self.provider == "nvidia" => {
                self.nvidia(support)
            }
            // Models of others switch through the template of the conversation.
            (Vendor::Vertex | Vendor::Workers, Wire::Chat) => {
                let name = match self.id.to_lowercase().contains("deepseek") {
                    true if self.api.vendor == Vendor::Vertex => "thinking",
                    _ => "enable_thinking",
                };
                let set = |id: &str, on: bool| {
                    Variant::body(id, json!({"chat_template_kwargs":{name:on}}))
                };
                match support {
                    Support::Toggle => vec![set("none", false), set("thinking", true)],
                    Support::Effort(all) if self.api.vendor == Vendor::Workers => {
                        each(all, |own| match own {
                            "none" => set(own, false),
                            own => Variant::new(own, json!({"reasoningEffort":own})),
                        })
                    }
                    own => chat(own),
                }
            }
            (_, Wire::Converse) => self.converse(support),
            (_, Wire::Responses) => match support {
                Support::Effort(all) => all.iter().map(|own| responses(own)).collect(),
                _ => vec![],
            },
            (_, Wire::Messages) => self.claude(support),
            (_, Wire::Gemini) => self.gemini(support),
            (_, Wire::Chat | Wire::Mistral | Wire::Cohere) => chat(support),
        }
    }

    /// Amazon passes on what each maker wants.
    fn converse(&self, support: Support) -> Vec<Variant> {
        let claude = self.id.contains("anthropic");
        let adaptive = json!({"type":"adaptive","display":"summarized"});
        let set =
            |id: &str, own: Value| Variant::body(id, json!({"additionalModelRequestFields":own}));
        match support {
            Support::Effort(all) => each(all, |own| {
                let fields = if claude {
                    let mut fields = json!({"output_config":{"effort":own}});
                    if !Claude::of(self.id).manual() {
                        fields["thinking"] = adaptive.clone();
                    }
                    fields
                } else if self.id.contains("openai.gpt-oss") {
                    json!({"reasoning_effort":own})
                } else if self.id.contains("openai.") || self.id.contains("xai.") {
                    json!({"reasoning":{"effort":own}})
                } else {
                    json!({"reasoningConfig":{"type":"enabled","maxReasoningEffort":own}})
                };
                set(own, fields)
            }),
            Support::Toggle if claude => vec![
                set("none", json!({"thinking":{"type":"disabled"}})),
                set("thinking", json!({"thinking":adaptive})),
            ],
            Support::Toggle => vec![
                set("none", json!({"reasoningConfig":{"type":"disabled"}})),
                set("thinking", json!({"reasoningConfig":{"type":"enabled"}})),
            ],
            Support::Budget(own) if claude => self.budgets(own, CLAUDE_MOST, budget),
            Support::Budget(own) => self.budgets(own, self.output, |id, tokens| {
                set(
                    id,
                    json!({"reasoningConfig":{"type":"enabled","budgetTokens":tokens}}),
                )
            }),
        }
    }

    /// The first ones always think.
    fn old_minimax(&self) -> bool {
        let id = self.id.to_lowercase();
        let rest = ["minimax-m2", "minimax.m2", "minimaxm2"]
            .iter()
            .find_map(|own| id.split_once(own));
        rest.is_some_and(|(_, rest)| rest.is_empty() || rest.starts_with(['.', '-']))
    }

    fn alibaba(&self, support: Support) -> Vec<Variant> {
        let set = |id: &str, on: bool| Variant::new(id, json!({"enableThinking":on}));
        match support {
            Support::Effort(all) => each(all, |own| match own {
                "none" => set(own, false),
                own => set(own, true).with(json!({"reasoningEffort":own})),
            }),
            Support::Toggle => vec![set("none", false), set("thinking", true)],
            Support::Budget(own) => self.budgets(own, ALIBABA_MOST, |id, tokens| {
                set(id, true).with(json!({"thinkingBudget":tokens}))
            }),
        }
    }

    /// GLM is told apart in the template, and one DeepSeek in the request.
    fn baseten(&self, support: Support) -> Vec<Variant> {
        let id = self.id.to_lowercase();
        let template = |on: bool| json!({"chat_template_args":{"enable_thinking":on}});
        let glm = ["glm-5.2", "glm-5-2", "glm-5p2"];
        let glm = glm.iter().any(|own| id.contains(own));
        match support {
            Support::Effort(all) => each(all, |own| {
                let body = if glm {
                    template(own != "none")
                } else if id.contains("deepseek-v4-pro-0813") && own != "none" {
                    json!({"thinking":{"type":"enabled"}})
                } else {
                    json!({})
                };
                Variant::body(own, body).with(json!({"reasoningEffort":own}))
            }),
            Support::Toggle => vec![
                Variant::body("none", template(false)),
                Variant::body("thinking", template(true)),
            ],
            Support::Budget(_) => vec![],
        }
    }

    /// GLM can be told how hard to think since 5.2, and cannot be told not to since 5.3.
    fn zai(&self, support: Support) -> Vec<Variant> {
        static VERSION: LazyLock<Option<Regex>> =
            LazyLock::new(|| Regex::new(r"glm-?(\d+)(?:(?:[.-]|p)(\d+))?").ok());
        let id = self.id.to_lowercase();
        let found = VERSION.as_ref().and_then(|own| own.captures(&id));
        let number = |at| found.as_ref()?.get(at)?.as_str().parse::<u32>().ok();
        let version = number(1).map(|major| (major, number(2).unwrap_or_default()));
        let coding = self.api.vendor == Vendor::ZaiCodingPlan;
        let latest = coding || version.is_none_or(|own| own >= (5, 3));
        let on = json!({"type":"enabled","clear_thinking":false});
        match support {
            Support::Toggle if latest => vec![],
            Support::Toggle => vec![
                switched("none", "disabled"),
                Variant::new("thinking", json!({"thinking":on})),
            ],
            Support::Effort(all) => each(all, |own| match own {
                "none" | "minimal" => switched(own, "disabled"),
                own => Variant::new(own, json!({"thinking":on,"reasoningEffort":own})),
            }),
            Support::Budget(_) => vec![],
        }
    }

    fn claude(&self, support: Support) -> Vec<Variant> {
        let info = Claude::of(self.id);
        let adaptive = json!({"type":"adaptive","display":"summarized"});
        let off = || Variant::new("none", json!({"thinking":{"type":"disabled"}}));
        let spend = |tokens: u64| json!({"type":"enabled","budgetTokens":tokens});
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
                    Some(Some(tokens)) => spend(tokens),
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
                    Some(Some(tokens)) => spend(tokens),
                    Some(None) => return vec![],
                };
                vec![
                    off(),
                    Variant::new("thinking", json!({"thinking":thinking})),
                ]
            }
            Support::Budget(own) => self.budgets(own, CLAUDE_MOST, budget),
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

/// Asks with these settings. What its API does not know is for the caller, to send as it is.
pub fn apply(
    request: Request,
    api: Api,
    settings: &Map<String, Value>,
) -> Result<(Request, Map<String, Value>), serde_json::Error> {
    if settings.is_empty() {
        return Ok((request, Map::new()));
    }
    fn read<T: DeserializeOwned + Serialize + Into<ProviderOptions>>(
        settings: Map<String, Value>,
    ) -> Result<(ProviderOptions, Map<String, Value>), serde_json::Error> {
        let mut rest = settings.clone();
        let known = serde_json::from_value::<T>(settings.into())?;
        let read = serde_json::to_value(&known)?;
        rest.retain(|name, own| {
            read.get(name).is_none() && !own.is_null() && !super::own::option(name)
        });
        Ok((known.into(), rest))
    }
    let mut settings = settings.clone();
    super::own::spelled(api, &mut settings);
    let given = settings.clone();
    let (options, mut rest) = match (api.vendor, api.wire) {
        (Vendor::Alibaba, Wire::Chat) => read::<AlibabaChatOptions>(settings)?,
        (Vendor::Openrouter, Wire::Chat) => read::<OpenRouterOptions>(settings)?,
        (Vendor::Moonshot, Wire::Chat) => read::<MoonshotChatOptions>(settings)?,
        (Vendor::Minimax, Wire::Chat) => read::<MiniMaxChatOptions>(settings)?,
        (Vendor::Venice, Wire::Chat) => read::<VeniceOptions>(settings)?,
        (Vendor::Groq, _) => read::<GroqOptions>(settings)?,
        (Vendor::Xai, _) => read::<XaiResponsesOptions>(settings)?,
        (Vendor::Zai | Vendor::ZaiCodingPlan, Wire::Chat) => read::<ZaiChatOptions>(settings)?,
        // Its Claude models take Anthropic's settings.
        (Vendor::Vercel, Wire::Messages | Wire::Chat) if !settings.contains_key("effort") => {
            read::<VercelAiGatewayOptions>(settings)?
        }
        (_, Wire::Responses) => read::<OpenAiResponsesOptions>(settings)?,
        (_, Wire::Messages) => {
            if let Some(Value::Object(thinking)) = settings.get_mut("thinking")
                && let Some(tokens) = thinking.remove("budgetTokens")
            {
                thinking.insert("budget_tokens".into(), tokens);
            }
            read::<AnthropicOptions>(settings)?
        }
        (_, Wire::Gemini) => read::<GeminiOptions>(settings)?,
        (_, Wire::Chat) => read::<OpenAiChatOptions>(settings)?,
        (_, Wire::Mistral) => read::<MistralOptions>(settings)?,
        (_, Wire::Cohere) => read::<CohereOptions>(settings)?,
        (_, Wire::Converse) => read::<BedrockConverseOptions>(settings)?,
    };
    // Chat providers whose own options leave these out are sent them as OpenAI names them.
    if matches!(options, ProviderOptions::MiniMaxChat(_)) {
        for (name, wire) in [
            ("reasoningEffort", "reasoning_effort"),
            ("textVerbosity", "verbosity"),
            ("serviceTier", "service_tier"),
            ("safetyIdentifier", "safety_identifier"),
        ] {
            rest.remove(name);
            if let Some(own) = given.get(name) {
                rest.insert(wire.into(), own.clone());
            }
        }
    }
    Ok((request.provider_options(options), rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn api(name: &str) -> Api {
        name.to_owned().try_into().unwrap()
    }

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
        let own = offered(Api::OPENAI, "openai", "gpt-6", 9, levels.clone());
        assert_eq!(own[0]["id"], "none");
        assert_eq!(own[1]["settings"]["reasoningEffort"], "high");
        let own = offered(
            Api::OPENAI,
            "openai",
            "gpt-6",
            9,
            json!({"supported":true,"effort":["disabled"]}),
        );
        assert_eq!(own[0]["id"], "persistent");
        let own = offered(
            api("anthropic"),
            "anthropic",
            "claude-opus-5-6",
            64_000,
            levels.clone(),
        );
        assert_eq!(own[0]["settings"], json!({"thinking":{"type":"disabled"}}));
        assert_eq!(own[1]["settings"]["thinking"]["type"], "adaptive");
        let own = offered(
            api("anthropic"),
            "anthropic",
            "claude-fable-5-2",
            64_000,
            levels.clone(),
        );
        assert_eq!(own.as_array().unwrap().len(), 1);
        let own = offered(
            api("anthropic"),
            "anthropic",
            "claude-haiku-4-5",
            64_000,
            levels.clone(),
        );
        assert_eq!(own[2]["settings"]["thinking"]["budgetTokens"], 31_999);
        assert_eq!(own[1]["settings"]["thinking"]["budgetTokens"], 16_000);
        let own = offered(api("google"), "google", "gemini", 9, levels.clone());
        assert_eq!(own[0]["settings"]["thinkingConfig"]["thinkingBudget"], 0);
        let own = offered(Api::COMPATIBLE, "nvidia", "z-ai/glm-5", 9, levels.clone());
        assert_eq!(
            own[1]["body"]["chat_template_kwargs"]["clear_thinking"],
            false
        );
        let own = offered(Api::COMPATIBLE, "other", "glm", 9, levels);
        assert_eq!(
            own[1],
            json!({"id":"high","settings":{"reasoningEffort":"high"}})
        );
        let none = offered(
            api("google"),
            "google",
            "gemini",
            9,
            json!({"supported":false}),
        );
        assert_eq!(none, json!([]));
    }

    #[test]
    fn providers_have_words_of_their_own() {
        let levels = json!({"supported":true,"toggle":true,"effort":["none","high"]});
        let most = json!({"supported":true,"budget":{"min":1024}});
        let ids = |own: &Value| {
            let own = own.as_array().unwrap().iter();
            own.map(|own| own["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let made = offered(api("deepseek"), "deepseek", "v4", 9, levels.clone());
        assert_eq!(made[0]["body"]["thinking"]["type"], "disabled");
        assert_eq!(made[1]["body"]["thinking"]["type"], "enabled");
        assert_eq!(made[1]["settings"]["reasoningEffort"], "high");
        let made = offered(
            api("alibaba/chat"),
            "alibaba",
            "qwen",
            100_000,
            most.clone(),
        );
        assert_eq!(made[1]["settings"]["thinkingBudget"], 63_999);
        let made = offered(api("openrouter"), "openrouter", "a/b", 9, levels.clone());
        assert_eq!(made[1]["settings"]["reasoning"], json!({"effort":"high"}));
        let gateway = |id, own| {
            offered(
                api("vercel-ai-gateway/messages"),
                "vercel",
                id,
                100_000,
                own,
            )
        };
        assert_eq!(
            gateway("anthropic/claude-opus-5-6", levels.clone())[1]["settings"]["effort"],
            "high"
        );
        assert_eq!(
            gateway("other/own", most)[1]["settings"]["thinking"]["budgetTokens"],
            99_999
        );
        let toggle = json!({"supported":true,"toggle":true});
        let zai = |id| ids(&offered(api("zai"), "zai", id, 9, toggle.clone()));
        assert_eq!(zai("glm-5"), ["none", "thinking"]);
        assert!(zai("glm-5.3").is_empty());
        let kimi = |id| {
            ids(&offered(
                api("moonshot"),
                "moonshotai",
                id,
                9,
                levels.clone(),
            ))
        };
        assert_eq!(kimi("kimi-k3"), ["none", "high"]);
        assert_eq!(kimi("kimi-k2.6"), ["none"]);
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
