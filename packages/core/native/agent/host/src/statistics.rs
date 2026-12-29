//! Anonymous statistics that help improve ArcCode, only once the user said yes. One report for each
//! day ArcCode was used, sent the day after: versions, public names of models and extensions, counts,
//! durations as ranges, and failures by category. Never a conversation, a file, a key, an account or
//! a name the user gave. The user can read every report, and erase them here and at the service.
use super::{Failure, Reply, Shared, claude, failure, library::figures, nearby, unavailable};
use arccode_server::daily::Seen;
use axum::{Json, extract::State, http::StatusCode};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use jiff::{Timestamp, ToSpan, civil::Date, tz::TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Mutex, Weak},
    time::Duration,
};

/// Another can be written in the file, as fixtures do.
const ADDRESS: &str = "https://arccode-stats.soflution.com";
const EVERY: Duration = Duration::from_secs(3600);
/// What the start of the service comes before.
const PAUSE: Duration = Duration::from_secs(5);
/// Days without a connection that are still sent.
const MISSED: i64 = 7;
/// Days the user can read again.
const KEPT: usize = 90;
/// Ends of the ranges, in milliseconds. The last range has none.
const WAITS: [i64; 8] = [1_000, 2_000, 3_000, 5_000, 8_000, 13_000, 21_000, 34_000];
const LASTS: [i64; 8] = [
    5_000, 10_000, 20_000, 40_000, 80_000, 160_000, 320_000, 640_000,
];
const OTHER: &str = "other";

#[derive(Clone, Serialize, Deserialize)]
struct Sent {
    day: Date,
    /// When, in milliseconds.
    at: i64,
    report: Value,
}

#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    /// What the user answered.
    on: Option<bool>,
    /// A random name for this computer, which also proves that a report may be erased by it.
    id: String,
    /// When the user said yes. Nothing before it is counted.
    since: i64,
    /// The last day that was looked at.
    #[serde(default)]
    through: Option<Date>,
    /// The usual one is not written: it can move with a new version.
    #[serde(default = "usual", skip_serializing_if = "is_usual")]
    address: String,
    /// The version of ArcCode on each day, and what failed: by provider, then by category.
    #[serde(default)]
    versions: BTreeMap<Date, String>,
    #[serde(default)]
    failures: BTreeMap<Date, BTreeMap<String, BTreeMap<String, u64>>>,
    #[serde(default)]
    sent: Vec<Sent>,
}

fn usual() -> String {
    ADDRESS.to_owned()
}

fn is_usual(address: &String) -> bool {
    address == ADDRESS
}

pub struct Statistics {
    file: PathBuf,
    kept: Mutex<Option<Kept>>,
    /// Told when the user says yes.
    changed: tokio::sync::Notify,
    /// Held while something is sent or erased.
    turn: tokio::sync::Mutex<()>,
}

fn name() -> Result<String, Failure> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| unavailable())?;
    Ok(BASE64.encode(bytes))
}

fn now() -> i64 {
    Timestamp::now().as_millisecond()
}

fn today() -> Date {
    Timestamp::now()
        .to_zoned_datetime(TimeZone::system())
        .date()
}

impl Statistics {
    pub fn new(folder: &Path) -> Self {
        Self {
            file: folder.join("statistics.json"),
            kept: Mutex::default(),
            changed: tokio::sync::Notify::new(),
            turn: tokio::sync::Mutex::default(),
        }
    }

    /// Reads, and saves what `change` answers yes to.
    fn change<T>(&self, change: impl FnOnce(&mut Kept) -> (T, bool)) -> Result<T, Failure> {
        let mut own = super::locked(&self.kept);
        let mut kept = match own.clone() {
            Some(kept) => kept,
            None => match std::fs::read(&self.file) {
                Ok(text) => serde_json::from_slice(&text).map_err(|_| unavailable())?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => Kept {
                    on: None,
                    id: name()?,
                    since: 0,
                    through: None,
                    address: usual(),
                    versions: BTreeMap::new(),
                    failures: BTreeMap::new(),
                    sent: vec![],
                },
                Err(_) => return Err(unavailable()),
            },
        };
        let (answer, save) = change(&mut kept);
        if save {
            let text = serde_json::to_string(&kept).map_err(|_| unavailable())?;
            super::service::replace(&self.file, &text).map_err(|_| unavailable())?;
        }
        *own = Some(kept);
        Ok(answer)
    }

