use super::{BROWSER, Context, INTERNAL, Reply, catalog, private_dir, read_optional, write};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::time::{sleep, timeout};

fn executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

pub fn launcher(ctx: &Context) -> Option<Value> {
    let bundle = ctx.bin.parent()?.join("Resources/Rocketwright");
    let dirs = if bundle.is_dir() {
        if !executable(&bundle.join("bin/node")) || !bundle.join("dist/cli.js").is_file() {
            return None;
        }
        vec![bundle]
    } else {
        vec![
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
            ctx.home.join(".local/bin"),
        ]
    };
    let dir = dirs
        .into_iter()
        .find(|d| executable(&d.join("rocketwright")))?;
    Some(json!({"command":dir.join("rocketwright"),"args":[],"env":{
        "HOME":ctx.home,"PATH":format!("{}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin",dir.display()),"SOFLUTION_AUTO_UPDATE":"0"
    }}))
}

fn command(ctx: &Context, client: bool) -> Reply<Command> {
    let mut cmd = Command::new(ctx.bin.join("McpHub"));
    cmd.arg(if client { "client" } else { "stdio" })
        .env_clear()
        .env("MCPHUB_AUTO_UPDATE", "0");
    if INTERNAL {
        cmd.current_dir(&ctx.home).env("HOME", &ctx.home).env(
            "PATH",
            "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        );
        return Ok(cmd);
    }
    let project = ctx.project.as_ref().ok_or("folder")?;
    let home = project.join("hub");
    let agents = home.join("agents");
    let notes = project.join("notes");
    private_dir(&agents)?;
    private_dir(&notes)?;
    let mut servers = serde_json::Map::new();
    for item in ctx.items().filter(|i| i.kind == "mcp" && !i.disabled) {
        if item.source == BROWSER {
            if item.name == "rocketwright"
                && let Some(spec) = launcher(ctx)
            {
                servers.insert(item.name.clone(), spec);
            }
        } else if !matches!(
            item.name.to_ascii_lowercase().as_str(),
            "memorypilot" | "mcphub"
        ) {
            servers.insert(item.name.clone(),json!({"url":item.source,"auth":if item.access.as_deref()==Some("oauth"){"oauth"}else{"none"}}));
        }
    }
    if ctx.global.memory && ctx.local.memory {
        servers.insert("MemoryPilot".into(),json!({"command":ctx.bin.join("MemoryPilot"),"args":[],"cwd":notes,
            "env":{"HOME":notes,"MEMORYPILOT_HOME":notes,"MEMORYPILOT_DB":notes.join("notes.sqlite"),"MEMORYPILOT_RELAY":"off","MEMORYPILOT_AUTO_UPDATE":"0"}}));
    }
    let serialized = json!({"mcpServers":servers});
    let prior = read_optional(&home.join("config.json"))?;
    if prior
        .as_deref()
        .map(serde_json::from_str::<Value>)
        .transpose()
        .map_err(|_| "settings")?
        .as_ref()
        != Some(&serialized)
    {
        write(&home, "config.json", serialized.to_string().as_bytes())?;
    }
    let key = project
        .file_name()
        .and_then(|k| k.to_str())
        .ok_or("folder")?;
    cmd.current_dir(&home)
        .env("HOME", &home)
        .env("MCPHUB_HOME", &home)
        .env("MCPHUB_AGENTS_DIR", agents)
        .env("MCPHUB_VAULT_SERVICE", format!("ArcCode-{key}"))
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    Ok(cmd)
}

struct Pipe {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    child: tokio::process::Child,
}
impl Pipe {
    fn start(mut cmd: Command) -> Reply<Self> {
        let mut child = cmd
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "connect")?;
        Ok(Self {
            input: child.stdin.take().ok_or("connect")?,
            output: BufReader::new(child.stdout.take().ok_or("connect")?),
            child,
        })
    }
    async fn send(&mut self, message: Value) -> Reply<()> {
        self.input
            .write_all(format!("{message}\n").as_bytes())
            .await
            .map_err(|_| "connect")
    }
    async fn receive(&mut self, id: u64) -> Reply<Value> {
        loop {
            let mut line = Vec::new();
            (&mut self.output)
                .take(4 * 1024 * 1024)
                .read_until(b'\n', &mut line)
                .await
                .map_err(|_| "connect")?;
            if !line.ends_with(b"\n") {
                return Err("connect");
            }
            let msg: Value = serde_json::from_slice(&line).map_err(|_| "connect")?;
            if msg["id"] != id {
                continue;
            }
            if msg.get("error").is_some() || msg["result"]["isError"] == true {
                return Err("connect");
            }
            return msg.get("result").cloned().ok_or("connect");
        }
    }
    async fn initialize(&mut self) -> Reply<()> {
        self.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"ArcCode","version":env!("CARGO_PKG_VERSION")}
        }})).await?;
        self.receive(1).await?;
        self.send(json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}))
            .await
    }
    async fn call(&mut self, id: u64, args: Value) -> Reply<String> {
        self.send(json!({"jsonrpc":"2.0","method":"tools/call","id":id,"params":{"name":"mcphub_call","arguments":args}})).await?;
        self.receive(id).await?["content"][0]["text"]
            .as_str()
            .map(str::to_owned)
            .ok_or("connect")
    }
    async fn close(mut self) {
        drop(self.input);
        if timeout(Duration::from_millis(300), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
        }
    }
}

