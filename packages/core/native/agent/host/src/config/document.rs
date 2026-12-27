//! One configuration file. A setting that cannot be read is left out and the others still count,
//! and the names of the first version are translated, as `packages/core/src/config/normalize.ts` does.
use super::Address;
use crate::{
    commands::{Source, legacy},
    compaction::{self, Buffer},
    edits::{Effect, Rule},
    mcp::{Config, Settings, Timeouts},
    own,
    policies::Statement,
    websearch::Choice,
};
use indexmap::IndexMap;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value, json, value::RawValue};
use std::{
    fs,
    num::{NonZeroU32, NonZeroU64},
    path::Path,
};

/// Fields as written: the last matching rule wins, so their order counts.
type Fields = IndexMap<String, Box<RawValue>>;

#[derive(Default)]
pub struct Document {
    pub permissions: Vec<Rule>,
    pub policies: Vec<Statement>,
    pub mcp: Settings,
    pub compaction: compaction::Settings,
    /// Whether what the model changes in the files is kept, to take it back.
    pub snapshots: Option<bool>,
    pub agents: Vec<(String, Entry)>,
    pub commands: Vec<Source>,
    pub instructions: Vec<String>,
    /// Folders of skills, and addresses.
    pub skills: Vec<String>,
    /// The agent of new conversations.
    pub agent: Option<String>,
    pub model: Option<Selection>,
    /// How deep subagents can go. Set by any `experimental` part, even without it.
    pub depth: Option<Option<usize>>,
    /// Set likewise.
    pub flags: Option<Flags>,
    pub every_flag: Option<bool>,
    pub images: Option<Made>,
    pub videos: Option<Made>,
    pub automations: Option<bool>,
    pub timezone: Option<String>,
    pub shell: Option<String>,
    pub search: Option<Choice>,
    pub addresses: Vec<(String, Address)>,
    pub providers: Vec<(String, own::Provider)>,
}

/// Behavior clients adapt to.
#[derive(Default)]
pub struct Flags {
    pub sidebar_multi_select: Option<bool>,
    pub no_project: Option<bool>,
}

/// How images or videos are made, or whether they can be.
#[derive(Deserialize)]
#[serde(untagged)]
pub enum Made {
    Offered(bool),
    With {
        model: Option<Selection>,
        duration: Option<NonZeroU32>,
    },
}

/// An agent as configured. Missing fields keep what the agent had.
#[derive(Deserialize, Default)]
pub struct Entry {
    pub model: Option<Selection>,
    pub request: Option<Request>,
    pub system: Option<String>,
    pub description: Option<String>,
    pub mode: Option<Mode>,
    pub hidden: Option<bool>,
    #[serde(default, deserialize_with = "color")]
    pub color: Option<String>,
    pub steps: Option<NonZeroU32>,
    #[serde(default)]
    pub disabled: Option<bool>,
    #[serde(default, deserialize_with = "listed")]
    pub permissions: Option<Vec<Rule>>,
}

#[derive(Deserialize, Default)]
pub struct Request {
    #[serde(default)]
    pub headers: IndexMap<String, String>,
    #[serde(default)]
    pub body: Map<String, Value>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Subagent,
    Primary,
    All,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Subagent => "subagent",
            Self::Primary => "primary",
            Self::All => "all",
        }
    }
}

/// A model, and how hard it is asked to think.
#[derive(Deserialize, Clone)]
#[serde(try_from = "Written")]
pub struct Selection {
    pub provider: String,
    pub model: String,
    pub variant: Option<String>,
}

impl Selection {
    /// One written as `provider/model#variant`, or whose variant is apart.
    pub fn named(text: &str, variant: Option<String>) -> Option<Self> {
        let mut own: Self = Written::Short(text.to_owned()).try_into().ok()?;
        own.variant = own.variant.or(variant.filter(|own| spelled(own)));
        Some(own)
    }
}

