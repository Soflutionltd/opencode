//! Searches on the web, through the service the user chose. Behaves as `packages/core/src/websearch.ts`
//! and its tool do.
use super::{
    Failure, Reply, Shared,
    access::Wanted,
    builtin::{Halt, approve},
    failure,
    forms::{self, Outcome},
    interactive::{Call, skipped},
    live,
    policies::Action,
    shell::locked,
    terminal::Scope,
    unavailable,
};
use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    num::NonZeroU16,
    sync::Mutex,
    time::{Duration, SystemTime},
};

mod engines;
pub use engines::{Engine, NEEDS_KEY};

pub const NAME: &str = "websearch";
const NOTHING: &str = "No search results found. Please try a different query.";
/// How long the user can take to choose.
const CHOICE: Duration = Duration::from_secs(60);
/// How long a service is left alone once it refused for its quota.
const QUOTA: Duration = Duration::from_secs(15 * 60);
const LIMITED: Duration = Duration::from_secs(60);

/// Who searches.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice {
    Off,
    /// One at random, kept until it refuses.
    Any,
    One(Engine),
}

impl Choice {
    /// From a configuration or a saved choice. An unknown name counts as none.
    pub fn read(value: &Value) -> Option<Self> {
        match value {
            Value::Bool(false) => Some(Self::Off),
            Value::String(name) if name == "random" => Some(Self::Any),
            Value::String(name) => Engine::named(name).map(Self::One),
            _ => None,
        }
    }
}

/// What searches share while the service runs.
#[derive(Default)]
pub struct Searches {
    /// A port of this computer that stands in for every service, for fixtures.
    port: Option<NonZeroU16>,
    state: Mutex<Known>,
    /// Only one conversation asks at a time.
    asking: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Known {
    /// Those that refused, until when, and what they said.
    resting: BTreeMap<Engine, (SystemTime, Fault)>,
    /// The one each conversation keeps. A search of no conversation is under the empty name.
    kept: BTreeMap<String, Engine>,
}

impl Searches {
    pub fn new(port: Option<NonZeroU16>) -> Self {
        Self {
            port,
            ..Self::default()
        }
    }

    pub fn forget(&self, sid: &str) {
        locked(&self.state).kept.remove(sid);
    }

    /// The one a conversation keeps, or another that is neither resting nor already tried.
    fn draw(&self, sid: &str, known: &[Engine], tried: &[Engine]) -> Option<Engine> {
        let mut state = locked(&self.state);
        let now = SystemTime::now();
        state.resting.retain(|_, (until, _)| *until > now);
        let able = |own: &Engine| {
            known.contains(own) && !tried.contains(own) && !state.resting.contains_key(own)
        };
        if let Some(kept) = state.kept.get(sid).copied().filter(able) {
            return Some(kept);
        }
        let free = known.iter().copied().filter(able).collect::<Vec<_>>();
        let mut byte = [0; 4];
        getrandom::fill(&mut byte).ok()?;
        let index = (u32::from_ne_bytes(byte) as usize).checked_rem(free.len())?;
        state.kept.insert(sid.into(), free[index]);
        Some(free[index])
    }

    fn resting(&self, engine: Engine) -> Option<Fault> {
        let state = locked(&self.state);
        let (until, fault) = state.resting.get(&engine)?;
        (*until > SystemTime::now()).then(|| fault.clone())
    }
}

/// Why a service did not answer.
#[derive(Clone, Debug, PartialEq)]
pub enum Fault {
    Status {
        code: u16,
        /// When it can be asked again.
        after: Option<Duration>,
    },
    /// Its own words.
    Told(String),
    Other,
}

impl Fault {
    /// How long to use another one instead. A refused key stays visible.
    fn rest(&self) -> Option<Duration> {
        match self {
            Self::Told(_) => Some(QUOTA),
            Self::Status { code: 429, after } => Some(after.unwrap_or(LIMITED)),
            Self::Status {
                code: 402 | 432, ..
            } => Some(QUOTA),
            _ => None,
        }
    }

