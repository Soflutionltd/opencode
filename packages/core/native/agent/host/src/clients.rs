//! Text-only clients selected by the private launcher, never by request parameters.
use serde::Deserialize;
use serde_json::Value;
use std::{env, fs::File, io::Read, path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Claude,
    Codex,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Client {
    kind: Kind,
    #[serde(default, rename = "fileIdentity")]
    file_identity: bool,
    #[serde(skip)]
    verified: tokio::sync::Mutex<Option<Verified>>,
    executable: PathBuf,
    pub(super) account: Option<Account>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Account {
    pub id: String,
    pub directory: PathBuf,
}

const LIMIT: u64 = 4 * 1024 * 1024;

impl Client {
    pub(super) fn provider(&self) -> &'static str {
        match self.kind {
            Kind::Claude => "claude",
            Kind::Codex => "codex",
        }
    }

    pub fn valid(&self, provider: &str, model: &str) -> bool {
        let name = self.provider();
        let valid_identity = match &self.account {
            None => provider == name,
            Some(account) => {
                !account.id.is_empty()
                    && account.id.len() <= 64
                    && account
                        .id
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                    && provider == format!("{name}.{}", account.id)
                    && account.directory.is_dir()
                    && account
                        .directory
                        .canonicalize()
                        .is_ok_and(|dir| dir == account.directory)
            }
        };
        if (self.file_identity && !matches!(self.kind, Kind::Codex))
            || !cfg!(target_os = "macos")
            || !valid_identity
            || model != "default"
            || !self.executable.is_absolute()
            || self.executable.file_name().and_then(|n| n.to_str()) != Some(name)
            || !self.executable.is_file()
        {
            return false;
        }
        // Reject package-manager shell and JavaScript shims. The supervisor owns binary trust.
        let mut magic = [0; 4];
        File::open(&self.executable)
            .and_then(|mut file| file.read_exact(&mut magic))
            .is_ok()
            && matches!(
                u32::from_be_bytes(magic),
                0xcffaedfe | 0xcafebabe | 0xcafebabf
            )
    }

    fn command(&self, work: &std::path::Path) -> Result<Command, ()> {
        let mut command = Command::new(&self.executable);
        command
            .env_clear()
            .current_dir(work)
            .env("LANG", "en_US.UTF-8")
            .env("PATH", "/usr/bin:/bin")
            .env("TMPDIR", work)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(user) = env::var_os("USER") {
            command.env("USER", user);
        }
        let profile = self.account.as_ref().map(|account| &account.directory);
        if let Some(dir) = profile
            && (!dir.is_dir() || dir.canonicalize().map_err(|_| ())? != *dir)
        {
            return Err(());
        }
        match self.kind {
            Kind::Claude => {
                if let Some(directory) = profile {
                    command.env("CLAUDE_CONFIG_DIR", directory);
                }
                command
                    .env("HOME", env::var_os("HOME").ok_or(())?)
                    .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
                    .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")
                    .env("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1")
                    .env("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1")
                    .env("DISABLE_AUTOUPDATER", "1");
            }
            Kind::Codex => {
                let profile = match profile {
                    Some(directory) => directory.clone(),
                    None => PathBuf::from(env::var_os("CODEX_HOME").ok_or(())?),
                };
                if !profile.is_absolute() || !profile.is_dir() {
                    return Err(());
                }
                command
                    .env("HOME", work)
                    .env("CODEX_HOME", profile)
                    .env("CODEX_SQLITE_HOME", work)
                    .env("CODEX_LOG_DIR", work);
            }
        }

        Ok(command)
    }

    pub async fn answer(&self, messages: &[Value], check: &Check) -> Result<String, ()> {
        let response = self.execute(messages, check).await;
        if response.is_err() && self.file_identity {
            let mut slot = self.verified.lock().await;
            if slot
                .as_ref()
                .is_some_and(|entry| entry.check.revision == check.revision)
            {
                *slot = None;
            }
        }
        response
    }

    async fn execute(&self, messages: &[Value], check: &Check) -> Result<String, ()> {
        if messages.is_empty()
            || messages.iter().any(|message| {
                !matches!(message["role"].as_str(), Some("user" | "assistant"))
                    || !message["content"].is_string()
            })
        {
            return Err(());
        }
        let input = if messages.len() == 1 {
            messages[0]["content"].as_str().ok_or(())?.to_owned()
        } else {
            format!(
                "Answer the last user message in this JSON conversation. Use no tools.\n{}",
                serde_json::to_string(messages).map_err(|_| ())?
            )
        };
        if input.len() > LIMIT as usize {
            return Err(());
        }
        let work = tempfile::tempdir().map_err(|_| ())?;
        let mut command = self.command(work.path())?;
        match self.kind {
            Kind::Claude => command.args([
                "-p",
                "--safe-mode",
                "--no-session-persistence",
                "--strict-mcp-config",
                "--mcp-config",
                r#"{"mcpServers":{}}"#,
                "--tools",
                "",
                "--disable-slash-commands",
                "--setting-sources",
                "",
                "--system-prompt",
                "Answer the user directly. Use no tools.",
                "--output-format",
                "json",
            ]),
            Kind::Codex => {
                command.arg("exec");
                self.pin_store(&mut command);
                command.args([
                    "--ephemeral",
                    "--ignore-user-config",
                    "--skip-git-repo-check",
                    "--sandbox",
                    "read-only",
                    "--json",
                    "-c",
                    "history.persistence=\"none\"",
                    "-c",
                    "project_doc_max_bytes=0",
                    "-c",
                    "features.memories=false",
                    "-c",
                    "features.shell_tool=false",
                    "-c",
                    "features.unified_exec=false",
                    "-c",
                    "features.plugins=false",
                    "-c",
                    "web_search=\"disabled\"",
                    "-",
                ])
            }
        };
        tokio::time::timeout(Duration::from_secs(120), async {
            if self.revision()? != check.revision {
                return Err(());
            }
            let mut child = command.spawn().map_err(|_| ())?;
            let mut stdin = child.stdin.take().ok_or(())?;
            let mut stdout = child.stdout.take().ok_or(())?.take(LIMIT + 1);
            let mut bytes = Vec::new();
            tokio::try_join!(
                async move { stdin.write_all(input.as_bytes()).await },
                stdout.read_to_end(&mut bytes)
            )
            .map_err(|_| ())?;
            if bytes.len() > LIMIT as usize {
                eprintln!("ArcCode {} response exceeded size limit", self.provider());
                return Err(());
            }
            let status = child.wait().await.map_err(|_| ())?;
            if matches!(self.kind, Kind::Claude)
                && let Some(reason) = claude_failure(&bytes)
            {
                eprintln!("ArcCode claude rejected {reason}");
                return Err(());
            }
            if !status.success() {
                eprintln!(
                    "ArcCode {} client exit: {:?}",
                    self.provider(),
                    status.code()
                );
                return Err(());
            }
            self.kind.text(&bytes).inspect_err(|_| {
                eprintln!(
                    "ArcCode {} incomplete or unsupported client response",
                    self.provider()
                )
            })
        })
        .await
        .map_err(|_| eprintln!("ArcCode {} client timed out", self.provider()))?
    }
}

fn claude_failure(bytes: &[u8]) -> Option<&'static str> {
    #[derive(Deserialize)]
    struct Status<'a> {
        #[serde(rename = "type")]
        kind: &'a str,
        api_error_status: Option<u16>,
        is_error: Option<bool>,
    }
    let status: Status = serde_json::from_slice(bytes).ok()?;
    if status.kind != "result" {
        return None;
    }
    match status.api_error_status {
        Some(401) => Some("authentication"),
        Some(403) => Some("forbidden"),
        Some(429) => Some("rate-limit"),
        Some(529) => Some("overload"),
        Some(500..) => Some("server"),
        Some(400..) => Some("request"),
        _ if status.is_error == Some(true) => Some("client"),
        _ => None,
    }
}

