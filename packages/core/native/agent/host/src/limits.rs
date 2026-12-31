//! How much of a subscription is left, as its maker tells it. Claude Code and Codex, the programs of
//! the makers, are asked with the account the user signed them in to: nothing is sent to a model,
//! and no token is read. The readings are kept to show how a week went.
use super::{Failure, Reply, Shared, chatgpt::Method, claude, connect, unavailable};
use axum::{
    Json,
    extract::{Query, State},
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const LIMIT: Duration = Duration::from_secs(20);
const WEEK: i64 = 7 * 24 * 60;
/// Seconds a reading stays.
const KEPT: i64 = 36 * 24 * 3600;
/// Seconds between two readings that both stay.
const APART: i64 = 900;
/// The same reset is not always told to the second.
const SAME: i64 = 3600;
/// Weeks told besides this one.
const WEEKS: usize = 4;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct Window {
    id: String,
    minutes: i64,
    /// The only models it counts.
    scope: Option<String>,
    /// Percent.
    used: f64,
    /// Seconds.
    reset: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
struct Reading {
    plan: Option<String>,
    windows: Vec<Window>,
    /// What is paid beyond the plan: `used`, `limit` and `currency`.
    paid: Option<Value>,
    /// Resets given by the maker: `count` and when the first one `expires`.
    free: Option<Value>,
    /// The programs of the maker that used the week, each with its percent.
    #[serde(default)]
    programs: Vec<(String, f64)>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Point {
    at: i64,
    id: String,
    used: f64,
    reset: i64,
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct Account {
    /// Seconds.
    at: i64,
    reading: Reading,
    points: Vec<Point>,
}

pub struct Limits {
    file: PathBuf,
    kept: Mutex<Option<BTreeMap<String, Account>>>,
    /// Held while the programs are asked.
    turn: tokio::sync::Mutex<()>,
}

/// Why there is nothing to tell, as the app has words for it.
type Problem = &'static str;

impl Account {
    fn take(&mut self, reading: Reading, at: i64) {
        for own in &reading.windows {
            let Some(reset) = own.reset else { continue };
            let mut before = self.points.iter().rev().filter(|past| past.id == own.id);
            let same = |past: &&Point| (past.reset - reset).abs() <= SAME;
            let last = before.next().filter(same);
            let earlier = before.next().filter(same);
            // Close readings are one, but for the first of a window.
            let close = last
                .zip(earlier)
                .is_some_and(|(_, own)| at - own.at < APART);
            let last = last.map(|own| own.at);
            if close {
                self.points
                    .retain(|past| past.id != own.id || Some(past.at) != last);
            }
            self.points.push(Point {
                at,
                id: own.id.clone(),
                used: own.used,
                reset,
            });
        }
        self.points.retain(|own| at - own.at <= KEPT);
        self.at = at;
        self.reading = reading;
    }

    /// How a window went since it began, and how those before it ended.
    fn past(&self, own: &Window) -> (Vec<(i64, f64)>, Vec<f64>) {
        let points = self.points.iter().filter(|past| past.id == own.id);
        let mut groups = Vec::<(i64, Vec<(i64, f64)>)>::new();
        for past in points {
            match groups.last_mut() {
                Some((reset, group)) if (*reset - past.reset).abs() <= SAME => {
                    group.push((past.at, past.used));
                }
                _ => groups.push((past.reset, vec![(past.at, past.used)])),
            }
        }
        let current =
            groups.pop_if(|(reset, _)| own.reset.is_some_and(|now| (now - *reset).abs() <= SAME));
        let ended = groups
            .iter()
            .rev()
            .take(WEEKS)
            .map(|(_, group)| group.iter().map(|(_, used)| *used).fold(0.0, f64::max));
        let ended = ended.collect::<Vec<_>>().into_iter().rev().collect();
        (current.map(|(_, group)| group).unwrap_or_default(), ended)
    }
}

/// Where a window goes when it is used as it was so far.
fn pace(own: &Window, now: i64) -> Option<Value> {
    let reset = own.reset.filter(|reset| *reset > now)?;
    let whole = (own.minutes * 60) as f64;
    let gone = whole - (reset - now) as f64;
    let part = gone / whole;
    if !(0.0..1.0).contains(&part) {
        return None;
    }
    let even = part * 100.0;
    // The first moments say nothing of the rest.
    if part < 0.04 || own.used < 1.0 {
        return Some(json!({"even":even}));
    }
    let end = own.used / part;
    let empty = (end > 100.0).then(|| now + ((100.0 - own.used).max(0.0) / own.used * gone) as i64);
    let day = 24.0 * 3600.0;
    Some(
        json!({"even":even,"end":end,"empty":empty,"daily":own.used/gone*day,
        "keep":(100.0-own.used).max(0.0)/(reset-now) as f64*day}),
    )
}

fn seconds(value: &Value) -> Option<i64> {
    let text = value.as_str()?;
    Some(text.parse::<Timestamp>().ok()?.as_second())
}

/// What Claude Code answers to `get_usage`.
fn anthropic(told: &Value) -> Option<Reading> {
    let limits = &told["rate_limits"];
    let window = |weekly: bool, scope: Option<&str>, used: &Value, reset: &Value| {
        let kind = if weekly { "week" } else { "session" };
        Some(Window {
            id: scope.map_or_else(
                || kind.to_owned(),
                |own| format!("{kind}:{}", own.to_lowercase()),
            ),
            minutes: if weekly { WEEK } else { 300 },
            scope: scope.map(str::to_owned),
            used: used.as_f64()?.clamp(0.0, 100.0),
            reset: seconds(reset),
        })
    };
    let first = |own: &Value, names: [&str; 2]| {
        let mut found = names.iter().map(|name| own[*name].clone());
        found.find(|own| !own.is_null()).unwrap_or_default()
    };
    let listed = limits["limits"].as_array().into_iter().flatten();
    let mut windows = listed
        .filter_map(|own| {
            let model = own["scope"]["model"]["display_name"].as_str();
            // One that is about something else has no name here.
            if !own["scope"].is_null() && model.is_none() {
                return None;
            }
            let used = first(own, ["percent_precise", "percent"]);
            window(own["group"] == "weekly", model, &used, &own["resets_at"])
        })
        .collect::<Vec<_>>();
    if windows.is_empty() {
        let plain = [("five_hour", false), ("seven_day", true)];
        windows.extend(plain.into_iter().filter_map(|(name, weekly)| {
            let own = &limits[name];
            let used = first(own, ["utilization_precise", "utilization"]);
            window(weekly, None, &used, &own["resets_at"])
        }));
    }
    let spend = &limits["spend"];
    let amount = |own: &Value| {
        let minor = own["amount_minor"].as_f64()?;
        let exponent = own["exponent"].as_i64().unwrap_or(2);
        Some(minor / 10_f64.powi(i32::try_from(exponent).ok()?))
    };
    let paid = amount(&spend["used"]).filter(|_| spend["enabled"] == true);
    let rows = limits["seven_day_breakdown"]["rows"].as_array();
    let programs = rows.into_iter().flatten().filter_map(|own| {
        let share = own["percent"].as_f64().filter(|share| *share > 0.0)?;
        Some((own["display_name"].as_str()?.to_owned(), share))
    });
    (!windows.is_empty()).then(|| Reading {
        plan: told["subscription_type"].as_str().map(str::to_owned),
        windows,
        paid: paid.map(|used| {
            json!({"used":used,"limit":amount(&spend["limit"]),"currency":spend["used"]["currency"]})
        }),
        free: None,
        programs: programs.collect(),
    })
}

/// What Codex answers to `account/rateLimits/read`.
fn openai(told: &Value) -> Option<Reading> {
    let main = &told["rateLimits"];
    let others = told["rateLimitsByLimitId"].as_object();
    let others = others.into_iter().flatten().map(|(_, own)| own);
    let others = others.filter(|own| own["limitId"] != main["limitId"]);
    let windows = std::iter::once(main).chain(others).flat_map(|own| {
        let scope = own["limitName"]
            .as_str()
            .filter(|_| own["limitId"] != main["limitId"]);
        ["primary", "secondary"]
            .into_iter()
            .filter_map(move |name| {
                let window = &own[name];
                let minutes = window["windowDurationMins"]
                    .as_i64()
                    .filter(|own| *own > 0)?;
                let kind = match minutes {
                    WEEK => "week".to_owned(),
                    300 => "session".to_owned(),
                    other => format!("{other}"),
                };
                Some(Window {
                    id: scope.map_or(kind.clone(), |own| format!("{kind}:{}", own.to_lowercase())),
                    minutes,
                    scope: scope.map(str::to_owned),
                    used: window["usedPercent"].as_f64()?.clamp(0.0, 100.0),
                    reset: window["resetsAt"].as_i64(),
                })
            })
    });
    let mut windows = windows.collect::<Vec<_>>();
    windows.sort_by_key(|own| (own.scope.is_some(), own.minutes));
    let given = &told["rateLimitResetCredits"];
    let free = given["availableCount"].as_u64().filter(|count| *count > 0);
    let credits = given["credits"].as_array().into_iter().flatten();
    let expires = credits
        .filter(|own| own["status"] == "available")
        .filter_map(|own| own["expiresAt"].as_i64())
        .min();
    (!windows.is_empty()).then(|| Reading {
        plan: main["planType"].as_str().map(str::to_owned),
        windows,
        paid: None,
        free: free.map(|count| json!({"count":count,"expires":expires})),
        programs: vec![],
    })
}

/// Asks the Codex program who is signed in, and for the limits.
async fn codex(folder: &Path) -> Result<(Value, Value), Problem> {
    let home = std::env::home_dir();
    let program = claude::program(home.as_deref(), "codex").ok_or("program")?;
    let mut child = tokio::process::Command::new(program)
        .arg("app-server")
        .env_remove("OPENAI_API_KEY")
        .env_remove("CODEX_API_KEY")
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "program")?;
    let pipes = child.stdin.take().zip(child.stdout.take());
    let (mut input, output) = pipes.ok_or("silent")?;
    let about = json!({"name":"arccode","title":"ArcCode","version":env!("CARGO_PKG_VERSION")});
    let asked = [
        json!({"id":1,"method":"initialize","params":{"clientInfo":about}}),
        json!({"method":"initialized"}),
        json!({"id":2,"method":"account/read","params":{"refreshToken":false}}),
        json!({"id":3,"method":"account/rateLimits/read"}),
    ];
    let answers = async {
        let mut lines = BufReader::new(output).lines();
        let mut found = [Value::Null, Value::Null];
        // It wants its first answer read before the rest is asked.
        input
            .write_all(format!("{}\n", asked[0]).as_bytes())
            .await
            .ok()?;
        while let Some(line) = lines.next_line().await.ok()? {
            let Ok(mut said) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match said["id"].as_u64() {
                Some(1) => {
                    for own in &asked[1..] {
                        input.write_all(format!("{own}\n").as_bytes()).await.ok()?;
                    }
                }
                Some(id @ (2 | 3)) => {
                    if !said["error"].is_null() {
                        return None;
                    }
                    found[usize::from(id == 3)] = said["result"].take();
                    if found.iter().all(|own| !own.is_null()) {
                        return Some(found);
                    }
                }
                _ => {}
            }
        }
        None
    };
    let answers = tokio::time::timeout(LIMIT, answers).await.ok().flatten();
    // Nothing is left to say to it.
    let _ = child.kill().await;
    let [account, limits] = answers.ok_or("silent")?;
    Ok((account, limits))
}

fn plain(email: &str) -> String {
    email.trim().to_lowercase()
}

/// Whether the program is signed in to the account ArcCode uses.
fn same(value: &Value, told: &Value) -> bool {
    let theirs = |at: &str| told.pointer(at).and_then(Value::as_str);
    let workspace = value["metadata"]["accountID"].as_str();
    if workspace.is_some() {
        return workspace == theirs("/workspaceRouting/chatgptAccountId");
    }
    let email = value["metadata"]["email"].as_str().map(plain);
    email.is_some_and(|own| !own.is_empty() && Some(own) == theirs("/account/email").map(plain))
}

impl Limits {
    pub fn new(folder: &Path) -> Self {
        Self {
            file: folder.join("limits.json"),
            kept: Mutex::default(),
            turn: tokio::sync::Mutex::default(),
        }
    }

    /// What was read of an account. A file that cannot be read starts over.
    fn with<T>(&self, change: impl FnOnce(&mut BTreeMap<String, Account>) -> T) -> T {
        let mut own = super::locked(&self.kept);
        let kept = own.get_or_insert_with(|| {
            let text = std::fs::read(&self.file).ok();
            text.and_then(|text| serde_json::from_slice(&text).ok())
                .unwrap_or_default()
        });
        change(kept)
    }

    fn save(&self, id: &str, reading: Reading) {
        let text = self.with(|kept| {
            let now = Timestamp::now().as_second();
            kept.retain(|_, own| now - own.at <= KEPT);
            kept.entry(id.to_owned()).or_default().take(reading, now);
            serde_json::to_string(kept)
        });
        let saved = text.map_err(std::io::Error::from);
        if let Err(error) = saved.and_then(|text| super::service::replace(&self.file, &text)) {
            eprintln!("ArcCode could not keep the limits: {error}");
        }
    }
}

/// An account whose maker tells limits.
struct Of {
    provider: &'static str,
    id: String,
    value: Value,
}

async fn accounts(host: &Shared) -> Result<Vec<Of>, Failure> {
    let saved = host.persist(|db| db.credentials().map_err(|_| unavailable()));
    let saved = saved.await?;
    let last = |integration: &str| saved.iter().rfind(|own| own.integration == integration);
    let mut found = Vec::new();
    if let Some(own) = last(claude::ID)
        && host.models.claude.is_some()
        && claude::connected(host).await?
    {
        found.push((claude::ID, own));
    }
    if let Some(own) = last("openai")
        && Method::of(&own.value).is_some()
        && !connect::rejected(&own.value)
    {
        found.push(("openai", own));
    }
    let found = found.into_iter().map(|(provider, own)| Of {
        provider,
        id: own.id.clone(),
        value: own.value.clone(),
    });
    Ok(found.collect())
}

async fn read(host: &Shared, own: &Of) -> Result<Reading, Problem> {
    if own.provider == claude::ID {
        let claude = host.models.claude.as_ref().ok_or("program")?;
        let told = claude.usage().await.ok_or("silent")?;
        return anthropic(&told).ok_or("none");
    }
    let (account, limits) = codex(&std::env::temp_dir()).await?;
    if !same(&own.value, &account) {
        return Err("account");
    }
    openai(&limits).ok_or("none")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asked {
    /// The sidebar only needs the selected subscription.
    provider: Option<String>,
    /// Seconds a reading may have. Without it, the last one is told as it is.
    age: Option<i64>,
    /// Also says which projects used the week.
    #[serde(default)]
    projects: bool,
}

pub async fn show(State(host): State<Shared>, Query(asked): Query<Asked>) -> Reply {
    let limits = &host.limits;
    let mut accounts = accounts(&host).await?;
    if let Some(provider) = asked.provider {
        accounts.retain(|account| account.provider == provider);
    }
    let mut problems = BTreeMap::new();
    if let Some(age) = asked.age {
        let _turn = limits.turn.lock().await;
        let now = Timestamp::now().as_second();
        let old = |own: &&Of| {
            let read = limits.with(|kept| kept.get(&own.id).map(|kept| kept.at));
            read.is_none_or(|at| now - at >= age.max(5))
        };
        let work = accounts
            .iter()
            .filter(old)
            .map(async |own| (own, read(&host, own).await));
        for (own, read) in futures_util::future::join_all(work).await {
            match read {
                Ok(reading) => limits.save(&own.id, reading),
                Err(problem) => {
                    problems.insert(own.id.clone(), problem);
                }
            }
        }
    }
    let now = Timestamp::now().as_second();
    let mut told = Vec::new();
    for own in &accounts {
        let kept = limits.with(|kept| kept.get(&own.id).cloned());
        let mut row = json!({"provider":own.provider,"credentialID":own.id,
            "maker":host.integration_name(own.provider),"problem":problems.get(&own.id),"windows":[]});
        if let Some(kept) = kept {
            let windows = kept.reading.windows.iter().map(|own| {
                // A limit starts over at its reset, even before the next reading says so.
                let over = own.reset.is_some_and(|at| at <= now);
                let mut own = own.clone();
                let (curve, ended) = kept.past(&own);
                if over {
                    (own.used, own.reset) = (0.0, None);
                }
                json!({"id":own.id,"minutes":own.minutes,"scope":own.scope,"used":own.used,
                    "reset":own.reset,"pace":pace(&own, now),
                    "curve":if over { vec![] } else { curve },"ended":ended})
            });
            row["windows"] = windows.collect();
            row["at"] = json!(kept.at);
            row["plan"] = json!(kept.reading.plan);
            row["paid"] = json!(kept.reading.paid);
            row["free"] = kept
                .reading
                .free
                .filter(|own| own["expires"].as_i64().is_none_or(|at| at > now))
                .unwrap_or_default();
            row["programs"] = json!(kept.reading.programs);
            if asked.projects {
                let week = kept.reading.windows.iter().find(|own| own.id == "week");
                let since = week.and_then(|own| own.reset).filter(|reset| *reset > now);
                let since = since.unwrap_or(now) - WEEK * 60;
                row["projects"] = super::spent::shares(&host, own.provider, since * 1000).await?;
            }
        }
        told.push(row);
    }
    Ok(Json(json!({"data":told})))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn week(used: f64, reset: i64) -> Window {
        Window {
            id: "week".into(),
            minutes: WEEK,
            scope: None,
            used,
            reset: Some(reset),
        }
    }

    #[test]
    fn a_window_used_too_fast_says_when_it_is_empty() {
        let day = 24 * 3600;
        // Two days of seven, and half of it gone.
        let told = pace(&week(50.0, 5 * day), 0).unwrap();
        assert_eq!(told["end"], 175.0);
        assert_eq!(told["empty"], 2 * day);
        assert_eq!(
            (&told["daily"], &told["keep"]),
            (&json!(25.0), &json!(10.0))
        );
        let told = pace(&week(10.0, 5 * day), 0).unwrap();
        assert_eq!(
            (told["end"].as_f64().unwrap().round(), &told["empty"]),
            (35.0, &Value::Null)
        );
        // Too early to tell.
        assert!(pace(&week(3.0, 7 * day - 600), 0).unwrap()["end"].is_null());
        assert_eq!(pace(&week(3.0, 0), 5), None);
    }

    #[test]
    fn readings_make_the_curve_of_a_week_and_the_end_of_those_before() {
        let reading = |used, reset| Reading {
            windows: vec![week(used, reset)],
            ..Reading::default()
        };
        let mut own = Account::default();
        let long = WEEK * 60;
        own.take(reading(40.0, long), 1000);
        own.take(reading(80.0, long + 2), 9000);
        own.take(reading(0.0, 2 * long), long + 1);
        own.take(reading(1.0, 2 * long), long + 2000);
        own.take(reading(2.0, 2 * long), long + 2060);
        own.take(reading(3.0, 2 * long), long + 2120);
        let (curve, ended) = own.past(&own.reading.windows[0]);
        // Close readings are one.
        assert_eq!(
            curve,
            [(long + 1, 0.0), (long + 2000, 1.0), (long + 2120, 3.0)]
        );
        assert_eq!(ended, [80.0]);
        own.take(reading(5.0, 8 * long), 7 * long);
        assert_eq!(own.points.len(), 1);
    }

    #[test]
    fn both_makers_are_understood() {
        let own = anthropic(&json!({"subscription_type":"max","rate_limits":{
            "five_hour":null,
            "limits":[
                {"group":"session","percent":35,"resets_at":"2026-12-30T08:00:00+00:00","scope":null},
                {"group":"weekly","percent":14,"percent_precise":13.3,"resets_at":"2026-12-30T08:00:00+00:00","scope":null},
                {"group":"weekly","percent":1,"resets_at":null,"scope":{"model":{"display_name":"Opus"}}},
                {"group":"weekly","percent":1,"resets_at":null,"scope":{"model":null,"surface":"x"}}],
            "spend":{"enabled":true,"used":{"amount_minor":420,"currency":"EUR","exponent":2},"limit":{"amount_minor":2000,"exponent":2}},
            "seven_day_breakdown":{"rows":[{"display_name":"Claude Code","percent":100},{"display_name":"Chats","percent":0}]}}}))
        .unwrap();
        let ids = own.windows.iter().map(|own| (&*own.id, own.used));
        assert_eq!(
            ids.collect::<Vec<_>>(),
            [("session", 35.0), ("week", 13.3), ("week:opus", 1.0)]
        );
        assert_eq!(own.windows[1].reset, Some(1_798_617_600));
        assert_eq!(
            own.paid,
            Some(json!({"used":4.2,"limit":20.0,"currency":"EUR"}))
        );
        assert_eq!(own.programs, [("Claude Code".to_owned(), 100.0)]);

        let main = json!({"limitId":"codex","planType":"pro","primary":{"usedPercent":12,"windowDurationMins":300,"resetsAt":9},
            "secondary":{"usedPercent":22,"windowDurationMins":10080,"resetsAt":99}});
        let own = openai(&json!({"rateLimits":main,"rateLimitsByLimitId":{"codex":main,
            "fast":{"limitId":"fast","limitName":"Spark","primary":{"usedPercent":5,"windowDurationMins":10080,"resetsAt":99}}},
            "rateLimitResetCredits":{"availableCount":1,"credits":[{"status":"available","expiresAt":77}]}}))
        .unwrap();
        let ids = own.windows.iter().map(|own| (&*own.id, own.used));
        assert_eq!(
            ids.collect::<Vec<_>>(),
            [("session", 12.0), ("week", 22.0), ("week:spark", 5.0)]
        );
        assert_eq!(own.free, Some(json!({"count":1,"expires":77})));
        assert!(openai(&json!({"rateLimits":{}})).is_none());
    }

    #[test]
    fn only_the_account_in_use_is_told_of() {
        let theirs = json!({"account":{"email":"Me@example.com"},"workspaceRouting":{"chatgptAccountId":"w"}});
        let ours = |own: Value| same(&json!({"metadata":own}), &theirs);
        assert!(ours(json!({"email":" me@example.com"})));
        assert!(!ours(json!({"email":"you@example.com"})));
        assert!(!ours(json!({})));
        assert!(ours(json!({"accountID":"w"})));
        assert!(!ours(json!({"accountID":"v","email":"me@example.com"})));
    }
}