    fn message(&self, query: &str) -> String {
        match self {
            Self::Told(text) => format!("Web search failed: {text}"),
            Self::Status { code: 429, .. } => "Web search rate limited (HTTP 429)".into(),
            Self::Status { code: 401, .. } => "Web search authentication failed (HTTP 401)".into(),
            Self::Status { code, .. } => format!("Web search request failed (HTTP {code})"),
            Self::Other => unable(query),
        }
    }
}

fn unable(query: &str) -> String {
    format!("Unable to search the web for {query}")
}

enum Stop {
    /// Nobody chose yet.
    Unchosen,
    Off,
    Failed(Engine, Fault),
    Storage(Failure),
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Self {
        Self::Storage(failure)
    }
}

#[derive(Debug, PartialEq)]
pub struct Hit {
    pub url: String,
    pub title: Option<String>,
    pub content: Option<String>,
    /// In milliseconds.
    pub published: Option<i64>,
}

/// Those that can be used now.
async fn engines(host: &Shared) -> Result<Vec<Engine>, Failure> {
    let policies = &host.setup.policies;
    let mut found = Vec::new();
    for engine in Engine::ALL {
        let id = engine.id();
        let closed = policies.denies(Action::Search, id) || policies.integration(id, None);
        if !closed && (!engine.needs_key() || host.held(id).await?.is_some()) {
            found.push(engine);
        }
    }
    Ok(found)
}

async fn choice(host: &Shared, known: &[Engine]) -> Result<Option<Choice>, Failure> {
    let usable = |choice: &Choice| match choice {
        Choice::One(engine) => known.contains(engine),
        _ => true,
    };
    if let Some(own) = host.setup.search.filter(usable) {
        return Ok(Some(own));
    }
    let saved = host.read(|db| db.search_choice().map_err(|_| unavailable()));
    let saved = saved.await?;
    let saved = saved.and_then(|text| serde_json::from_str(&text).ok());
    Ok(saved.as_ref().and_then(Choice::read))
}

async fn choose(host: &Shared, choice: &Value) -> Result<(), Failure> {
    let text = choice.to_string();
    let saving = host.persist(move |db| db.choose_search(&text).map_err(|_| unavailable()));
    saving.await
}

/// Whether models can search now.
pub async fn offered(host: &Shared) -> Result<bool, Failure> {
    let known = engines(host).await?;
    Ok(!known.is_empty() && choice(host, &known).await? != Some(Choice::Off))
}

/// The one a search starts with, without choosing at random.
fn first(host: &Shared, choice: Option<Choice>, known: &[Engine]) -> Result<Option<Engine>, Stop> {
    match choice {
        None => Ok(None),
        Some(Choice::Off) => Err(Stop::Off),
        Some(Choice::One(engine)) => Ok(Some(engine).filter(|own| known.contains(own))),
        Some(Choice::Any) => {
            let kept = locked(&host.searches.state).kept.get("").copied();
            let kept = kept.filter(|own| known.contains(own));
            Ok(kept.or_else(|| known.first().copied()))
        }
    }
}

async fn search(
    host: &Shared,
    sid: &str,
    query: &str,
    asked: Option<Engine>,
    told: impl Fn(Engine),
) -> Result<(Engine, Vec<Hit>), Stop> {
    let known = engines(host).await?;
    let chosen = match asked {
        Some(engine) => Some(Choice::One(engine)),
        None => choice(host, &known).await?,
    };
    let any = chosen == Some(Choice::Any);
    let mut engine = first(host, chosen, &known)?.ok_or(Stop::Unchosen)?;
    let searches = &host.searches;
    if any {
        engine = searches.draw(sid, &known, &[]).unwrap_or(engine);
    }
    let mut tried = Vec::new();
    loop {
        told(engine);
        let fault = match searches.resting(engine).filter(|_| any) {
            Some(fault) => fault,
            None => {
                tried.push(engine);
                let key = host.held(engine.id()).await?;
                let fault = match engine.search(searches.port, key.as_ref(), query).await {
                    Ok(hits) => return Ok((engine, hits)),
                    Err(fault) => fault,
                };
                let Some(rest) = fault.rest().filter(|_| any) else {
                    return Err(Stop::Failed(engine, fault));
                };
                let until = SystemTime::now().checked_add(rest);
                if let Some(until) = until {
                    let resting = &mut locked(&searches.state).resting;
                    resting.insert(engine, (until, fault.clone()));
                }
                fault
            }
        };
        engine = match searches.draw(sid, &known, &tried) {
            Some(next) => next,
            None => return Err(Stop::Failed(engine, fault)),
        };
    }
}

pub fn definition() -> Value {
    let year = chrono::Datelike::year(&chrono::Local::now());
    let about = format!(
        "Search the web using the user's selected search integration. Use this for current information beyond knowledge cutoff.\n\nThe current year is {year}. Use this year when searching for recent information or current events."
    );
    json!({"type":"function","function":{"name":NAME,"description":about,"parameters":{
        "type":"object","required":["query"],"additionalProperties":false,"properties":{
            "query":{"type":"string","description":"Websearch query"}}}}})
}

/// The recorded state of a call. An error ends the execution.
pub async fn execute(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Value, Failure> {
    let Some(query) = call.input["query"].as_str() else {
        let reason = "Invalid tool input: \"query\" must be a text";
        return Ok(skipped(&call.input, reason));
    };
    let wanted = Wanted {
        action: NAME,
        resources: &[query.to_owned()],
        save: &["*".to_owned()],
        metadata: &json!({"query":query}),
    };
    match approve(host, sid, mid, call, &wanted).await {
        Ok(()) => {}
        Err(Halt::Refused(reason)) => return Ok(skipped(&call.input, &reason)),
        Err(Halt::Ended(failure)) => return Err(failure),
    }
    let told = |engine: Engine| {
        live::progress(&host.feed, sid, call, &json!({"provider":engine.id()}));
    };
    let mut found = search(host, sid, query, None, told).await;
    if matches!(found, Err(Stop::Unchosen)) {
        let asked = tokio::time::timeout(CHOICE, ask(host, sid)).await;
        found = match asked {
            Ok(Ok(engine)) => search(host, sid, query, engine, told).await,
            Ok(Err(Declined::Off)) => Err(Stop::Off),
            Ok(Err(Declined::Unknown)) => Err(Stop::Unchosen),
            Ok(Err(Declined::Closed)) | Err(_) => {
                return Ok(skipped(&call.input, &unable(query)));
            }
            Ok(Err(Declined::Storage(failure))) => return Err(failure),
        };
    }
    let (engine, hits) = match found {
        Ok(found) => found,
        Err(Stop::Unchosen) => {
            let reason = "No web search provider is configured. Connect a provider or set a search API key (https://opencode.ai/docs/websearch).";
            return Ok(skipped(&call.input, reason));
        }
        Err(Stop::Off) => {
            let reason =
                "Web search is disabled. Set websearch.provider or choose a provider to enable it.";
            return Ok(skipped(&call.input, reason));
        }
        Err(Stop::Failed(engine, fault)) => {
            let mut state = skipped(&call.input, &fault.message(query));
            state["metadata"] = json!({"provider":engine.id()});
            return Ok(state);
        }
        Err(Stop::Storage(failure)) => return Err(failure),
    };
    Ok(
        json!({"status":"completed","input":call.input,"metadata":{"provider":engine.id()},
        "content":[{"type":"text","text":shown(&hits)}]}),
    )
}

fn shown(hits: &[Hit]) -> String {
    if hits.is_empty() {
        return NOTHING.into();
    }
    let hits = hits.iter().map(|hit| {
        let title = hit.title.as_deref().unwrap_or(&hit.url);
        let day = hit
            .published
            .and_then(chrono::DateTime::from_timestamp_millis);
        let day = day.map(|day| day.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
        let day = day.map(|day| format!("\nPublished: {day}"));
        let text = hit.content.as_deref().filter(|text| !text.is_empty());
        let text = text.map(|text| format!("\n\n{text}"));
        let (day, text) = (day.unwrap_or_default(), text.unwrap_or_default());
        format!("## [{title}]({}){day}{text}", hit.url)
    });
    hits.collect::<Vec<_>>().join("\n\n")
}

/// Why asking the user gave nobody to search with.
enum Declined {
    Closed,
    Off,
    Unknown,
    Storage(Failure),
}

impl From<Failure> for Declined {
    fn from(failure: Failure) -> Self {
        Self::Storage(failure)
    }
}

/// Lets the user allow searches the first time. `None` searches with what was saved.
async fn ask(host: &Shared, sid: &str) -> Result<Option<Engine>, Declined> {
    let _alone = host.searches.asking.lock().await;
    let known = engines(host).await?;
    match first(host, choice(host, &known).await?, &known) {
        Ok(None) => {}
        Ok(Some(_)) => return Ok(None),
        Err(_) => return Err(Declined::Off),
    }
    if known.is_empty() {
        return Err(Declined::Unknown);
    }
    let names = known.iter().map(|own| own.name()).collect::<Vec<_>>();
    let options = json!([
        {"value":"allow","label":format!("Allow search via {}", names.join(", "))},
        {"value":"choose","label":"Choose another provider"},
        {"value":"disable","label":"Disable web search"}]);
    let about = "Allow ArcCode to search the web for up-to-date information?";
    let answer = form(host, sid, "Web Search", ("choice", about), options).await?;
    let picked = match answer.as_str() {
        "disable" => {
            choose(host, &json!(false)).await?;
            return Err(Declined::Off);
        }
        "choose" => {
            let options = known.iter();
            let options = options.map(|own| json!({"value":own.id(),"label":own.name()}));
            let options = options.collect::<Vec<_>>().into();
            let title = "Choose a web search provider";
            let about = "Choose a provider for web search.";
            form(host, sid, title, ("provider", about), options).await?
        }
        _ => {
            choose(host, &json!("random")).await?;
            return Ok(None);
        }
    };
    let engine = known.into_iter().find(|own| own.id() == picked);
    let engine = engine.ok_or(Declined::Unknown)?;
    choose(host, &json!(engine.id())).await?;
    Ok(Some(engine))
}

/// The answer to one question among choices.
async fn form(
    host: &Shared,
    sid: &str,
    title: &str,
    (key, about): (&str, &str),
    options: Value,
) -> Result<String, Declined> {
    let fields = [
        json!({"key":key,"description":about,"type":"string","required":true,"custom":false,"options":options}),
    ];
    let kind = json!({"kind":"websearch.provider"});
    let asked = host.forms.ask(forms::fresh()?, sid, title, &kind, &fields);
    match asked.await.map_err(|_| unavailable())? {
        Outcome::Answered(answer) => {
            let own = answer.get(key).and_then(Value::as_str);
            Ok(own.ok_or(Declined::Closed)?.to_owned())
        }
        Outcome::Cancelled(_) => Err(Declined::Closed),
    }
}

pub async fn providers(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    let known = engines(&host).await?.into_iter();
    let data = known.map(|own| json!({"id":own.id(),"name":own.name()}));
    let data = data.collect::<Vec<_>>();
    Ok(Json(json!({"location":host.location(),"data":data})))
}

#[derive(Deserialize)]
pub struct Asked {
    query: String,
    #[serde(rename = "providerID")]
    provider: Option<String>,
}

pub async fn query(
    State(host): State<Shared>,
    Query(scope): Query<Scope>,
    Json(asked): Json<Asked>,
) -> Reply {
    let host = scope.select(&host).await?;
    let refused = |kind: &str, message: &str, field: bool| {
        let mut own = failure(StatusCode::BAD_REQUEST, "InvalidRequestError", message);
        own.1["kind"] = kind.into();
        if field {
            own.1["field"] = "providerID".into();
        }
        own
    };
    let engine = match asked.provider.filter(|own| !own.is_empty()) {
        None => None,
        Some(id) => {
            let known = engines(&host).await?;
            let own = known.into_iter().find(|own| own.id() == id);
            let message = format!("Web search provider not found: {id}");
            Some(own.ok_or_else(|| refused("websearch_provider_not_found", &message, true))?)
        }
    };
    let found = search(&host, "", &asked.query, engine, |_| {}).await;
    let (engine, hits) = found.map_err(|stop| match stop {
        Stop::Unchosen => refused(
            "websearch_provider_required",
            "Web search provider is required",
            true,
        ),
        Stop::Off => refused("websearch_disabled", "Web search is disabled", false),
        Stop::Failed(engine, _) => {
            let message = format!("Web search request failed: {}", engine.id());
            let code = StatusCode::SERVICE_UNAVAILABLE;
            let mut own = failure(code, "ServiceUnavailableError", &message);
            own.1["service"] = engine.id().into();
            own
        }
        Stop::Storage(failure) => failure,
    })?;
    let hits = hits.into_iter().map(|hit| {
        let mut own = json!({"url":hit.url,"time":{}});
        for (name, text) in [("title", hit.title), ("content", hit.content)] {
            if let Some(text) = text {
                own[name] = text.into();
            }
        }
        if let Some(at) = hit.published {
            own["time"]["published"] = at.into();
        }
        own
    });
    let hits = hits.collect::<Vec<_>>();
    Ok(Json(
        json!({"location":host.location(),"data":{"providerID":engine.id(),"results":hits}}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_is_a_name_any_or_off() {
        assert_eq!(Choice::read(&json!(false)), Some(Choice::Off));
        assert_eq!(Choice::read(&json!("random")), Some(Choice::Any));
        assert_eq!(Choice::read(&json!("exa")), Some(Choice::One(Engine::Exa)));
        assert_eq!(Choice::read(&json!("gone")), None);
        assert_eq!(Choice::read(&json!(true)), None);
    }

    #[test]
    fn a_conversation_keeps_its_service_until_it_refuses() {
        let searches = Searches::default();
        let known = [Engine::Exa, Engine::Tavily];
        let first = searches.draw("ses", &known, &[]).unwrap();
        for _ in 0..20 {
            assert_eq!(searches.draw("ses", &known, &[]), Some(first));
        }
        let second = searches.draw("ses", &known, &[first]).unwrap();
        assert_ne!(second, first);
        assert_eq!(searches.draw("ses", &known, &[]), Some(second));
        let until = SystemTime::now() + QUOTA;
        let own = (until, Fault::Told("used up".into()));
        locked(&searches.state).resting.insert(second, own);
        assert_eq!(searches.draw("ses", &known, &[]), Some(first));
        assert_eq!(searches.draw("ses", &known, &[first]), None);
    }

    #[test]
    fn results_are_shown_with_their_day() {
        let hit = Hit {
            url: "https://a.b".into(),
            title: None,
            content: Some("text".into()),
            published: Some(1_700_000_000_000),
        };
        assert_eq!(
            shown(&[hit]),
            "## [https://a.b](https://a.b)\nPublished: 2023-11-14T22:13:20.000Z\n\ntext"
        );
        assert_eq!(shown(&[]), NOTHING);
    }
}