impl Kind {
    fn text(&self, bytes: &[u8]) -> Result<String, ()> {
        let mut text = None;
        let mut complete = false;
        for line in bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
        {
            let event: Value = serde_json::from_slice(line).map_err(|_| ())?;
            match (self, event["type"].as_str()) {
                (Self::Claude, Some("result"))
                    if event["is_error"] == false
                        && event["api_error_status"]
                            .as_u64()
                            .is_none_or(|status| status < 400) =>
                {
                    text = event["result"].as_str().map(str::to_owned);
                    complete = true;
                }
                (Self::Codex, Some("item.completed" | "item.started")) => {
                    match event["item"]["type"].as_str() {
                        Some("agent_message") if event["type"] == "item.completed" => {
                            text = event["item"]["text"].as_str().map(str::to_owned);
                        }
                        Some("reasoning" | "agent_message") => (),
                        _ => return Err(()),
                    }
                }
                (Self::Codex, Some("turn.completed")) => complete = true,
                (Self::Codex, Some("thread.started" | "turn.started")) => (),
                _ => return Err(()),
            }
        }
        text.filter(|answer| complete && !answer.trim().is_empty())
            .ok_or(())
    }
}

impl Client {
    // Query only the authenticated identity. Never request a token or start a chat.
    async fn probe(&self) -> Result<Vec<u8>, ()> {
        use sha2::{Digest, Sha256};
        let work = tempfile::tempdir().map_err(|_| ())?;
        let mut command = self.command(work.path())?;
        let probe = async {
            let identity = match self.kind {
                Kind::Claude => {
                    let mut child = command
                        .args(["auth", "status", "--json"])
                        .stdin(Stdio::null())
                        .spawn()
                        .map_err(|_| ())?;
                    let mut bytes = Vec::new();
                    child
                        .stdout
                        .take()
                        .ok_or(())?
                        .take(65537)
                        .read_to_end(&mut bytes)
                        .await
                        .map_err(|_| ())?;
                    if bytes.len() > 65536 || !child.wait().await.map_err(|_| ())?.success() {
                        return Err(());
                    }
                    let account: Value = serde_json::from_slice(&bytes).map_err(|_| ())?;
                    if account["loggedIn"] != true {
                        return Err(());
                    }
                    fingerprint(&account, "orgId")?
                }
                Kind::Codex => {
                    command.arg("app-server");
                    self.pin_store(&mut command);
                    let mut child = command
                        .args(["--listen", "stdio://"])
                        .spawn()
                        .map_err(|_| ())?;
                    let mut input = child.stdin.take().ok_or(())?;
                    let mut output =
                        tokio::io::BufReader::new(child.stdout.take().ok_or(())?.take(1024 * 1024));
                    let initialize = serde_json::json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"arccode","version":env!("CARGO_PKG_VERSION")}}});
                    input
                        .write_all(format!("{initialize}\n").as_bytes())
                        .await
                        .map_err(|_| ())?;
                    response(&mut output, 1).await?;
                    input.write_all(b"{\"method\":\"initialized\"}\n{\"id\":2,\"method\":\"account/read\",\"params\":{\"refreshToken\":false}}\n").await.map_err(|_|())?;
                    let account = response(&mut output, 2).await?;
                    drop(input);
                    if account["account"]["type"] != "chatgpt" {
                        return Err(());
                    }
                    if tokio::time::timeout(Duration::from_millis(100), child.wait())
                        .await
                        .is_err()
                    {
                        child.kill().await.map_err(|_| ())?;
                    }
                    fingerprint(&account["account"], "workspaceName")?
                }
            };
            let mut hash = Sha256::new();
            hash.update(self.provider().as_bytes());
            hash.update(identity.as_bytes());
            Ok(hash.finalize().to_vec())
        };
        tokio::time::timeout(Duration::from_secs(30), probe)
            .await
            .map_err(|_| {
                eprintln!("ArcCode {} identity check timed out", self.provider());
            })?
    }
}