    /// Counts work that failed, by a category of this program.
    pub fn failed(&self, provider: &str, category: &str) {
        let noted = self.change(|kept| {
            let on = kept.on == Some(true);
            if on {
                let day = kept.failures.entry(today()).or_default();
                let own = day.entry(provider.to_owned()).or_default();
                *own.entry(category.to_owned()).or_default() += 1;
            }
            ((), on)
        });
        if noted.is_err() {
            eprintln!("ArcCode could not count a failure");
        }
    }
}

#[derive(Default)]
struct Used {
    replies: u64,
    calls: u64,
    waits: [u64; WAITS.len() + 1],
    lasts: [u64; LASTS.len() + 1],
}

fn range(ends: &[i64], own: i64) -> usize {
    ends.partition_point(|end| *end <= own)
}

/// The names the public catalog has for a model. Any other could be one the user gave.
pub fn public(host: &Shared, provider: &str, model: &str) -> (String, String) {
    if nearby::named(provider).is_some() {
        return ("local".into(), OTHER.into());
    }
    let catalog = host.models.catalog.current();
    if let Some(claude) = &host.models.claude
        && provider == claude::ID
    {
        // Its program says "opus" for the newest one, and has its name beside.
        let models = claude.models();
        let own = models.iter().find(|own| own.id == model);
        let own = own.and_then(|own| own.catalog.as_ref()?.title());
        let own = own.map(|own| own.to_lowercase().replace([' ', '.'], "-"));
        let own = own.map(|own| format!("claude-{}", own.trim_start_matches("claude-")));
        return public(host, "anthropic", own.as_deref().unwrap_or(model));
    }
    if !catalog.providers.contains_key(provider) {
        return (OTHER.into(), OTHER.into());
    }
    let mut models = catalog.models.iter();
    let known = models.any(|own| own.provider == provider && own.id == model);
    let model = if known { model } else { OTHER };
    (provider.to_owned(), model.to_owned())
}

fn system() -> String {
    let file = "/System/Library/CoreServices/SystemVersion.plist";
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let version = text.split_once("<key>ProductVersion</key>");
    let version = version.and_then(|(_, own)| own.split_once("<string>")?.1.split_once('<'));
    match version {
        Some((version, _)) => format!("macOS {version}"),
        None => std::env::consts::OS.to_owned(),
    }
}

