//! How the extensions do: how often each is called, how often it fails, and why. Counted from the
//! conversations of this computer when it is looked at. Only the counts of public ones are sent, and
//! only when the user agreed to it (`statistics.rs`).
use super::super::{Failure, Reply, Shared, unavailable};
use super::{hub::Hub, installed};
use arccode_server::calls::Call;
use axum::{
    Json,
    extract::{Query, State},
};
use jiff::{Timestamp, ToSpan, tz::TimeZone};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};

const LONGEST: i64 = 90;
/// Failures before something is worth repairing.
const WORTH: u64 = 3;
/// Different failures shown of one extension.
const SHOWN: usize = 5;
const TEXT: usize = 280;

#[derive(Deserialize)]
pub struct Asked {
    #[serde(rename = "location[directory]")]
    directory: Option<PathBuf>,
    days: Option<i64>,
    /// Only the project of the directory.
    #[serde(default)]
    project: bool,
}

/// What a call was to.
#[derive(PartialEq, Eq, Hash, Clone, Copy, PartialOrd, Ord)]
enum Of {
    Mcp,
    Skill,
}

#[derive(Default)]
struct Reason {
    count: u64,
    kind: &'static str,
    tool: String,
    text: String,
    last: i64,
}

#[derive(Default)]
struct Figures {
    calls: u64,
    failures: u64,
    took: Vec<i64>,
    /// The last call, and the last that failed.
    last: i64,
    failed: i64,
    /// Calls that went well since the last failure.
    since: u64,
    reasons: HashMap<String, Reason>,
    /// How often each of its tools was called.
    tools: HashMap<String, u64>,
}

/// One call as it is counted.
struct Seen<'a> {
    of: Of,
    name: &'a str,
    tool: &'a str,
    at: i64,
    took: Option<i64>,
    /// Why it failed.
    error: Option<&'a str>,
}

struct Counted {
    zone: TimeZone,
    days: BTreeMap<String, (u64, u64)>,
    all: HashMap<(Of, String), Figures>,
}

/// Why a call failed, as the app has words for it.
fn reason(text: &str) -> &'static str {
    let text = text.to_lowercase();
    let says = |words: &[&str]| words.iter().any(|word| text.contains(word));
    if says(&[
        "unauthorized",
        "401",
        "needs_auth",
        "invalid_grant",
        "invalid token",
        "expired token",
        "token expired",
        "not authenticated",
        "sign in again",
    ]) {
        "account"
    } else if says(&["429", "rate limit", "quota", "too many requests"]) {
        "limit"
    } else if says(&[
        "unknown argument",
        "invalid argument",
        "invalid params",
        "validation error",
        "missing required",
        "invalid_type",
        "invalid option",
        "field required",
        "required property",
        "unknown tool",
    ]) {
        "argument"
    } else if says(&[
        "timed out",
        "timeout",
        "did not answer within",
        "did not respond",
        "délai",
    ]) {
        "slow"
    } else if says(&[
        "econnrefused",
        "connection refused",
        "could not connect",
        "not connected",
        "connection closed",
        "unreachable",
        "fetch failed",
        "server is starting",
        "not running",
    ]) {
        "offline"
    } else if says(&["not found", "no such", "does not exist", "introuvable"]) {
        "missing"
    } else {
        "tool"
    }
}

/// A message fit to be shown and grouped: short, on a line, without what looks like a key.
fn plain(text: &str) -> String {
    let words = text.split_whitespace().map(|word| {
        let dense = word.chars().filter(char::is_ascii_alphanumeric).count();
        let mixed = word.contains(|own: char| own.is_ascii_digit())
            && word.contains(|own: char| own.is_ascii_alphabetic());
        match dense > 20 && mixed && !word.contains('/') {
            true => "…",
            false => word,
        }
    });
    let text = words.collect::<Vec<_>>().join(" ");
    // The user knows it by what is behind it.
    let text = text.replace("McpHub", "MCP Hub");
    text.chars().take(TEXT).collect()
}

/// The same failure with other numbers is the same failure.
fn cause(text: &str) -> String {
    let words = text.split_whitespace().take(12);
    let words =
        words.map(
            |word| match word.contains(|own: char| own.is_ascii_digit() || own == '/') {
                true => "#",
                false => word,
            },
        );
    words.collect::<Vec<_>>().join(" ")
}