fn fingerprint(account: &Value, scope: &str) -> Result<String, ()> {
    let email = account["email"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(())?;
    Ok(serde_json::json!([email.to_ascii_lowercase(), account[scope]]).to_string())
}

async fn response(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
    id: u64,
) -> Result<Value, ()> {
    use tokio::io::AsyncBufReadExt;
    for _ in 0..64 {
        let mut line = String::new();
        if reader.read_line(&mut line).await.map_err(|_| ())? == 0 {
            return Err(());
        }
        let mut message: Value = serde_json::from_str(&line).map_err(|_| ())?;
        if message["id"] == id && message["result"].is_object() {
            return Ok(message["result"].take());
        }
    }
    Err(())
}

#[cfg(test)]
mod tests {
    use super::Kind;
    #[test]
    fn only_accept_complete_text_responses() {
        let message = r#"{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}"#;
        let stream = format!("{message}\n{{\"type\":\"turn.completed\"}}\n");
        assert!(Kind::Codex.text(message.as_bytes()).is_err());
        assert_eq!(Kind::Codex.text(stream.as_bytes()).as_deref(), Ok("ok"));
        let tool = r#"{"type":"item.started","item":{"type":"command_execution"}}"#;
        assert!(
            Kind::Codex
                .text(format!("{tool}\n{stream}").as_bytes())
                .is_err()
        );
        assert_eq!(
            Kind::Claude
                .text(br#"{"type":"result","is_error":false,"result":"ok"}"#)
                .as_deref(),
            Ok("ok")
        );
        assert!(
            Kind::Claude
                .text(br#"{"type":"result","is_error":true,"result":"failure"}"#)
                .is_err()
        );
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Revision {
    device: u64,
    inode: u64,
    size: u64,
    changed: (i64, i64),
    modified: (i64, i64),
}

impl Revision {
    fn read(path: &std::path::Path) -> Result<Self, ()> {
        use std::os::unix::fs::MetadataExt;
        // Follow profile symlinks. No credential bytes are opened by the server.
        let file = path.metadata().map_err(|_| ())?;
        if !file.is_file() || file.len() == 0 {
            return Err(());
        }
        Ok(Self {
            device: file.dev(),
            inode: file.ino(),
            size: file.len(),
            changed: (file.ctime(), file.ctime_nsec()),
            modified: (file.mtime(), file.mtime_nsec()),
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Check {
    pub signature: [u8; 32],
    revision: Option<[Revision; 2]>,
}

struct Verified {
    check: Check,
    started: std::time::Instant,
}

impl Verified {
    fn matches(&self, revision: Option<[Revision; 2]>) -> bool {
        revision.is_some()
            && self.check.revision == revision
            && self.started.elapsed() < Duration::from_secs(30)
    }
}

impl Client {
    fn pin_store(&self, command: &mut Command) {
        if self.file_identity {
            command.args(["-c", r#"cli_auth_credentials_store="file""#]);
        }
    }

    fn revision(&self) -> Result<Option<[Revision; 2]>, ()> {
        if !self.file_identity {
            return Ok(None);
        }
        let profile = match &self.account {
            Some(account) => account.directory.clone(),
            None => PathBuf::from(env::var_os("CODEX_HOME").ok_or(())?),
        };
        Ok(Some([
            Revision::read(&profile.join("auth.json"))?,
            Revision::read(&self.executable)?,
        ]))
    }

    pub(super) async fn identity(&self) -> Result<Check, ()> {
        let start = std::time::Instant::now();
        let mut slot = if self.file_identity {
            Some(self.verified.lock().await)
        } else {
            None
        };
        let revision = self.revision()?;
        let (check, origin) = if let Some(record) = slot.as_deref().and_then(Option::as_ref)
            && record.matches(revision)
        {
            (record.check, "reuse")
        } else {
            if let Some(cache) = slot.as_deref_mut() {
                *cache = None;
            }
            let started = std::time::Instant::now();
            let signature = self.probe().await?.try_into().map_err(|_| ())?;
            if self.revision()? != revision {
                return Err(());
            }
            let check = Check {
                signature,
                revision,
            };
            if let Some(cache) = slot.as_deref_mut() {
                *cache = Some(Verified { check, started });
            }
            (check, "probe")
        };
        if env::var_os("ARCCODE_ACCOUNT_TIMING").is_some() {
            eprintln!(
                "account {} {origin} {}us",
                self.provider(),
                start.elapsed().as_micros()
            );
        }
        Ok(check)
    }
}

#[cfg(test)]
mod revisions {
    use super::{Check, Revision, Verified};
    use std::{
        fs,
        time::{Duration, Instant},
    };

    #[test]
    fn rejects_api_errors_even_if_the_cli_claims_success() {
        let reply=br#"{"type":"result","is_error":false,"api_error_status":429,"result":"untrusted text"}"#;
        assert_eq!(super::claude_failure(reply), Some("rate-limit"));
        assert!(super::Kind::Claude.text(reply).is_err());
    }

    #[test]
    fn only_a_current_file_profile_can_reuse_a_probe() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample");
        let link = dir.path().join("profile");
        fs::write(&file, b"alpha").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let read = || Some([Revision::read(&link).unwrap(); 2]);
        let mut verified = Verified {
            check: Check {
                signature: [0; 32],
                revision: read(),
            },
            started: Instant::now(),
        };
        assert!(verified.matches(read()));
        assert!(!verified.matches(None));
        verified.started -= Duration::from_secs(31);
        assert!(!verified.matches(read()));
        verified.started = Instant::now();
        let replacement = dir.path().join("replacement");
        fs::write(&replacement, b"bravo").unwrap();
        fs::rename(replacement, &file).unwrap();
        assert!(!verified.matches(read()));
        fs::remove_file(file).unwrap();
        assert!(Revision::read(&link).is_err());
    }
}