fn spelled(variant: &str) -> bool {
    !variant.is_empty() && !variant.contains('#')
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Written {
    Short(String),
    Full {
        #[serde(rename = "providerID")]
        provider: String,
        model: String,
        variant: Option<String>,
    },
}

impl TryFrom<Written> for Selection {
    type Error = &'static str;
    fn try_from(written: Written) -> Result<Self, Self::Error> {
        let (provider, model, variant) = match written {
            Written::Full {
                provider,
                model,
                variant,
            } => (provider, model, variant),
            Written::Short(text) => {
                let (path, variant) = match text.split_once('#') {
                    Some((path, variant)) => (path, Some(variant.to_owned())),
                    None => (text.as_str(), None),
                };
                let (provider, model) = path.split_once('/').ok_or("model")?;
                (provider.to_owned(), model.to_owned(), variant)
            }
        };
        if provider.is_empty() || provider.contains(['/', '#']) || model.is_empty() {
            return Err("model");
        }
        let provider = match provider.as_str() {
            "azure-cognitive-services" => "azure".into(),
            "google-vertex-anthropic" => "google-vertex".into(),
            _ => provider,
        };
        let variant = variant.filter(|own| spelled(own));
        Ok(Self {
            provider,
            model,
            variant,
        })
    }
}

#[derive(Deserialize)]
struct Listed {
    action: String,
    resource: String,
    effect: Effect,
}

impl From<Listed> for Rule {
    fn from(rule: Listed) -> Self {
        Self {
            action: renamed(&rule.action).into(),
            resource: rule.resource,
            effect: rule.effect,
        }
    }
}

fn listed<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<Vec<Rule>>, D::Error> {
    let rules = Option::<Vec<Listed>>::deserialize(input)?;
    Ok(rules.map(|rules| rules.into_iter().map(Rule::from).collect()))
}

/// A color of another kind, such as a theme's name, does not drop the agent.
fn color<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    let color = Value::deserialize(input)?;
    let exact = |text: &&str| {
        text.len() == 7 && text.starts_with('#') && text[1..].bytes().all(|c| c.is_ascii_hexdigit())
    };
    Ok(color.as_str().filter(exact).map(str::to_owned))
}

/// The media tools lost a prefix after rules could name them.
fn renamed(action: &str) -> &str {
    match action {
        "experimental_image_generate" => "generate_image",
        "experimental_video_generate" => "generate_video",
        action => action,
    }
}

/// An action by its current name.
fn current(action: &str) -> &str {
    match action {
        "write" | "patch" | "apply_patch" => "edit",
        "task" => "subagent",
        "bash" => "shell",
        action => renamed(action),
    }
}

fn rule(action: &str, resource: &str, effect: Effect) -> Rule {
    Rule {
        action: current(action).into(),
        resource: resource.into(),
        effect,
    }
}

fn allowed(enabled: bool) -> Effect {
    if enabled { Effect::Allow } else { Effect::Deny }
}

/// The older form of rules for one action.
#[derive(Deserialize)]
#[serde(untagged)]
enum Older {
    All(Effect),
    Each(IndexMap<String, Effect>),
}