impl Counted {
    fn new(from: Timestamp, to: Timestamp, zone: TimeZone) -> Self {
        let last = to.to_zoned_datetime(zone.clone()).date();
        let first = from.to_zoned_datetime(zone.clone()).date();
        let days = first.series(1.day()).take_while(|day| *day <= last);
        let days = days.map(|day| (day.to_string(), (0, 0))).collect();
        Self {
            zone,
            days,
            all: HashMap::new(),
        }
    }

    fn day(&self, at: i64) -> Option<String> {
        let at = Timestamp::from_millisecond(at).ok()?;
        Some(at.to_zoned_datetime(self.zone.clone()).date().to_string())
    }

    fn add(&mut self, seen: Seen<'_>) {
        let failed = u64::from(seen.error.is_some());
        if seen.of == Of::Mcp
            && let Some(day) = self.day(seen.at).and_then(|day| self.days.get_mut(&day))
        {
            day.0 += 1;
            day.1 += failed;
        }
        let own = self.all.entry((seen.of, seen.name.to_owned())).or_default();
        own.calls += 1;
        own.failures += failed;
        *own.tools.entry(seen.tool.to_owned()).or_default() += 1;
        own.last = own.last.max(seen.at);
        own.took.extend(seen.took.filter(|took| *took >= 0));
        let Some(error) = seen.error else {
            own.since += u64::from(seen.at >= own.failed);
            return;
        };
        if seen.at >= own.failed {
            (own.failed, own.since) = (seen.at, 0);
        }
        let text = plain(error);
        let kept = own.reasons.entry(format!("{} {}", seen.tool, cause(&text)));
        let kept = kept.or_default();
        kept.count += 1;
        if seen.at >= kept.last {
            (kept.last, kept.kind) = (seen.at, reason(error));
            (kept.tool, kept.text) = (seen.tool.to_owned(), text);
        }
    }
}

/// The server a tool belongs to, among those the user has. The longest name wins.
fn belongs<'a>(tool: &'a str, servers: &'a [String]) -> Option<(&'a str, &'a str)> {
    let own = servers.iter().filter_map(|name| {
        let prefix = name.replace(
            |own: char| !own.is_ascii_alphanumeric() && !"_-".contains(own),
            "_",
        );
        let rest = tool.strip_prefix(&*prefix)?.strip_prefix('_')?;
        Some((name.as_str(), rest))
    });
    own.max_by_key(|(name, _)| name.len())
}

fn count(
    counted: &mut Counted,
    call: &Call,
    servers: &[String],
    gateway: Option<&str>,
    journal: bool,
) {
    // Stopped by the user, or refused: the extension did nothing wrong.
    let stopped = call
        .kind
        .as_deref()
        .is_some_and(|kind| kind == "aborted" || kind.contains("permission"));
    if stopped {
        return;
    }
    let error = call
        .failed
        .then(|| call.message.as_deref().unwrap_or("tool_error"));
    let mut add = |of, name: &str, tool: &str, took, error: Option<&str>| {
        counted.add(Seen {
            of,
            name,
            tool,
            at: call.at,
            took,
            error,
        });
    };
    if call.tool == "skill" {
        if let Some(name) = &call.skill {
            add(Of::Skill, name, "", None, None);
        }
        return;
    }
    for own in &call.nested {
        if let Some((server, tool)) =
            belongs(&own.tool, servers).filter(|(own, _)| Some(*own) != gateway)
        {
            let error = (own.status == "error").then_some("tool_error");
            add(Of::Mcp, server, tool, None, error);
        }
    }
    let Some((server, tool)) = belongs(&call.tool, servers) else {
        return;
    };
    if Some(server) != gateway {
        add(Of::Mcp, server, tool, call.took, error);
        return;
    }
    match (&call.server, &call.asked, &call.skill) {
        (Some(own), Some(asked), Some(name))
            if own == super::hub::NAME && asked == "skill_read" =>
        {
            add(Of::Skill, name, "", None, None);
        }
        // Its journal has the rest, with those of the other programs.
        _ if journal => {}
        (Some(own), Some(asked), _) if own != super::hub::NAME => {
            add(Of::Mcp, own, asked, call.took, error)
        }
        _ => {
            for own in call.batch.iter().filter(|own| *own != super::hub::NAME) {
                add(Of::Mcp, own, "", None, None);
            }
        }
    }
}