/// The report of a day, unless ArcCode was not used.
async fn report(host: &Shared, kept: &Kept, day: Date) -> Result<Option<Value>, Failure> {
    let zone = TimeZone::system();
    let start = |day: Date| {
        day.to_zoned_datetime(zone.clone())
            .map(|own| own.timestamp())
    };
    let from = start(day).map_err(|_| unavailable())?;
    let to = day.tomorrow().and_then(start).map_err(|_| unavailable())?;
    let since = Timestamp::from_millisecond(kept.since).map_err(|_| unavailable())?;
    let from = from.max(since);
    if from >= to {
        return Ok(None);
    }
    let mut models = BTreeMap::<(String, String), Used>::new();
    let mut ended = BTreeMap::from([("succeeded", 0_u64), ("failed", 0), ("interrupted", 0)]);
    let mut after = Some(0);
    while let Some(at) = after {
        let (from, to) = (from.as_millisecond(), to.as_millisecond());
        let read = host.read(move |db| db.daily(from, to, at).map_err(|_| unavailable()));
        let (seen, next) = read.await?;
        for own in seen {
            match own {
                Seen::Ended(outcome) => {
                    if let Some(count) = ended.get_mut(&*outcome) {
                        *count += 1;
                    }
                }
                Seen::Step(step) => {
                    let used = models.entry(public(host, &step.provider, &step.model));
                    let used = used.or_default();
                    used.calls += 1;
                    used.replies += u64::from(step.last);
                    if let Some(wait) = step.wait {
                        used.waits[range(&WAITS, wait)] += 1;
                    }
                    if let Some(took) = step.took {
                        used.lasts[range(&LASTS, took)] += 1;
                    }
                }
            }
        }
        after = next;
    }
    if models.is_empty() && ended.values().all(|own| *own == 0) {
        return Ok(None);
    }
    let mut failures = BTreeMap::<(String, String), u64>::new();
    for (provider, own) in kept.failures.get(&day).into_iter().flatten() {
        let (provider, _) = public(host, provider, "");
        for (kind, count) in own {
            *failures
                .entry((provider.clone(), kind.clone()))
                .or_default() += count;
        }
    }
    let failures = failures
        .into_iter()
        .map(|((provider, kind), count)| json!({"provider":provider,"kind":kind,"count":count}));
    let models = models.into_iter().map(|((provider, model), own)| {
        json!({"provider":provider,"model":model,"replies":own.replies,"calls":own.calls,
            "waits":own.waits,"lasts":own.lasts})
    });
    let version = kept.versions.get(&day);
    Ok(Some(json!({
        "format":1,"day":day,"system":system(),
        "version":version.map_or(env!("CARGO_PKG_VERSION"), String::as_str),
        "replies":{"finished":ended["succeeded"],"failed":ended["failed"],"stopped":ended["interrupted"]},
        "models":models.collect::<Vec<_>>(),"failures":failures.collect::<Vec<_>>(),
        "extensions":figures::public(host, from, to).await?,
    })))
}

/// What a report looks like before there is one.
fn sample() -> Value {
    json!({
        "format":1,"day":today(),"system":system(),"version":env!("CARGO_PKG_VERSION"),
        "replies":{"finished":14,"failed":1,"stopped":2},
        "models":[{"provider":"anthropic","model":"claude-opus-5-6","replies":14,"calls":61,
            "waits":[3,30,18,7,2,1,0,0,0],"lasts":[21,19,12,6,2,1,0,0,0]}],
        "failures":[{"provider":"anthropic","kind":"rate_limit","count":1}],
        "extensions":[{"kind":"mcp","name":"GitHub","calls":9,"failures":1,"reasons":{"slow":1}}],
    })
}

fn client() -> Result<reqwest::Client, Failure> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("arccode/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(20));
    client.build().map_err(|_| unavailable())
}

/// Sends the days that are over.
async fn send(host: &Shared) -> Result<(), Failure> {
    let statistics = &host.statistics;
    let _turn = statistics.turn.lock().await;
    let today = today();
    let kept = statistics.change(|kept| {
        let on = kept.on == Some(true);
        let version = env!("CARGO_PKG_VERSION").to_owned();
        let new = on && kept.versions.get(&today) != Some(&version);
        if new {
            kept.versions.insert(today, version);
        }
        (on.then(|| kept.clone()), new)
    })?;
    let Some(kept) = kept else { return Ok(()) };
    let first = today.checked_sub(MISSED.days());
    let mut day = first.map_err(|_| unavailable())?;
    if let Some(through) = kept.through {
        day = day.max(through.tomorrow().map_err(|_| unavailable())?);
    }
    let http = client()?;
    while day < today {
        let report = report(host, &kept, day).await?;
        if let Some(report) = &report {
            let asked = http.post(format!("{}/report", kept.address));
            let asked = asked.bearer_auth(&kept.id).json(report).send().await;
            let status = asked.map_err(|_| unavailable())?.status();
            // Refusing the report itself is final: it would be refused again.
            if !status.is_success() && status != StatusCode::BAD_REQUEST {
                return Err(unavailable());
            }
        }
        statistics.change(|kept| {
            kept.through = Some(day);
            kept.versions.retain(|own, _| *own > day);
            kept.failures.retain(|own, _| *own > day);
            if let Some(report) = report {
                let at = now();
                kept.sent.push(Sent { day, at, report });
                let old = kept.sent.len().saturating_sub(KEPT);
                kept.sent.drain(..old);
            }
            ((), true)
        })?;
        day = day.tomorrow().map_err(|_| unavailable())?;
    }
    Ok(())
}

