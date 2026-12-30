//! What Claude Code offers the account it is signed in to.
use super::{
    Claude, ID, keep,
    process::{Options, Origin, Process, Ready, System},
};
use crate::{Shared, desktop, generate::Endpoint};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, PoisonError, atomic::Ordering},
    time::Duration,
};

/// Settings that replace the account of the program.
const LOGINS: [&str; 5] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_CUSTOM_HEADERS",
    "CLAUDE_CODE_OAUTH_TOKEN",
];
/// Older versions take what the user wrote for commands of their own.
const OLDEST: [u32; 3] = [2, 1, 248];
/// Older versions do not tell how much a model reads.
const MEASURES: [u32; 3] = [2, 1, 257];
const LIMIT: Duration = Duration::from_secs(30);
const UNKNOWN: u32 = 1_000_000;

/// Asks for Claude Code at launch.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    /// The program to run instead of the one that is installed.
    pub(super) executable: Option<PathBuf>,
    /// Its own settings, such as another folder.
    #[serde(default)]
    pub(super) env: BTreeMap<String, String>,
}

impl Launch {
    pub fn valid(&self) -> bool {
        let own = |name: &String| name.starts_with("CLAUDE_") || name.starts_with("ANTHROPIC_");
        self.env.keys().all(own)
            && self
                .executable
                .as_ref()
                .is_none_or(|file| file.is_absolute())
    }

    fn set(&self, name: &str) -> bool {
        self.env.contains_key(name) || std::env::var_os(name).is_some()
    }
}

/// As the main server keeps it.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Saved {
    /// The provider whose prices apply. A subscription has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    price_source: Option<String>,
    models: Vec<Model>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
struct Model {
    id: String,
    name: String,
    #[serde(default)]
    efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context_window: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolved_model: Option<String>,
    /// No longer offered, but conversations may use it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hidden: Option<bool>,
}

#[derive(Default)]
pub struct Listed {
    saved: Saved,
    pub models: Vec<Arc<Endpoint>>,
}

const FAMILIES: [&str; 5] = ["Opus", "Sonnet", "Haiku", "Fable", "Mythos"];

/// The family a name starts with, whatever its case.
fn family(name: &str) -> Option<&'static str> {
    let name = name.to_lowercase();
    let mut known = FAMILIES.into_iter();
    known.find(|family| {
        let rest = name.strip_prefix(&family.to_lowercase());
        rest.is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
    })
}

impl Model {
    fn endpoint(&self, cost: Vec<Value>) -> Endpoint {
        let id = self.resolved_model.as_deref().unwrap_or(&self.id);
        // `us.anthropic.claude-3-opus` names its family after the version.
        let bare = id.rsplit_once("claude-").map_or(id, |(_, name)| name);
        let bare = bare.trim_start_matches(|c: char| c.is_ascii_digit() || c == '-');
        let own = family(bare).or_else(|| family(&self.id));
        // Its list says "Opus 5.5" where other providers say "Claude Opus 5.5".
        let named = FAMILIES.iter().any(|own| {
            let rest = self.name.strip_prefix(own);
            rest.is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
        });
        let name = if named {
            format!("Claude {}", self.name)
        } else {
            self.name.clone()
        };
        let catalog = desktop::Catalog::claude(
            name,
            own.map(|own| format!("claude-{}", own.to_lowercase())),
            self.hidden == Some(true),
            self.context_window
                .unwrap_or(UNKNOWN)
                .min(crate::catalog::CLAUDE),
            cost,
        );
        Endpoint::claude(ID, &self.id, &self.efforts, catalog)
    }
}

impl Listed {
    pub fn open(saved: Option<&str>) -> Self {
        let saved = saved.and_then(|text| serde_json::from_str::<Saved>(text).ok());
        Self::new(saved.unwrap_or_default(), |_| vec![])
    }

    fn new(saved: Saved, cost: impl Fn(&Model) -> Vec<Value>) -> Self {
        let hidden = |model: &&Model| model.hidden == Some(true);
        let shown = saved.models.iter().filter(|model| !hidden(model));
        let models = shown.chain(saved.models.iter().filter(hidden));
        let models = models.map(|model| Arc::new(model.endpoint(cost(model))));
        Self {
            models: models.collect(),
            saved,
        }
    }
}

