//! What the service knows of the limits of an account. It asks the programs of the makers.
use opencode_kit::model;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(PartialEq)]
pub(super) enum Account {
    ChatGpt(String),
    Claude(String),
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
    /// When it was read, in seconds.
    pub usage: Option<(u64, Usage)>,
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
        let (at, usage) = self.usage.clone()?;
        let kept = Kept { account: account.id().to_owned(), at, usage };
        Some((account.family(), kept))
    }
}
impl Account {
    pub(super) fn id(&self) -> &str {
        match self {
            Account::ChatGpt(id) | Account::Claude(id) => id,
        }
    }
    pub(super) fn family(&self) -> &'static str {
        match self {
            Account::ChatGpt(_) => "chatgpt",
            Account::Claude(_) => "claude",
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
/// Seconds a reading of the service may have: this asks no more often than it shows.
const AGE: u64 = 25;
/// The programs of the makers take some seconds to start.
const LIMIT: std::time::Duration = std::time::Duration::from_secs(45);

/// The limits of an account, as the service read them, and when.
fn usage(told: &Value) -> Option<(u64, Usage)> {
    let windows = told["windows"].as_array()?.iter().filter_map(|own| {
        Some(Window {
            weekly: own["minutes"].as_u64()? >= 1440,
            used: own["used"].as_f64()? as f32,
            reset: own["reset"].as_u64(),
            scope: own["scope"].as_str().map(str::to_owned),
        })
    });
    let windows = windows.collect::<Vec<_>>();
    if windows.is_empty() {
        return None;
    }
    let plan = told["plan"].as_str().map(|own| match own {
        "promax" => "Pro Max".to_owned(),
        "prolite" => "Pro Lite".to_owned(),
        other => model::capitalize(other),
    });
    let free = &told["free"];
    let free_reset = free.is_object().then(|| FreeReset { expires: free["expires"].as_u64() });
    Some((told["at"].as_u64()?, Usage { plan, windows, free_reset }))
}

fn asked(target: &Target, server: &opencode_kit::client::Server) -> Option<(u64, Usage)> {
    let path = format!("/api/experimental/limits?age={AGE}");
    let told = opencode_kit::async_task::block_on_fast(server.get_within(&path, LIMIT)).ok()?;
    let accounts = told["data"].as_array()?;
    accounts.iter().find(|own| own["credentialID"] == target.account.id()).and_then(usage)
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
    let read = target
        .as_ref()
        .zip(server.as_ref())
        .and_then(|(selected, local)| asked(selected, local));
    Snapshot {
        profile: profile.trim().chars().take(80).collect(),
        target,
        usage: read,
    }
}
