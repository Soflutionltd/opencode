//! Only the local CLI's usage output crosses this boundary. Never ask for paid credits or credentials.
use opencode_kit::model;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, Instant};

#[derive(PartialEq)]
pub(super) enum Account {
    ChatGpt(String),
    Claude { id: String, model: String },
}

#[derive(PartialEq)]
pub(super) struct Target {
    pub directory: String,
    pub account: Account,
}

#[derive(Default)]
pub(super) struct Snapshot {
    pub profile: String,
    pub target: Option<Target>,
    pub usage: Option<Usage>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Usage {
    pub plan: Option<String>,
    pub windows: Vec<Window>,
    pub free_reset: Option<FreeReset>,
}
/// A limit reset the provider granted and the account has not used yet.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct FreeReset {
    pub expires: Option<u64>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Window {
    pub weekly: bool,
    pub used: f32,
    pub reset: Option<u64>,
    pub scope: Option<String>,
}
/// An account's last limits. They stay on screen until the next reading, across restarts too.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Kept {
    pub account: String,
    /// When they were read, in seconds.
    pub at: u64,
    pub usage: Usage,
}
impl Snapshot {
    pub(super) fn kept(&self) -> Option<(&'static str, Kept)> {
        let account = &self.target.as_ref()?.account;
        let kept = Kept {
            account: account.id().to_owned(),
            at: u64::try_from(crate::wall_ms() / 1000).ok()?,
            usage: self.usage.clone()?,
        };
        Some((account.family(), kept))
    }
}
impl Account {
    pub(super) fn id(&self) -> &str {
        match self {
            Account::ChatGpt(id) | Account::Claude { id, .. } => id,
        }
    }
    pub(super) fn family(&self) -> &'static str {
        match self {
            Account::ChatGpt(_) => "chatgpt",
            Account::Claude { .. } => "claude",
        }
    }
}
fn file(family: &str) -> Option<std::path::PathBuf> {
    Some(super::super::access::folder().ok()?.join(format!("usage-{family}.json")))
}
pub(super) fn kept(family: &str) -> Option<Kept> {
    serde_json::from_slice(&std::fs::read(file(family)?).ok()?).ok()
}
pub(super) fn keep(family: &str, kept: &Kept) -> std::io::Result<()> {
    let path = file(family).ok_or(std::io::ErrorKind::NotFound)?;
    super::super::access::store(&path, &serde_json::to_vec(kept)?)
}
const MAX_AGE: Duration = Duration::from_secs(360);

fn cli(provider: &str, mode: &str) -> Option<Vec<u8>> {
    use std::os::unix::process::CommandExt;
    use std::{
        io::Read,
        process::{Command, Stdio},
        thread,
    };
    let mut child = Command::new("/Applications/CodexBar.app/Contents/Helpers/CodexBarCLI")
        .args([
            "usage",
            "--provider",
            provider,
            "--source",
            mode,
            "--no-credits",
            "--json",
        ])
        .current_dir("/")
        .process_group(0)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .env_remove("CLAUDE_CODE_OAUTH_TOKEN")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let pipe = child.stdout.take()?;
    let start = Instant::now();
    let reader = thread::Builder::new()
        .name("arc-usage-reader".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            pipe.take(131073).read_to_end(&mut bytes).ok()?;
            (bytes.len() <= 131072).then_some(bytes)
        });
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if reader.is_ok() && start.elapsed() < Duration::from_secs(40) => {
                thread::sleep(Duration::from_millis(150))
            }
            _ => {
                if child.kill().is_ok() {
                    child.wait().ok()?;
                }
                return None;
            }
        }
    }
    reader.ok()?.join().ok()?
}

