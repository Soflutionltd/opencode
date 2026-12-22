//! Only the local CLI's usage output crosses this boundary. Never ask for credits or credentials.
use serde_json::Value;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Snapshot {
    pub profile: String,
    pub chatgpt_id: Option<String>,
    pub codex: Option<Plan>,
    pub claude: Option<Plan>,
}
pub(super) struct Plan {
    pub account: Option<String>,
    pub windows: Vec<Window>,
}
pub(super) struct Window {
    pub weekly: bool,
    pub remaining: f32,
    pub reset: Option<u64>,
    pub scope: Option<String>,
}
const MAX_AGE: Duration = Duration::from_secs(360);

fn cli() -> Option<Vec<u8>> {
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
            "both",
            "--source",
            "cli",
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
        remaining: (100.0 - used) as f32,
        weekly: minutes == 10080,
        reset,
        scope,
    })
}

fn plan(records: &[Value], provider: &str, source: &str, now: u64) -> Option<Plan> {
    let mut entries = records.iter().filter(|entry| entry["provider"] == provider);
    let entry = entries.next()?;
    if entries.next().is_some() || entry["source"] != source || !entry["error"].is_null() {
        return None;
    }
    let usage = &entry["usage"];
    let updated = epoch_seconds(usage["updatedAt"].as_str()?)?;
    if updated > now + 60 || now.saturating_sub(updated) > MAX_AGE.as_secs() {
        return None;
    }
    let identity = usage["identity"]["accountEmail"].as_str().map(str::trim);
    let reported = usage["accountEmail"].as_str().map(str::trim);
    if provider == "codex"
        && identity
            .zip(reported)
            .is_some_and(|(a, b)| !a.eq_ignore_ascii_case(b))
    {
        return None;
    }
    let account = identity
        .or(reported)
        .filter(|s| s.contains('@') && s.len() <= 254)
        .map(str::to_owned);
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
                && let Some(scoped) = window(&item["window"], Some(name.to_ascii_lowercase()), now)
            {
                windows.push(scoped);
            }
        }
    }
    (!windows.is_empty()).then_some(Plan { windows, account })
}

fn verified_codex(
    records: &[Value],
    now: u64,
    credential: &str,
    server: &opencode_kit::client::Server,
    directory: &str,
) -> Option<Plan> {
    let mut plan = plan(records, "codex", "codex-cli", now)?;
    // The local provider owns the signed-in identity. Only its verdict is cached.
    let email = plan.account.take()?;
    let mut path = String::from("/api/rpc/arccode.chatgpt/matches");
    if !directory.is_empty() {
        path.push('?');
        path.push_str(
            &url::form_urlencoded::Serializer::new(String::new())
                .append_pair("location[directory]", directory)
                .finish(),
        );
    }
    let body = serde_json::json!({ "input": { "credentialID": credential, "email": email } });
    // A new directory can answer before the provider has registered its RPC.
    // Retry only that startup error, never a negative identity check.
    for delay in [0, 150, 450, 1000] {
        std::thread::sleep(Duration::from_millis(delay));
        match opencode_kit::async_task::block_on_fast(server.write(
            "POST",
            &path,
            Some(body.clone()),
        )) {
            Ok(reply) => return (reply["output"] == true).then_some(plan),
            Err(error)
                if error.status() == Some(400)
                    && error.message() == Some("RPC is unavailable: arccode.chatgpt") =>
            {
                continue;
            }
            Err(_) => return None,
        }
    }
    None
}

pub(super) fn read(
    chatgpt_id: Option<String>,
    server: Option<opencode_kit::client::Server>,
    directory: String,
) -> Snapshot {
    let profile = std::process::Command::new("/usr/bin/id")
        .arg("-F")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .unwrap_or_default();
    let mut snapshot = Snapshot {
        profile: profile.trim().chars().take(80).collect(),
        chatgpt_id,
        ..Snapshot::default()
    };
    let Some(records) = cli().and_then(|bytes| serde_json::from_slice::<Vec<Value>>(&bytes).ok())
    else {
        return snapshot;
    };
    let Ok(now) = u64::try_from(crate::wall_ms() / 1000) else {
        return snapshot;
    };
    if let (Some(credential), Some(server)) = (&snapshot.chatgpt_id, server) {
        snapshot.codex = verified_codex(&records, now, credential, &server, &directory);
    }
    snapshot.claude = plan(&records, "claude", "claude", now);
    snapshot
}