pub async fn catalog(ctx: &Context) -> Reply<String> {
    timeout(Duration::from_secs(8), async {
        let mut pipe = Pipe::start(command(ctx, true)?)?;
        pipe.initialize().await?;
        let reply = pipe
            .call(
                2,
                json!({"server":"mcphub","tool":"skills_list","arguments":{},"raw":true}),
            )
            .await;
        pipe.close().await;
        reply
    })
    .await
    .map_err(|_| "catalog")?
}

pub async fn browser(ctx: &Context) -> Reply<Value> {
    if INTERNAL {
        let servers = catalog::servers(&ctx.home)?;
        let Some(entry) = servers.iter().find(|i| i["name"] == "rocketwright") else {
            return Ok(json!({"status":"unconfigured"}));
        };
        if entry["disabled"] == true {
            return Ok(json!({"status":"disabled"}));
        }
    } else {
        if ctx.project.is_none() {
            return Err("folder");
        }
        let Some(item) = ctx
            .items()
            .find(|i| i.kind == "mcp" && i.name == "rocketwright" && i.source == BROWSER)
        else {
            return Ok(json!({"status":"unconfigured"}));
        };
        if item.disabled {
            return Ok(json!({"status":"disabled"}));
        }
        if launcher(ctx).is_none() {
            return Ok(json!({"status":"launcher"}));
        }
    }
    let cmd = command(ctx, false)?;
    let response = timeout(Duration::from_secs(12), async {
        let mut pipe = Pipe::start(cmd)?;
        pipe.initialize().await?;
        let reply = pipe
            .call(
                2,
                json!({"server":"rocketwright","tool":"fl_extension","arguments":{"tabs":false}}),
            )
            .await;
        pipe.close().await;
        reply
    })
    .await;
    let Ok(Ok(text)) = response else {
        return Ok(json!({"status":"unknown"}));
    };
    Ok(browser_status(&text))
}

fn browser_status(text: &str) -> Value {
    let connected =
        Regex::new(r"^[A-Za-z0-9._-]+: Extension connected \(").expect("profile pattern");
    let profiles = text.lines().filter(|s| connected.is_match(s)).count();
    if profiles > 0 {
        return json!({"status":"connected","profiles":profiles});
    }
    if text.lines().any(|s| s == "No user browser connected.") {
        return json!({"status":"offline"});
    }
    json!({"status":"unknown"})
}

pub async fn connect(ctx: &Context, name: &str) -> Reply<Value> {
    if !ctx
        .items()
        .any(|i| i.kind == "mcp" && i.name == name && !i.disabled)
    {
        return Err("name");
    }
    let cmd = command(ctx, false)?;
    timeout(Duration::from_secs(310), async {
        let mut pipe = Pipe::start(cmd)?;
        pipe.initialize().await?;
        let mut id = 2;
        loop {
            let args = if id == 2 {
                json!({"server":"mcphub","tool":"connect","arguments":{"name":name}})
            } else {
                json!({"server":"mcphub","tool":"ready","arguments":{"server":name}})
            };
            let reply: Value =
                serde_json::from_str(&pipe.call(id, args).await?).map_err(|_| "connect")?;
            if reply["status"] == "ready" {
                pipe.close().await;
                return Ok(json!({"connected":true}));
            }
            if reply["ok"] != true {
                return Err("connect");
            }
            sleep(Duration::from_secs(2)).await;
            id += 1;
        }
    })
    .await
    .map_err(|_| "connect")?
}

#[derive(Deserialize, serde::Serialize)]
struct Notes {
    items: Vec<String>,
    total: usize,
}

pub async fn notes(ctx: &Context, dir: &Path, offset: usize) -> Reply<Value> {
    let notes = dir.join("notes");
    let file = notes.join("notes.sqlite");
    if !file.try_exists().map_err(|_| "notes")? {
        return Ok(json!({"items":[],"total":0}));
    }
    let mut cmd = Command::new(ctx.bin.join("MemoryPilot"));
    cmd.arg("--settings")
        .current_dir(&notes)
        .env_clear()
        .env("HOME", &notes)
        .env("MEMORYPILOT_HOME", &notes)
        .env("MEMORYPILOT_DB", file);
    timeout(Duration::from_secs(15), async {
        let mut pipe = Pipe::start(cmd)?;
        pipe.send(json!({"id":1,"method":"list","params":{"offset":offset}}))
            .await?;
        let page: Notes = serde_json::from_value(pipe.receive(1).await?).map_err(|_| "notes")?;
        pipe.close().await;
        Ok(json!(page))
    })
    .await
    .map_err(|_| "notes")?
}