/// Counts what the gateway did for every program of this computer.
fn follow(counted: &mut Counted, hub: &Hub, from: Timestamp) {
    let mut first = None;
    hub.journal(&from.to_string(), |line| {
        let Ok(at) = line.ts.parse::<Timestamp>() else {
            return;
        };
        let at = at.as_millisecond();
        first.get_or_insert(at);
        let error = line.error.as_deref();
        let error = match &*line.status {
            "ok" => None,
            "error" | "tool_error" | "unknown_outcome" => Some(error.unwrap_or("tool_error")),
            // Refusing a call with a wrong field is a failure of the call, any other refusal is wanted.
            _ => match error.filter(|own| reason(own) == "argument") {
                Some(own) => Some(own),
                None => return,
            },
        };
        if line.server.to_lowercase().starts_with(super::hub::NAME) {
            return;
        }
        counted.add(Seen {
            of: Of::Mcp,
            name: &line.server,
            tool: &line.tool,
            at,
            took: line.duration_ms,
            error,
        });
    });
    // Its journal is short. The days before it are only counted.
    let until = first.and_then(|at| counted.day(at));
    for (day, servers) in hub.daily() {
        if until.as_ref().is_some_and(|until| day >= *until) {
            continue;
        }
        let Some(sum) = counted.days.get_mut(&day) else {
            continue;
        };
        for (name, own) in servers {
            if name.to_lowercase().starts_with(super::hub::NAME) {
                continue;
            }
            (sum.0, sum.1) = (sum.0 + own.calls, sum.1 + own.errors);
            let kept = counted.all.entry((Of::Mcp, name)).or_default();
            (kept.calls, kept.failures) = (kept.calls + own.calls, kept.failures + own.errors);
        }
    }
}

fn median(took: &mut [i64]) -> Option<i64> {
    let middle = took.len() / 2;
    (!took.is_empty()).then(|| *took.select_nth_unstable(middle).1)
}

impl Figures {
    /// Whether it still fails: a repaired one has worked for a while.
    fn broken(&self) -> bool {
        // How often it failed until then.
        let before = self.calls.saturating_sub(self.since);
        let usual = before.checked_div(self.failures).unwrap_or_default();
        self.reasons.values().map(|own| own.count).sum::<u64>() >= WORTH
            && self.since < (3 * usual).max(10)
    }

    fn reasons(&self) -> Vec<&Reason> {
        let mut own = self.reasons.values().collect::<Vec<_>>();
        own.sort_by_key(|own| std::cmp::Reverse((own.count, own.last)));
        own
    }
}

/// How the extensions that are in the public library did in ArcCode, by their name there.
pub async fn public(host: &Shared, from: Timestamp, to: Timestamp) -> Result<Vec<Value>, Failure> {
    let known = installed::everything(host).await?;
    let list = |kind: &str| known[kind].as_array().into_iter().flatten();
    let named = |own: &Value| own["key"].as_str().map(str::to_owned);
    let gateway = list("servers").find(|own| own["gateway"] == true);
    let gateway = gateway.and_then(named);
    let servers = list("servers").filter_map(named).collect::<Vec<_>>();
    let mut counted = Counted::new(from, to, TimeZone::system());
    let mut after = Some(0);
    while let Some(at) = after {
        let since = from.as_millisecond();
        let read = host.read(move |db| db.calls(since, None, at).map_err(|_| unavailable()));
        let (calls, next) = read.await?;
        for call in calls.iter().filter(|own| own.at < to.as_millisecond()) {
            count(&mut counted, call, &servers, gateway.as_deref(), false);
        }
        after = next;
    }
    let mut sums = BTreeMap::<(Of, String), (u64, u64, BTreeMap<&str, u64>)>::new();
    for ((of, name), own) in &counted.all {
        let rows = match of {
            Of::Mcp => "servers",
            Of::Skill => "skills",
        };
        let mut rows = list(rows).filter(|own| own["key"] == name.as_str());
        let Some(name) = rows.find_map(|own| own["item"]["name"].as_str()) else {
            continue;
        };
        let sum = sums.entry((*of, name.to_owned())).or_default();
        sum.0 += own.calls;
        sum.1 += own.failures;
        for reason in own.reasons.values() {
            *sum.2.entry(reason.kind).or_default() += reason.count;
        }
    }
    let sums = sums.into_iter().map(|((of, name), own)| {
        json!({"kind":match of { Of::Mcp => "mcp", Of::Skill => "skill" },"name":name,
            "calls":own.0,"failures":own.1,"reasons":own.2})
    });
    Ok(sums.collect())
}