/// The new list. Conversations and settings may name any model that was ever listed, so none is
/// dropped, and one that is listed under another name keeps the one it was offered under.
fn merge(listed: &Value, windows: &BTreeMap<String, u32>, saved: &[Model]) -> Vec<Model> {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let listed = listed.as_array().into_iter().flatten();
    // "default" is whatever the program prefers that day.
    let listed = listed.filter(|model| model["value"] != "default");
    let listed = listed.filter_map(|model| {
        let id = text(&model["value"])?;
        Some(Model {
            name: text(&model["displayName"]).unwrap_or_else(|| id.clone()),
            efforts: model["supportedEffortLevels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(text)
                .collect(),
            context_window: windows.get(&id).copied(),
            resolved_model: text(&model["resolvedModel"]),
            hidden: None,
            id,
        })
    });
    let listed = listed.collect::<Vec<_>>();
    let mut result = Vec::<Model>::new();
    let mut put = |model: Model| match result.iter_mut().find(|own| own.id == model.id) {
        Some(own) => *own = model,
        None => result.push(model),
    };
    for model in &listed {
        let own = saved.iter().find(|old| old.id == model.id);
        let shown = own.is_some_and(|own| own.hidden != Some(true));
        let offered = saved.iter().find(|old| {
            !shown
                && old.hidden != Some(true)
                && old.resolved_model.is_some()
                && old.resolved_model == model.resolved_model
                // A name that is still listed moved to another version.
                && !listed.iter().any(|other| other.id == old.id)
        });
        let known = offered.or(own).and_then(|old| old.context_window);
        let mut entry = model.clone();
        entry.context_window = model.context_window.or(known);
        if let Some(offered) = offered {
            put(Model {
                id: offered.id.clone(),
                ..entry.clone()
            });
            entry.hidden = Some(true);
        }
        put(entry);
    }
    for old in saved {
        if !result.iter().any(|model| model.id == old.id) {
            result.push(Model {
                hidden: Some(true),
                ..old.clone()
            });
        }
    }
    result
}

fn least(version: &str, least: [u32; 3]) -> bool {
    let number = version.split(['-', '+']).next().unwrap_or_default();
    let mut parts = number
        .split('.')
        .map(|part| part.parse().unwrap_or_default());
    let own: [u32; 3] = std::array::from_fn(|_| parts.next().unwrap_or_default());
    own >= least
}

/// Why this version cannot be used.
pub fn outdated(ready: &Ready) -> Option<String> {
    let text = match ready.version.as_deref() {
        Some(version) if least(version, OLDEST) => return None,
        Some(version) => format!(
            "Claude Code {version} is too old; {}.{}.{} or later is required.",
            OLDEST[0], OLDEST[1], OLDEST[2]
        ),
        None => {
            "Claude Code did not report its version, so compatibility could not be checked.".into()
        }
    };
    Some(format!("{text} Run `claude update`."))
}

impl Claude {
    // A cold start can report missing credentials. Only retry initialization, before any
    // user message or tool result has been sent, with the exact same account and origin.
    pub(super) async fn initialize(
        &self,
        options: &Options<'_>,
        system: &System,
    ) -> Result<(Process, Ready), String> {
        let mut delays = [250, 1000].into_iter();
        loop {
            let mut process = Process::start(options)?;
            let ready = process.ready(system, "ArcCode").await?;
            if self.signed_out(&ready).is_none() || outdated(&ready).is_some() {
                return Ok((process, ready));
            }
            let Some(delay) = delays.next() else {
                return Ok((process, ready));
            };
            process.stop().await;
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
    }

    /// Why its account cannot be used.
    pub(super) fn signed_out(&self, ready: &Ready) -> Option<String> {
        let account = &ready.account;
        let known = account["tokenSource"].as_str() != Some("none");
        if known || !account["apiKeySource"].is_null() {
            return None;
        }
        let command = match self.folder() {
            Some(folder) => format!("CLAUDE_CONFIG_DIR=\"{folder}\" claude auth login"),
            None => "claude auth login".into(),
        };
        Some(format!(
            "Claude Code is not logged in. Run `{command}` in a terminal."
        ))
    }

    fn prices(&self, account: &Value) -> Option<String> {
        // Another address can bill anything.
        if self.launch.set("ANTHROPIC_BASE_URL") {
            return None;
        }
        let source = match account["apiProvider"].as_str()? {
            "firstParty" if account["apiKeySource"].is_null() => return None,
            "firstParty" | "anthropicAws" | "anthropicGoogleCloud" | "mantle" => "anthropic",
            "bedrock" => "amazon-bedrock",
            "vertex" => "google-vertex",
            "foundry" => "azure",
            _ => return None,
        };
        Some(source.into())
    }

    /// Asks the program who is signed in, and for its models with how much each one reads. No model
    /// is called.
    pub async fn refresh(&self, host: &Shared) {
        let _turn = self.checking.lock().await;
        let problem = match tokio::time::timeout(LIMIT, self.probe()).await {
            Ok(Ok((ready, windows))) => {
                let problem = outdated(&ready).or_else(|| self.signed_out(&ready));
                self.adopt(host, &ready, &windows).await;
                problem
            }
            Ok(Err(problem)) => Some(problem),
            Err(_) => Some("Claude Code did not start within 30 seconds".into()),
        };
        self.report(problem);
    }

    /// The same beside everything else, unless the service stops.
    pub fn check(self: &Arc<Self>, host: &Shared) {
        let (own, shared) = (self.clone(), host.clone());
        host.accounts.spawn(async move {
            let mut stop = shared.feed.stop.subscribe();
            tokio::select! {
                _ = stop.wait_for(|stop| *stop) => {}
                () = own.refresh(&shared) => {}
            }
        });
    }

    /// Without a list there is nothing to choose, so the first message could never be sent.
    pub async fn begin(self: &Arc<Self>, host: &Shared) {
        // A login can recover outside the app. Recheck only while an error is visible.
        let mut problem = self.problem.subscribe();
        let mut stop = host.feed.stop.subscribe();
        let (own, shared) = (self.clone(), host.clone());
        host.accounts.spawn(async move {
            let recover = async {
                let mut delay = 3;
                loop {
                    if problem.borrow_and_update().is_none() {
                        delay = 3;
                        if problem.changed().await.is_err() {
                            return;
                        }
                        continue;
                    }
                    tokio::select! {
                        _ = problem.changed() => continue,
                        () = tokio::time::sleep(Duration::from_secs(delay)) => {}
                    }
                    if matches!(super::sessions::connected(&shared).await, Ok(true)) {
                        own.refresh(&shared).await;
                    }
                    delay = (delay * 4).min(300);
                }
            };
            tokio::select! {
                _ = stop.wait_for(|stop| *stop) => {}
                () = recover => {}
            }
        });
        if self.models().is_empty() && super::sessions::connected(host).await.unwrap_or(false) {
            self.check(host);
        }
    }

    /// Asks once how much the models read that were never measured.
    pub(super) fn measure(self: &Arc<Self>, host: &Shared) {
        if self.unmeasured() && !self.measured.swap(true, Ordering::Relaxed) {
            self.check(host);
        }
    }

    /// What is left of the plan of the account, unless something else than that account is used.
    /// The program asks Anthropic: nothing goes to a model.
    pub async fn usage(&self) -> Option<Value> {
        if LOGINS.iter().any(|name| self.launch.set(name)) {
            return None;
        }
        let asked = tokio::time::timeout(Duration::from_secs(20), async {
            let (mut process, ready) = self.start().await?;
            let told = process.control(json!({"subtype":"get_usage"})).await;
            process.stop().await;
            told.map(|told| (ready.account, told))
        });
        let (account, told) = asked.await.ok()?.ok()?;
        let plan = account["apiProvider"] == "firstParty"
            && account["apiKeySource"].as_str().is_none_or(str::is_empty)
            && account["tokenSource"] != "none";
        plan.then_some(told)
    }

    async fn start(&self) -> Result<(Process, Ready), String> {
        let executable = self.executable()?;
        let system = System::After(String::new());
        let options = Options {
            executable: &executable,
            env: &self.launch.env,
            directory: &std::env::temp_dir(),
            model: "default",
            effort: None,
            tools: &[],
            kept: false,
            origin: Origin::New,
        };
        self.initialize(&options, &system).await
    }

    async fn probe(&self) -> Result<(Ready, BTreeMap<String, u32>), String> {
        let (mut process, ready) = self.start().await?;
        let mut windows = BTreeMap::new();
        let version = ready.version.as_deref();
        if version.is_some_and(|version| least(version, MEASURES)) {
            let listed = ready.models.as_array().into_iter().flatten();
            let ids = listed.filter_map(|model| model["value"].as_str());
            for id in ids.filter(|id| *id != "default") {
                let set = json!({"subtype":"set_model","model":id});
                if process.control(set).await.is_err() {
                    continue;
                }
                let ask = json!({"subtype":"get_context_usage","detail":"summary"});
                let window = process.control(ask).await.ok();
                let window = window.and_then(|usage| usage["rawMaxTokens"].as_u64());
                if let Some(window) = window.filter(|size| (1..=u32::MAX.into()).contains(size)) {
                    windows.insert(id.to_owned(), window as u32);
                }
            }
        }
        process.stop().await;
        Ok((ready, windows))
    }

    /// Lists what a run of the program just said it offers.
    pub(super) async fn adopt(
        &self,
        host: &Shared,
        ready: &Ready,
        windows: &BTreeMap<String, u32>,
    ) {
        let prices = self.prices(&ready.account);
        let catalog = host.models.catalog.current();
        let changed = {
            let mut own = self.listed.write().unwrap_or_else(PoisonError::into_inner);
            let saved = Saved {
                price_source: prices,
                models: merge(&ready.models, windows, &own.saved.models),
            };
            let changed = saved != own.saved;
            if changed {
                let source = saved.price_source.clone();
                *own = Listed::new(saved.clone(), |model| {
                    let id = model.resolved_model.as_deref().unwrap_or(&model.id);
                    let id = id.trim_end_matches("[1m]");
                    let same = |entry: &&Arc<Endpoint>| {
                        Some(&entry.provider) == source.as_ref() && entry.id == id
                    };
                    let found = catalog.models.iter().find(same);
                    let found = found.and_then(|entry| entry.catalog.as_ref());
                    found.map(|own| own.cost.clone()).unwrap_or_default()
                });
            }
            changed.then_some(saved)
        };
        let Some(saved) = changed else {
            return;
        };
        if let Ok(text) = serde_json::to_string(&saved) {
            // It is only asked again when this is lost.
            let _ = keep(host, arccode_server::claude::models(), text).await;
        }
        self.tell(&["provider.updated", "model.updated"]);
    }

    /// Whether some model it offers was never measured.
    pub(super) fn unmeasured(&self) -> bool {
        let own = self.listed.read().unwrap_or_else(PoisonError::into_inner);
        let mut models = own.saved.models.iter();
        models.any(|model| model.hidden != Some(true) && model.context_window.is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, resolved: &str, hidden: bool) -> Model {
        Model {
            id: id.into(),
            name: id.into(),
            efforts: vec![],
            context_window: Some(5),
            resolved_model: Some(resolved.into()),
            hidden: hidden.then_some(true),
        }
    }

    #[test]
    fn a_model_keeps_the_name_it_was_offered_under() {
        let listed = json!([
            {"value":"default","displayName":"Default"},
            {"value":"opus","displayName":"Opus 6","resolvedModel":"claude-opus-6"},
            {"value":"claude-fable-5","displayName":"Fable 5","resolvedModel":"claude-fable-5"}
        ]);
        let saved = [
            model("opus", "claude-opus-5", false),
            model("fable", "claude-fable-5", false),
            model("old", "claude-old", false),
        ];
        let windows = BTreeMap::from([("opus".to_owned(), 9)]);
        let merged = merge(&listed, &windows, &saved);
        let shown = merged.iter().map(|model| {
            (
                model.id.as_str(),
                model.context_window,
                model.hidden.is_some(),
            )
        });
        assert_eq!(
            shown.collect::<Vec<_>>(),
            [
                ("opus", Some(9), false),
                ("fable", Some(5), false),
                ("claude-fable-5", Some(5), true),
                ("old", Some(5), true)
            ]
        );
    }

    #[test]
    fn families_are_found_in_every_kind_of_name() {
        assert_eq!(family("opus-5-6"), Some("Opus"));
        assert_eq!(family("opusculum"), None);
        assert!(least("2.1.248", OLDEST) && least("3.0.0-beta", OLDEST));
        assert!(!least("2.1.99", OLDEST));
    }
}