impl Older {
    fn rules(self, action: &str) -> Vec<Rule> {
        match self {
            Self::All(effect) => vec![rule(action, "*", effect)],
            Self::Each(rules) => {
                let rules = rules.into_iter();
                rules
                    .map(|(resource, effect)| rule(action, &resource, effect))
                    .collect()
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OlderRules {
    All(Effect),
    Each(IndexMap<String, Older>),
}

#[derive(Deserialize)]
struct OlderAgent {
    model: Option<String>,
    variant: Option<String>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    prompt: Option<String>,
    #[serde(default)]
    tools: IndexMap<String, bool>,
    disable: Option<bool>,
    description: Option<String>,
    mode: Option<Mode>,
    hidden: Option<bool>,
    #[serde(default)]
    options: Map<String, Value>,
    color: Option<String>,
    steps: Option<NonZeroU32>,
    #[serde(rename = "maxSteps")]
    limit: Option<NonZeroU32>,
    permission: Option<OlderRules>,
    /// Anything else was sent to the provider.
    #[serde(flatten)]
    rest: Map<String, Value>,
}

pub fn legacy_agent(text: &str) -> Option<Entry> {
    let agent = serde_json::from_str::<OlderAgent>(text).ok()?;
    let mut body = agent.options;
    body.extend(agent.rest);
    body.remove("name");
    for (name, value) in [("temperature", agent.temperature), ("top_p", agent.top_p)] {
        if let Some(value) = value {
            body.insert(name.into(), json!(value));
        }
    }
    // A rule replaces the switch of the same tool, in its place.
    let mut rules = IndexMap::new();
    for (tool, enabled) in agent.tools {
        let tool = match tool.as_str() {
            "write" | "patch" => "edit".into(),
            _ => tool,
        };
        rules.insert(tool, Older::All(allowed(enabled)));
    }
    match agent.permission {
        Some(OlderRules::All(effect)) => drop(rules.insert("*".into(), Older::All(effect))),
        Some(OlderRules::Each(own)) => rules.extend(own),
        None => {}
    }
    let rules = rules.into_iter();
    let rules = rules
        .flat_map(|(action, older)| older.rules(&action))
        .collect::<Vec<_>>();
    let color = agent.color.map(|color| {
        if color.starts_with('#') {
            color
        } else {
            "#aaaaaa".into()
        }
    });
    Some(Entry {
        model: agent
            .model
            .and_then(|model| Selection::named(&model, agent.variant)),
        request: (!body.is_empty()).then(|| Request {
            body,
            ..Request::default()
        }),
        system: agent.prompt,
        description: agent.description,
        mode: agent.mode,
        hidden: agent.hidden,
        color,
        steps: agent.steps.or(agent.limit),
        disabled: agent.disable,
        permissions: (!rules.is_empty()).then_some(rules),
    })
}

/// A model with the variant older files wrote beside it.
pub fn joined(model: Option<&str>, variant: Option<&str>) -> Option<String> {
    let (model, variant) = (model?, variant?);
    let apart = !model.contains('#') && !variant.is_empty() && !variant.contains('#');
    apart.then(|| format!("{model}#{variant}"))
}

/// JSON without the comments and last commas these files may have.
pub fn strict(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text.strip_prefix('\u{feff}').unwrap_or(text);
    // Where the last comma went, while only blanks follow it.
    let mut comma = None;
    while let Some(letter) = rest.chars().next() {
        let end = match letter {
            '"' => {
                let mut escaped = false;
                let close = rest[1..].find(|letter| {
                    let ends = letter == '"' && !escaped;
                    escaped = letter == '\\' && !escaped;
                    ends
                });
                close.map_or(rest.len(), |close| close + 2)
            }
            '/' if rest.starts_with("//") => {
                rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
                continue;
            }
            '/' if rest.starts_with("/*") => {
                // One that never ends leaves the file unreadable, as it should.
                let Some(close) = rest[2..].find("*/") else {
                    out.push_str(rest);
                    return out;
                };
                rest = &rest[close + 4..];
                out.push(' ');
                continue;
            }
            letter => letter.len_utf8(),
        };
        if matches!(letter, '}' | ']')
            && let Some(at) = comma
        {
            out.replace_range(at..=at, " ");
        }
        if letter == ',' {
            comma = Some(out.len());
        } else if !letter.is_whitespace() {
            comma = None;
        }
        out.push_str(&rest[..end]);
        rest = &rest[end..];
    }
    out
}

/// Text as it is written inside a JSON string.
fn inside(text: &str) -> String {
    let quoted = Value::from(text).to_string();
    quoted[1..quoted.len() - 1].to_owned()
}

/// Replaces `{name:…}` with what `value` gives for each, unless it gives nothing.
fn replace(text: &str, open: &str, value: impl Fn(&str, &str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(open) {
        let inner = &rest[start + open.len()..];
        let Some(end) = inner.find('}').filter(|end| *end > 0) else {
            out.push_str(&rest[..start + open.len()]);
            rest = inner;
            continue;
        };
        out.push_str(&rest[..start]);
        match value(&inner[..end], &out) {
            Some(value) => out.push_str(&value),
            None => out.push_str(&rest[start..=start + open.len() + end]),
        }
        rest = &inner[end + 1..];
    }
    out + rest
}

/// Fills in `{env:NAME}` and `{file:path}`. What is missing is empty.
fn substitute(text: &str, folder: &Path, home: Option<&Path>) -> String {
    let fill = |escape: bool| {
        let text = replace(text, "{env:", |name, _| {
            let value = std::env::var(name).unwrap_or_default();
            Some(if escape { inside(&value) } else { value })
        });
        replace(&text, "{file:", |path, before| {
            let line = before.rsplit('\n').next().unwrap_or_default();
            if line.trim_start().starts_with("//") {
                return None;
            }
            let path = match (path.strip_prefix("~/"), home) {
                (Some(rest), Some(home)) => home.join(rest),
                _ => folder.join(path),
            };
            let content = fs::read_to_string(path).unwrap_or_default();
            Some(inside(content.trim()))
        })
    };
    let raw = fill(false);
    // Values are only escaped when the file cannot be read otherwise.
    let readable = |text: &str| serde_json::from_str::<serde::de::IgnoredAny>(&strict(text));
    if text.contains("{env:") && readable(&raw).is_err() {
        return fill(true);
    }
    raw
}

/// Reads fields one by one, noting those that cannot be.
struct Reader<'a> {
    skipped: &'a mut Vec<String>,
}

impl Reader<'_> {
    fn value<T: DeserializeOwned>(&mut self, name: &str, raw: &RawValue) -> Option<T> {
        let found = serde_json::from_str(raw.get()).ok();
        if found.is_none() {
            self.skipped.push(name.to_owned());
        }
        found
    }

    fn field<T: DeserializeOwned>(&mut self, fields: &Fields, name: &str) -> Option<T> {
        self.value(name, fields.get(name)?)
    }

    fn list<T: DeserializeOwned>(&mut self, fields: &Fields, name: &str) -> Vec<T> {
        let items = self.field::<Vec<Box<RawValue>>>(fields, name);
        let items = items.into_iter().flatten().enumerate();
        items
            .filter_map(|(index, raw)| self.value(&format!("{name}.{index}"), &raw))
            .collect()
    }

    fn map(&mut self, fields: &Fields, name: &str) -> Vec<(String, String, Box<RawValue>)> {
        let items = self.field::<Fields>(fields, name);
        let items = items.into_iter().flatten();
        items
            .map(|(key, raw)| (format!("{name}.{key}"), key, raw))
            .collect()
    }

    fn permissions(&mut self, fields: &Fields) -> Vec<Rule> {
        let mut rules = Vec::new();
        for (path, action, raw) in self.map(fields, "tools") {
            let enabled = self.value(&path, &raw).map(allowed);
            rules.extend(enabled.map(|effect| rule(&action, "*", effect)));
        }
        if let Some(all) = fields.get("permission").filter(|raw| text(raw)) {
            let effect = self.value("permission", all);
            rules.extend(effect.map(|effect| rule("*", "*", effect)));
        } else {
            for (path, action, raw) in self.map(fields, "permission") {
                if text(&raw) {
                    let effect = self.value(&path, &raw);
                    rules.extend(effect.map(|effect| rule(&action, "*", effect)));
                    continue;
                }
                let each = self.value::<Fields>(&path, &raw);
                for (resource, raw) in each.into_iter().flatten() {
                    let effect = self.value(&path, &raw);
                    rules.extend(effect.map(|effect| rule(&action, &resource, effect)));
                }
            }
        }
        let own = self.list::<Listed>(fields, "permissions").into_iter();
        rules.extend(own.map(Rule::from));
        rules
    }

    fn policies(&mut self, fields: &Fields, experimental: &Fields) -> Vec<Statement> {
        let provider = |id: &str, effect: &str| {
            json!({"action":"provider.use","resource":match id {
                "azure-cognitive-services" => "azure",
                "google-vertex-anthropic" => "google-vertex",
                id => id,
            },"effect":effect})
        };
        let mut found = Vec::new();
        if fields.contains_key("enabled_providers") {
            let before = self.skipped.len();
            let names = self.list::<String>(fields, "enabled_providers");
            // A list whose every name is wrong is a mistake. An empty one closes everything.
            if !names.is_empty() || self.skipped.len() == before {
                found.push(provider("*", "deny"));
                found.extend(names.iter().map(|id| provider(id, "allow")));
            }
        }
        let names = self.list::<String>(fields, "disabled_providers");
        found.extend(names.iter().map(|id| provider(id, "deny")));
        for fields in [experimental, fields] {
            for item in self.list::<Value>(fields, "policies") {
                found.push(json!({"action":item["action"],"resource":item["resource"],"effect":item["effect"]}));
            }
        }
        let found = found.into_iter().filter_map(|item| {
            let statement = Statement::deserialize(&item);
            if statement.is_err() {
                self.skipped.push(format!("policy {item}"));
            }
            statement.ok()
        });
        found.collect()
    }

    fn mcp(&mut self, fields: &Fields, experimental: &Fields) -> Settings {
        let mut settings = Settings::default();
        if let Some(limit) = self.field::<NonZeroU64>(experimental, "mcp_timeout") {
            settings.timeout.catalog = Some(limit.get());
            settings.timeout.execution = Some(limit.get());
        }
        let mut own = Vec::new();
        for (path, name, raw) in self.map(fields, "mcp") {
            let Some(value) = self.value::<Value>(&path, &raw) else {
                continue;
            };
            let direct = matches!(value["type"].as_str(), Some("local" | "remote"));
            if name == "servers" && !direct {
                own = self.value::<Fields>(&path, &raw).into_iter().collect();
            } else if name == "timeout" && !direct {
                match timeouts(&value) {
                    Some(timeout) => settings.timeout = timeout.over(settings.timeout),
                    None => self.skipped.push(path),
                }
            } else if direct || !value["enabled"].is_boolean() {
                self.server(&mut settings, &path, name, value);
            }
        }
        for (name, raw) in own.into_iter().flatten() {
            let path = format!("mcp.servers.{name}");
            if let Some(value) = self.value(&path, &raw) {
                self.server(&mut settings, &path, name, value);
            }
        }
        settings
    }

    fn server(&mut self, settings: &mut Settings, path: &str, name: String, mut value: Value) {
        let mut valid = value.is_object();
        if valid {
            if value["enabled"] == false {
                value["disabled"] = json!(true);
            }
            let given = value["timeout"].take();
            if !given.is_null() {
                let timeout = timeouts(&given);
                valid = timeout.is_some();
                let timeout = timeout.unwrap_or_default();
                value["timeout"] = json!({"startup":timeout.startup,"catalog":timeout.catalog,"execution":timeout.execution});
            } else if let Some(fields) = value.as_object_mut() {
                fields.remove("timeout");
            }
        }
        match Config::deserialize(&value) {
            Ok(config) if valid => drop(settings.servers.insert(name, config)),
            _ => self.skipped.push(path.to_owned()),
        }
    }

    /// Providers in both forms. The new one wins over the older one of the same name.
    fn providers(&mut self, fields: &Fields) -> Vec<(String, own::Provider)> {
        let mut found = IndexMap::new();
        for part in ["provider", "providers"] {
            for (path, id, raw) in self.map(fields, part) {
                let Some(mut value) = self.value::<Value>(&path, &raw) else {
                    continue;
                };
                if part == "provider" {
                    value = own::renewed(value);
                }
                let Ok(mut own) = own::Provider::deserialize(&value) else {
                    self.skipped.push(path);
                    continue;
                };
                if own.identity.is_some() {
                    self.skipped
                        .push(format!("{path} (identities are not supported yet)"));
                    continue;
                }
                if own.discovery.is_some() {
                    let what = "models are not looked for at a gateway yet";
                    self.skipped.push(format!("{path}.discovery ({what})"));
                }
                own.settle(&id);
                for package in own.foreign(&id) {
                    self.skipped
                        .push(format!("{path} ({package} is not supported)"));
                }
                found.insert(id, own);
            }
        }
        found.into_iter().collect()
    }

    /// Only where providers answer and with which key.
    fn addresses(&mut self, fields: &Fields) -> Vec<(String, Address)> {
        let mut found = Vec::new();
        for (part, inside) in [("provider", "options"), ("providers", "settings")] {
            for (path, id, raw) in self.map(fields, part) {
                let own = self.value::<Fields>(&path, &raw).unwrap_or_default();
                let own = self.field::<Value>(&own, inside).unwrap_or_default();
                let text = |name: &str| own[name].as_str().map(str::to_owned);
                let own = Address {
                    base: text("baseURL"),
                    key: text("apiKey"),
                };
                found.push((id, own));
            }
        }
        found
    }

    /// `false`, or who searches.
    fn search(&mut self, fields: &Fields) -> Option<Choice> {
        let own = self.field::<Value>(fields, "websearch")?;
        let named = own.get("provider").unwrap_or(&own);
        let found = Choice::read(named).filter(|_| own == false || own.is_object());
        if found.is_none() {
            self.skipped.push("websearch".into());
        }
        found
    }

    fn compaction(&mut self, fields: &Fields) -> compaction::Settings {
        let Some(own) = self.field::<Fields>(fields, "compaction") else {
            return Default::default();
        };
        for gone in ["tail_turns", "prune"] {
            if own.contains_key(gone) {
                self.skipped.push(format!("compaction.{gone}"));
            }
        }
        let keep = self.field::<Fields>(&own, "keep").unwrap_or_default();
        compaction::Settings {
            auto: self.field(&own, "auto"),
            keep: self
                .field(&keep, "tokens")
                .or_else(|| self.field(&own, "preserve_recent_tokens")),
            buffer: self
                .field::<Buffer>(&own, "buffer")
                .or_else(|| self.field(&own, "reserved")),
        }
    }

    /// A list, or paths and addresses apart in older files.
    fn skills(&mut self, fields: &Fields) -> Vec<String> {
        let apart = fields
            .get("skills")
            .filter(|raw| raw.get().starts_with('{'));
        if apart.is_none() {
            return self.list(fields, "skills");
        }
        let own = self.field::<Fields>(fields, "skills").unwrap_or_default();
        let mut found = self.list(&own, "paths");
        found.extend(self.list::<String>(&own, "urls"));
        found
    }

    fn commands(&mut self, fields: &Fields) -> Vec<Source> {
        let mut found = IndexMap::new();
        for (path, name, raw) in self.map(fields, "command") {
            match legacy(raw.get()) {
                Some(command) => drop(found.insert(name, command)),
                None => self.skipped.push(path),
            }
        }
        for (path, name, raw) in self.map(fields, "commands") {
            if let Some(command) = self.value(&path, &raw) {
                found.insert(name, command);
            }
        }
        let found = found.into_iter();
        found
            .map(|(name, command)| Source::Listed(name, Box::new(command)))
            .collect()
    }

    fn agents(&mut self, fields: &Fields) -> Vec<(String, Entry)> {
        let mut found = IndexMap::new();
        for (part, primary) in [("agent", false), ("mode", true)] {
            for (path, name, raw) in self.map(fields, part) {
                match legacy_agent(raw.get()) {
                    Some(mut entry) => {
                        if primary {
                            entry.mode = Some(Mode::Primary);
                        }
                        found.insert(name, entry);
                    }
                    None => self.skipped.push(path),
                }
            }
        }
        for (path, name, raw) in self.map(fields, "agents") {
            if let Some(entry) = self.value(&path, &raw) {
                found.insert(name, entry);
            }
        }
        found.into_iter().collect()
    }
}

fn text(raw: &RawValue) -> bool {
    raw.get().starts_with('"')
}

/// Limits for each phase, or one number for all of them.
fn timeouts(value: &Value) -> Option<Timeouts> {
    let limit = |value: &Value| value.as_u64().filter(|limit| *limit > 0);
    if let Some(all) = limit(value) {
        return Some(Timeouts {
            startup: Some(all),
            catalog: Some(all),
            execution: Some(all),
        });
    }
    value.as_object()?;
    let phase = |name: &str| match &value[name] {
        Value::Null => Some(None),
        given => limit(given).map(Some),
    };
    Some(Timeouts {
        startup: phase("startup")?,
        catalog: phase("catalog")?,
        execution: phase("execution")?,
    })
}

impl Document {
    /// `None` when the text is not a configuration at all. `skipped` lists what was left out.
    pub fn read(
        source: &str,
        folder: &Path,
        home: Option<&Path>,
        skipped: &mut Vec<String>,
    ) -> Option<Self> {
        let source = strict(&substitute(source, folder, home));
        let mut reader = Reader { skipped };
        let Ok(fields) = serde_json::from_str::<Fields>(&source) else {
            reader.skipped.push("everything".into());
            return None;
        };
        for name in ["references", "reference"] {
            if fields.contains_key(name) {
                reader.skipped.push(name.into());
            }
        }
        let given = reader.field::<Fields>(&fields, "experimental");
        let depth = given
            .as_ref()
            .map(|given| reader.field(given, "subagent_depth"));
        let flags = given.as_ref().map(|given| Flags {
            sidebar_multi_select: reader.field(given, "sidebar_multi_select"),
            no_project: reader.field(given, "no_project"),
        });
        let experimental = given.unwrap_or_default();
        Some(Self {
            permissions: reader.permissions(&fields),
            policies: reader.policies(&fields, &experimental),
            mcp: reader.mcp(&fields, &experimental),
            compaction: reader.compaction(&fields),
            snapshots: match reader.field(&fields, "snapshots") {
                None => reader.field(&fields, "snapshot"),
                own => own,
            },
            agents: reader.agents(&fields),
            commands: reader.commands(&fields),
            instructions: reader.list(&fields, "instructions"),
            skills: reader.skills(&fields),
            agent: reader.field(&fields, "default_agent"),
            model: reader.field(&fields, "model"),
            depth,
            automations: reader.field(&fields, "automations"),
            timezone: reader.field(&fields, "timezone"),
            shell: reader.field(&fields, "shell"),
            search: reader.search(&fields),
            addresses: reader.addresses(&fields),
            providers: reader.providers(&fields),
            flags,
            every_flag: reader.field(&experimental, "all_flags"),
            images: reader.field(&experimental, "image_generate"),
            videos: reader.field(&experimental, "video_generate"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> (Document, Vec<String>) {
        let mut skipped = Vec::new();
        let found = Document::read(text, Path::new("/nowhere"), None, &mut skipped).unwrap();
        (found, skipped)
    }

    fn rules(document: &Document) -> Vec<String> {
        let rules = document.permissions.iter();
        rules
            .map(|rule| format!("{} {} {}", rule.action, rule.resource, rule.effect.name()))
            .collect()
    }

    #[test]
    fn comments_and_last_commas_are_accepted_outside_of_text() {
        let text = "{ // one, }\n \"a\": \"// \\\" , ]\", /* two ,} */ \"b\": [1, 2, /* x */ ], }";
        let value = serde_json::from_str::<Value>(&strict(text)).unwrap();
        assert_eq!(value, json!({"a":"// \" , ]","b":[1,2]}));
        for wrong in ["{\"a\":,}", "{ /* open }", "{,,}", "{\"a\":1} x"] {
            assert!(serde_json::from_str::<Value>(&strict(wrong)).is_err());
        }
    }

    #[test]
    fn rules_keep_the_order_they_are_written_in() {
        let (found, skipped) = read(
            r#"{"tools":{"write":false,"webfetch":"no"},
                "permission":{"bash":{"*":"ask","git *":"allow","git push *":"deny"},"task":"deny"},
                "permissions":[{"action":"read","resource":"*","effect":"allow","note":1},{"action":"read"}]}"#,
        );
        assert_eq!(
            rules(&found),
            [
                "edit * deny",
                "shell * ask",
                "shell git * allow",
                "shell git push * deny",
                "subagent * deny",
                "read * allow"
            ]
        );
        assert_eq!(skipped, ["tools.webfetch", "permissions.1"]);
        assert_eq!(rules(&read(r#"{"permission":"ask"}"#).0), ["* * ask"]);
    }

    #[test]
    fn both_forms_of_servers_and_agents_are_read() {
        let (found, skipped) = read(
            r##"{"mcp":{"old":{"type":"local","command":["a"],"enabled":false,"timeout":5},
                    "off":{"enabled":false},"broken":{"type":"local"},"timeout":{"catalog":9},
                    "servers":{"new":{"type":"local","command":["b"],"codemode":false,"timeout":{"startup":7}}}},
                "experimental":{"mcp_timeout":3,"subagent_depth":1,"video_generate":{"model":"a/b","duration":5},"image_generate":false},
                "agent":{"one":{"prompt":"P","color":"primary","reasoning":"low"}},
                "agents":{"two":{"model":"a/b/c#high","color":"red","permissions":[{"action":"*","resource":"*","effect":"deny"}]},"three":{"steps":0}}}"##,
        );
        assert_eq!(skipped, ["mcp.broken", "agents.three"]);
        assert_eq!(found.depth, Some(Some(1)));
        assert!(matches!(found.images, Some(Made::Offered(false))));
        let Some(Made::With { model, duration }) = found.videos else {
            panic!("expected how videos are made")
        };
        assert_eq!(model.unwrap().model, "b");
        assert_eq!(duration.map(NonZeroU32::get), Some(5));
        let names = found.mcp.servers.keys().collect::<Vec<_>>();
        assert_eq!(names, ["new", "old"]);
        assert!(found.mcp.servers["old"].disabled());
        let timeout = found.mcp.timeout;
        assert_eq!((timeout.catalog, timeout.execution), (Some(9), Some(3)));
        let [(_, one), (_, two)] = &found.agents[..] else {
            panic!("two agents")
        };
        assert_eq!(one.color.as_deref(), Some("#aaaaaa"));
        assert_eq!(one.request.as_ref().unwrap().body["reasoning"], "low");
        let model = two.model.as_ref().unwrap();
        assert_eq!(
            (model.provider.as_str(), model.model.as_str()),
            ("a", "b/c")
        );
        assert!(two.color.is_none());
    }

    #[test]
    fn compaction_takes_both_forms_and_later_files_win() {
        let (older, skipped) = read(
            r#"{"compaction":{"auto":false,"prune":true,"reserved":9,"preserve_recent_tokens":5}}"#,
        );
        assert_eq!(skipped, ["compaction.prune"]);
        let (newer, _) = read(r#"{"compaction":{"buffer":"20%","keep":{"tokens":0}}}"#);
        let both = newer.compaction.over(older.compaction);
        assert_eq!(
            (both.auto, both.keep, both.buffer),
            (Some(false), Some(0), Some(Buffer::Percent(20.0)))
        );
    }

    #[test]
    fn files_are_filled_in_and_escaped() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("agent"), " say \"hi\"\n").unwrap();
        let text = "{\n// {file:agent}\n\"default_agent\":\"{file:agent}\",\"instructions\":[\"{file:none}{env:ARC_NONE}\"]}";
        let found = Document::read(text, folder.path(), None, &mut vec![]).unwrap();
        assert_eq!(found.agent.as_deref(), Some("say \"hi\""));
        assert_eq!(found.instructions, [""]);
    }

    #[test]
    fn provider_lists_become_policies() {
        let count = |text: &str| read(text).0.policies.len();
        assert_eq!(
            count(r#"{"enabled_providers":["a","b"],"disabled_providers":["b"]}"#),
            4
        );
        assert_eq!(count(r#"{"enabled_providers":[]}"#), 1);
        assert_eq!(count(r#"{"enabled_providers":[1]}"#), 0);
        let (found, skipped) = read(
            r#"{"policies":[{"action":"mcp.use","resource":"*","effect":"deny","why":1},{"action":"other","resource":"*","effect":"deny"}]}"#,
        );
        assert_eq!((found.policies.len(), skipped.len()), (1, 1));
    }
}