/// How the servers of a connector did lately, and its tool that serves most. `every` has the names of
/// all the servers, which tells them apart.
pub async fn uses(host: &Shared, own: &[String], every: &[String]) -> Result<Value, Failure> {
    let now = Timestamp::now();
    let from = now.as_millisecond() - 30 * 24 * 60 * 60 * 1000;
    let start = Timestamp::from_millisecond(from).map_err(|_| unavailable())?;
    let mut counted = Counted::new(start, now, TimeZone::system());
    let mut after = Some(0);
    while let Some(at) = after {
        let read = host.read(move |db| db.calls(from, None, at).map_err(|_| unavailable()));
        let (calls, next) = read.await?;
        for call in &calls {
            count(&mut counted, call, every, None, false);
        }
        after = next;
    }
    let (mut calls, mut failures, mut tools) = (0, 0, BTreeMap::new());
    for ((_, name), figures) in &counted.all {
        if !own.contains(name) {
            continue;
        }
        (calls, failures) = (calls + figures.calls, failures + figures.failures);
        for (tool, count) in &figures.tools {
            *tools.entry(tool).or_insert(0) += count;
        }
    }
    let most = tools.into_iter().max_by_key(|(_, count)| *count);
    Ok(json!({"calls":calls,"failures":failures,"tool":most.map(|(tool, _)| tool)}))
}