pub async fn follow(host: Weak<super::Host>) {
    tokio::time::sleep(PAUSE).await;
    loop {
        let Some(own) = host.upgrade() else { return };
        // What could not be sent waits for the next time.
        let _ = send(&own).await;
        let statistics = own.statistics.clone();
        drop(own);
        tokio::select! {
            () = tokio::time::sleep(EVERY) => {}
            () = statistics.changed.notified() => {}
        }
    }
}

pub async fn show(State(host): State<Shared>) -> Reply {
    let kept = host.statistics.change(|kept| (kept.clone(), false))?;
    // The last day there is something to tell of, as it would be sent.
    let mut example = kept.sent.last().map(|own| own.report.clone());
    if example.is_none() {
        let known = Kept {
            since: 0,
            ..kept.clone()
        };
        example = report(&host, &known, today()).await?;
    }
    Ok(Json(json!({
        "on":kept.on,"sent":kept.sent.iter().rev().collect::<Vec<_>>(),
        "example":example.unwrap_or_else(sample),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    on: bool,
}

pub async fn choose(State(host): State<Shared>, Json(asked): Json<Choice>) -> Reply {
    host.statistics.change(|kept| {
        if asked.on && kept.on != Some(true) {
            kept.since = now();
        }
        if !asked.on {
            kept.versions.clear();
            kept.failures.clear();
        }
        kept.on = Some(asked.on);
        ((), true)
    })?;
    if asked.on {
        host.statistics.changed.notify_one();
    }
    Ok(Json(json!({"on":asked.on})))
}

/// Erases what this computer sent, there and here. It has another name after that.
pub async fn erase(State(host): State<Shared>) -> Reply {
    let statistics = &host.statistics;
    let _turn = statistics.turn.lock().await;
    let kept = statistics.change(|kept| (kept.clone(), false))?;
    if !kept.sent.is_empty() {
        let asked = client()?.delete(format!("{}/report", kept.address));
        let asked = asked.bearer_auth(&kept.id).send().await;
        if !asked.is_ok_and(|own| own.status().is_success()) {
            let text = "The statistics could not be erased: the service cannot be reached";
            let status = StatusCode::SERVICE_UNAVAILABLE;
            return Err(failure(status, "ServiceUnavailableError", text));
        }
    }
    let id = name()?;
    statistics.change(|kept| {
        kept.id = id;
        kept.since = now();
        kept.sent.clear();
        kept.failures.clear();
        ((), true)
    })?;
    Ok(Json(json!({})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_are_ranges() {
        assert_eq!(range(&WAITS, 0), 0);
        assert_eq!(range(&WAITS, 999), 0);
        assert_eq!(range(&WAITS, 1_000), 1);
        assert_eq!(range(&WAITS, 1_000_000), WAITS.len());
    }

    #[test]
    fn nothing_is_counted_without_a_yes() {
        let folder = tempfile::tempdir().unwrap();
        let own = Statistics::new(folder.path());
        own.failed("anthropic", "network");
        assert!(!folder.path().join("statistics.json").exists());
        own.change(|kept| (kept.on = Some(true), true)).ok();
        own.failed("anthropic", "network");
        own.failed("anthropic", "network");
        let kept = Statistics::new(folder.path()).change(|kept| (kept.clone(), false));
        let count = kept.map(|own| own.failures[&today()]["anthropic"]["network"]);
        assert_eq!(count.ok(), Some(2));
    }
}