fn epoch_seconds(iso: &str) -> Option<u64> {
    // Normalize explicit UTC timestamps and format the instant in the Mac's time zone.
    let utc = iso.strip_suffix('Z')?.split('.').next()?;
    if utc.len() != 19
        || !utc
            .bytes()
            .all(|c| c.is_ascii_digit() || b"T-:".contains(&c))
    {
        return None;
    }
    let output = std::process::Command::new("/bin/date")
        .args([
            "-j",
            "-f",
            "%Y-%m-%dT%H:%M:%S%z",
            &format!("{utc}+0000"),
            "+%s",
        ])
        .output()
        .ok()?;
    let parsed = String::from_utf8(output.stdout).ok()?;
    output
        .status
        .success()
        .then_some(parsed.trim().parse().ok()?)
}

// Claude CLI may only report a local wall clock, with a named zone and no year.
fn described_reset(description: &str, now: u64) -> Option<u64> {
    let value = description.split(" · ").next()?.strip_prefix("Resets ")?;
    let (date, zone) = value.split_once(" (")?;
    let zone = zone.strip_suffix(')')?;
    if zone.split('/').any(|part| {
        part.is_empty()
            || !part
                .bytes()
                .all(|c| c.is_ascii_alphabetic() || b"_-".contains(&c))
    }) {
        return None;
    }
    let clock = if date.contains(':') {
        format!("{date}:00")
    } else {
        format!("{date}:00:00")
    };
    let format = if date.contains(':') {
        "%Y %b %d at %I:%M%p:%S"
    } else {
        "%Y %b %d at %I%p:%M:%S"
    };
    let current_year = rune::LocalTime::at((now * 1000) as i64).year;
    for year in [current_year, current_year + 1] {
        let output = std::process::Command::new("/bin/date")
            .env("LC_ALL", "C")
            .env("TZ", zone)
            .args(["-j", "-f", format, &format!("{year} {clock}"), "+%s"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let epoch = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse::<u64>()
            .ok()?;
        if epoch > now && epoch - now <= 8 * 86400 {
            return Some(epoch);
        }
    }
    None
}

fn window(raw: &Value, scope: Option<String>, now: u64) -> Option<Window> {
    let used = raw["usedPercent"].as_f64()?;
    if !(0.0..=100.0).contains(&used) {
        return None;
    }
    let minutes = raw["windowMinutes"].as_u64()?;
    if minutes == 0 {
        return None;
    }
    let reset = if let Some(iso) = raw["resetsAt"].as_str() {
        let epoch = epoch_seconds(iso)?;
        if epoch <= now {
            return None;
        }
        Some(epoch)
    } else {
        raw["resetDescription"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 128)
            .and_then(|description| described_reset(description, now))
    };
    Some(Window {
        used: used as f32,
        weekly: minutes == 10080,
        reset,
        scope,
    })
}

/// The provider's one usage record, or None when it is missing, ambiguous or failed.
fn record(provider: &str, mode: &str, source: &str) -> Option<Value> {
    let records = serde_json::from_slice::<Vec<Value>>(&cli(provider, mode)?).ok()?;
    let mut entries = records.into_iter().filter(|entry| entry["provider"] == provider);
    let entry = entries.next()?;
    if entries.next().is_some() || entry["source"] != source || !entry["error"].is_null() {
        return None;
    }
    Some(entry)
}

fn free_reset(usage: &Value, now: u64) -> Option<FreeReset> {
    usage["codexResetCredits"]["credits"]
        .as_array()?
        .iter()
        .filter(|credit| credit["status"] == "available")
        .filter_map(|credit| match credit["expires_at"].as_str() {
            Some(iso) => epoch_seconds(iso)
                .filter(|at| *at > now)
                .map(|at| FreeReset { expires: Some(at) }),
            None => Some(FreeReset { expires: None }),
        })
        .min_by_key(|reset| reset.expires.unwrap_or(u64::MAX))
}

/// The local account's limits, with the email the provider reports for it.
pub(super) fn local_usage(account: &Account) -> Option<(Usage, String)> {
    let entry = match account {
        // Only the signed-in source reports free resets.
        Account::ChatGpt(_) => record("codex", "oauth", "oauth")
            .or_else(|| record("codex", "cli", "codex-cli"))?,
        Account::Claude { .. } => record("claude", "cli", "claude")?,
    };
    let now = u64::try_from(crate::wall_ms() / 1000).ok()?;
    let usage = &entry["usage"];
    let updated = epoch_seconds(usage["updatedAt"].as_str()?)?;
    if updated > now + 60 || now.saturating_sub(updated) > MAX_AGE.as_secs() {
        return None;
    }
    let identity = usage["identity"]["accountEmail"].as_str().map(str::trim);
    let reported = usage["accountEmail"].as_str().map(str::trim);
    if identity
        .zip(reported)
        .is_some_and(|(a, b)| !a.eq_ignore_ascii_case(b))
    {
        return None;
    }
    let email = identity
        .or(reported)
        .filter(|s| s.contains('@') && s.len() <= 254)?;
    let mut windows: Vec<_> = ["primary", "secondary"]
        .into_iter()
        .filter_map(|key| window(&usage[key], None, now))
        .collect();
    if let Some(extra) = usage["extraRateWindows"].as_array() {
        for item in extra.iter().take(6) {
            let Some(name) = item["title"]
                .as_str()
                .and_then(|title| title.strip_suffix(" only"))
            else {
                continue;
            };
            if (3..=30).contains(&name.len())
                && let Some(scoped) = window(&item["window"], Some(name.to_owned()), now)
            {
                windows.push(scoped);
            }
        }
    }
    if windows.is_empty() {
        return None;
    }
    let plan = usage["loginMethod"]
        .as_str()
        .map(str::trim)
        .filter(|name| (1..=30).contains(&name.len()))
        .map(model::capitalize);
    let reading = Usage {
        plan,
        windows,
        free_reset: free_reset(usage, now),
    };
    Some((reading, email.to_owned()))
}

fn verified_usage(target: &Target, server: &opencode_kit::client::Server) -> Option<Usage> {
    let (rpc, credential) = match &target.account {
        Account::ChatGpt(id) => ("arccode.chatgpt", id),
        Account::Claude { id, .. } => ("arccode.claude", id),
    };
    let (reading, email) = local_usage(&target.account)?;
    // Only the local provider checks the identity. Never cache the returned email.
    let mut path = format!("/api/rpc/{rpc}/matches");
    if !target.directory.is_empty() {
        path.push('?');
        path.push_str(
            &url::form_urlencoded::Serializer::new(String::new())
                .append_pair("location[directory]", &target.directory)
                .finish(),
        );
    }
    let mut body = serde_json::json!({ "input": { "credentialID": credential, "email": email } });
    if let Account::Claude { model, .. } = &target.account {
        body["input"]["modelID"] = Value::String(model.clone());
    }
    let unavailable = format!("RPC is unavailable: {rpc}");
    // A new directory can answer before the provider has registered its RPC.
    // Retry only that startup error, never a negative identity check.
    for delay in [0, 150, 450, 1000] {
        std::thread::sleep(Duration::from_millis(delay));
        match opencode_kit::async_task::block_on_fast(server.write(
            "POST",
            &path,
            Some(body.clone()),
        )) {
            Ok(reply) => return (reply["output"] == true).then_some(reading),
            Err(error)
                if error.status() == Some(400) && error.message() == Some(unavailable.as_str()) =>
            {
                continue;
            }
            Err(_) => return None,
        }
    }
    None
}

pub(super) fn read(
    target: Option<Target>,
    server: Option<opencode_kit::client::Server>,
) -> Snapshot {
    let profile = std::process::Command::new("/usr/bin/id")
        .arg("-F")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .unwrap_or_default();
    let usage = target
        .as_ref()
        .zip(server.as_ref())
        .and_then(|(selected, local)| verified_usage(selected, local));
    Snapshot {
        profile: profile.trim().chars().take(80).collect(),
        target,
        usage,
    }
}