pub async fn show(State(main): State<Shared>, Query(asked): Query<Asked>) -> Reply {
    let host = main.at(asked.directory.as_deref()).await?;
    let known = installed::everything(&host).await?;
    let zone = TimeZone::system();
    let now = Timestamp::now();
    let days = asked.days.unwrap_or(30).clamp(1, LONGEST);
    let start = now.to_zoned_datetime(zone.clone()).start_of_day();
    let start = start.and_then(|day| day.checked_sub((days - 1).days()));
    let from = start.map_err(|_| unavailable())?.timestamp();

    let rows = known["servers"].as_array().into_iter().flatten();
    let named = |own: &Value| own["key"].as_str().map(str::to_owned);
    let gateway = rows
        .clone()
        .find(|own| own["gateway"] == true)
        .and_then(named);
    let servers = rows.filter_map(named).collect::<Vec<_>>();
    let project = asked.project.then(|| host.project.clone());
    let hub = tokio::task::spawn_blocking({
        let host = host.clone();
        move || Hub::find(&host)
    });
    let hub = hub.await.map_err(|_| unavailable())?;
    // Its journal does not say which project asked.
    let hub = hub.filter(|_| project.is_none());
    let journal = hub.is_some();
    let mut counted = Counted::new(from, now, zone);
    let mut after = Some(0);
    while let Some(at) = after {
        let (project, since) = (project.clone(), from.as_millisecond());
        let read = host.read(move |db| {
            db.calls(since, project.as_deref(), at)
                .map_err(|_| unavailable())
        });
        let (calls, next) = read.await?;
        for call in &calls {
            count(&mut counted, call, &servers, gateway.as_deref(), journal);
        }
        after = next;
    }
    if let Some(hub) = hub {
        let work = move || {
            follow(&mut counted, &hub, from);
            counted
        };
        counted = tokio::task::spawn_blocking(work)
            .await
            .map_err(|_| unavailable())?;
    }

    let list = |kind: &str| known[kind].as_array().into_iter().flatten();
    let find = |of: Of, name: &str| {
        let kind = match of {
            Of::Mcp => "servers",
            Of::Skill => "skills",
        };
        list(kind).find(|own| own["key"] == name)
    };
    let mut all = counted.all.into_iter().collect::<Vec<_>>();
    all.sort_by(|a, b| b.1.calls.cmp(&a.1.calls).then_with(|| a.0.cmp(&b.0)));
    let mut took = all
        .iter()
        .flat_map(|(_, own)| own.took.iter().copied())
        .collect::<Vec<_>>();
    let used = |own: &Value| own["on"] == true && own["gateway"] != true && own["blocked"] != true;
    let on = list("servers")
        .chain(list("skills"))
        .filter(|own| used(own));
    let called = |own: &&Value| all.iter().any(|((_, name), _)| own["key"] == name.as_str());
    let (total, idle) = (on.clone().count(), on.filter(|own| !called(own)).count());
    let shown = all.iter_mut().map(|((of, name), own)| {
        let row = find(*of, name);
        let broken = *of == Of::Mcp && own.broken();
        let median = median(&mut own.took);
        let reasons = own.reasons();
        json!({
            "kind":match of { Of::Mcp => "mcp", Of::Skill => "skill" },
            "key":name,"calls":own.calls,"failures":own.failures,"median":median,
            "last":(own.last > 0).then_some(own.last),"broken":broken,
            "known":row.is_some(),"item":row.map(|own| &own["item"]),
            "reasons":reasons.iter().take(SHOWN).map(|own| json!({"kind":own.kind,"tool":own.tool,
                "text":own.text,"count":own.count,"last":own.last})).collect::<Vec<_>>(),
        })
    });
    let shown = shown.collect::<Vec<_>>();
    let sum = counted
        .days
        .values()
        .fold((0, 0), |own, day| (own.0 + day.0, own.1 + day.1));
    let days = counted
        .days
        .iter()
        .map(|(day, own)| json!({"day":day,"calls":own.0,"failures":own.1}));
    Ok(Json(json!({
        "days":days.collect::<Vec<_>>(),"calls":sum.0,"failures":sum.1,"median":median(&mut took),
        "idle":idle,"total":total,"shared":journal,"extensions":shown,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_have_a_reason_and_no_key() {
        assert_eq!(reason("HTTP 401 Unauthorized"), "account");
        assert_eq!(
            reason("Input validation error: Invalid arguments"),
            "argument"
        );
        assert_eq!(
            reason("the helper did not answer within 15 seconds"),
            "slow"
        );
        assert_eq!(reason("tool_error"), "tool");
        let text = plain("Key sk_live_abcdefghij1234567890XYZ refused\nby McpHub at /a/b1");
        assert_eq!(text, "Key … refused by MCP Hub at /a/b1");
        assert_eq!(cause("Step 12 failed"), cause("Step 3 failed"));
    }

    #[test]
    fn a_tool_belongs_to_the_longest_name() {
        let servers = ["git".to_owned(), "git_hub".to_owned(), "a b".to_owned()];
        assert_eq!(
            belongs("git_hub_search", &servers),
            Some(("git_hub", "search"))
        );
        assert_eq!(belongs("git_log", &servers), Some(("git", "log")));
        assert_eq!(belongs("a_b_go", &servers), Some(("a b", "go")));
        assert_eq!(belongs("shell", &servers), None);
    }

    #[test]
    fn what_works_again_is_not_broken() {
        let now = Timestamp::now();
        let mut counted = Counted::new(now, now, TimeZone::UTC);
        let at = now.as_millisecond();
        let call = |at, error| Seen {
            of: Of::Mcp,
            name: "a",
            tool: "t",
            at,
            took: Some(5),
            error,
        };
        for step in 0..3 {
            counted.add(call(at + step, Some("Step 1 failed")));
        }
        let key = (Of::Mcp, "a".to_owned());
        assert!(counted.all[&key].broken());
        assert_eq!(counted.all[&key].reasons()[0].count, 3);
        for step in 3..14 {
            counted.add(call(at + step, None));
        }
        assert!(!counted.all[&key].broken());
        assert_eq!(counted.days.values().next(), Some(&(14, 3)));
    }
}
