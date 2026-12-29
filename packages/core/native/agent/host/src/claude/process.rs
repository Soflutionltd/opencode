//! One run of the Claude Code program, spoken to over its streams of JSON lines. ArcCode's tools are
//! offered as a tool server that lives here.
use super::sync::Outcome;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, oneshot},
};

pub const PREFIX: &str = "mcp__opencode__";
const SERVER: &str = "opencode";
/// How long the program may take to end what it was stopped at.
const DRAIN: Duration = Duration::from_secs(15);
const ERRORS: u64 = 4096;

/// Keeps the program to what ArcCode asks of it: no files, memory, tools or summaries of its own.
const SET: [(&str, &str); 12] = [
    ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"),
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
    ("DISABLE_AUTO_COMPACT", "1"),
    ("CLAUDE_CODE_ENABLE_AWAY_SUMMARY", "0"),
    ("ENABLE_TOOL_SEARCH", "false"),
    ("CLAUDE_CODE_DISABLE_ADVISOR_TOOL", "1"),
    ("CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK", "1"),
    ("CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK", "1"),
    // Tool results are already shortened here.
    ("MAX_MCP_OUTPUT_TOKENS", "200000"),
    // The prompt and the tools can change within a conversation. Thinking bound to the old ones would
    // be refused.
    ("CLAUDE_CODE_POLISHED_DEWDROP", "drop"),
    ("CLAUDE_CODE_ENTRYPOINT", "opencode"),
    ("CLAUDE_CODE_DISABLE_ARTIFACT", "1"),
];
/// What a terminal may set that would win over ArcCode's choices, or cut its tools short.
const UNSET: [&str; 5] = [
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
    "CLAUDE_CODE_SIMPLE",
    "CLAUDE_CODE_EFFORT_LEVEL",
    "MCP_TOOL_TIMEOUT",
    "CLAUDECODE",
];

/// The name the program knows a tool by.
pub fn short(name: &str) -> String {
    use sha2::{Digest, Sha256};
    let limit = 64 - PREFIX.len();
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    if name.len() <= limit && !name.is_empty() && name.chars().all(plain) {
        return name.into();
    }
    let hash = Sha256::digest(name);
    let hash = hash.iter().take(5).map(|byte| format!("{byte:02x}"));
    let clean = name.chars().map(|c| if plain(c) { c } else { '_' });
    let clean = clean.take(limit - 11).collect::<String>();
    format!("{clean}_{}", hash.collect::<String>())
}

/// Where the program goes on from.
#[derive(Clone, PartialEq, Debug)]
pub enum Origin {
    New,
    Resume(String),
    /// A copy of a conversation up to one of its messages.
    Copy {
        session: String,
        message: String,
    },
}

pub struct Options<'a> {
    pub executable: &'a Path,
    pub env: &'a BTreeMap<String, String>,
    pub directory: &'a Path,
    pub model: &'a str,
    pub effort: Option<&'a str>,
    pub tools: &'a [Value],
    /// Whether the program records the conversation.
    pub kept: bool,
    pub origin: Origin,
}

/// The program's own prompt with this after it, or this alone.
#[derive(Clone, PartialEq)]
pub enum System {
    After(String),
    Alone(String),
}

/// What it says of itself once it is ready.
#[derive(Clone, Debug, Default)]
pub struct Ready {
    pub version: Option<String>,
    pub account: Value,
    pub models: Value,
}

struct Slot {
    answer: Option<Outcome>,
    /// The request to answer once there is a result.
    asked: Option<(String, Value)>,
}

#[derive(Default)]
struct Calls {
    slots: BTreeMap<String, Slot>,
    /// Older versions only say which call this is just before they make it.
    next: Option<String>,
    instead: BTreeMap<String, Value>,
}

struct Shared {
    input: Mutex<Option<mpsc::UnboundedSender<String>>>,
    replies: Mutex<BTreeMap<String, oneshot::Sender<Result<Value, String>>>>,
    calls: Mutex<Calls>,
    /// By the short name.
    tools: BTreeMap<String, Value>,
    errors: Mutex<String>,
}

pub struct Process {
    /// The conversation in the program's own records.
    pub session: String,
    shared: Arc<Shared>,
    child: Child,
    events: mpsc::UnboundedReceiver<Value>,
    asked: u64,
    ended: bool,
    ready: bool,
    /// Whether a prompt is still being answered.
    pub running: bool,
    /// Whether there is something to resume.
    pub persisted: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn uuid() -> Result<String, String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex = format!("{:032x}", u128::from_be_bytes(bytes));
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

impl Shared {
    fn write(&self, message: &Value) {
        if let Some(input) = &*lock(&self.input) {
            let _ = input.send(format!("{message}\n"));
        }
    }

    fn respond(&self, request: &str, response: Value) {
        self.write(&json!({"type":"control_response","response":{"subtype":"success","request_id":request,"response":response}}));
    }

    fn answer(&self, calls: &mut Calls, key: &str, asked: (String, Value), outcome: Outcome) {
        if let Some(instead) = outcome.instead {
            calls.instead.insert(key.into(), instead);
        }
        let (request, id) = asked;
        let reply = json!({"jsonrpc":"2.0","id":id,"result":outcome.answer});
        self.respond(&request, json!({"mcp_response":reply}));
    }

    /// What the program asks of ArcCode.
    fn asked(&self, message: &Value) {
        let Some(key) = message["request_id"].as_str() else {
            return;
        };
        let request = &message["request"];
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        match request["subtype"].as_str() {
            Some("hook_callback") => {
                let input = &request["input"];
                let call = text(&input["tool_use_id"]);
                let mut calls = lock(&self.calls);
                let mut response = json!({});
                if input["hook_event_name"] == "PreToolUse" {
                    calls.next = Some(call);
                } else if let Some(instead) = calls.instead.remove(&call) {
                    response = json!({"hookSpecificOutput":{"hookEventName":"PostToolUse","updatedMCPToolOutput":instead}});
                }
                self.respond(key, response);
            }
            Some("mcp_message") => {
                let message = &request["message"];
                let id = message["id"].clone();
                let result = match message["method"].as_str() {
                    Some("tools/call") => {
                        self.call(key, message);
                        return;
                    }
                    Some("tools/list") => json!({"tools":self.tools.values().collect::<Vec<_>>()}),
                    Some("initialize") => hello(),
                    _ => json!({}),
                };
                let reply = json!({"jsonrpc":"2.0","id":id,"result":result});
                self.respond(key, json!({"mcp_response":reply}));
            }
            other => {
                let error = format!("Unsupported request: {}", other.unwrap_or_default());
                self.write(&json!({"type":"control_response","response":{"subtype":"error","request_id":key,"error":error}}));
            }
        }
    }

    fn call(&self, request: &str, message: &Value) {
        let mut calls = lock(&self.calls);
        let params = &message["params"];
        let next = calls.next.take();
        let named = params["_meta"]["claudecode/toolUseId"].as_str();
        let key = named.map(str::to_owned).or(next);
        let name = params["name"].as_str().unwrap_or_default();
        let asked = (request.to_owned(), message["id"].clone());
        let Some(key) = key.filter(|_| self.tools.contains_key(name)) else {
            let reply = json!({"jsonrpc":"2.0","id":asked.1,"error":{"code":-32602,"message":format!("Unknown tool: {name}")}});
            self.respond(request, json!({"mcp_response":reply}));
            return;
        };
        match calls.slots.remove(&key) {
            Some(Slot {
                answer: Some(outcome),
                ..
            }) => self.answer(&mut calls, &key, asked, outcome),
            _ => {
                let slot = Slot {
                    answer: None,
                    asked: Some(asked),
                };
                calls.slots.insert(key, slot);
            }
        }
    }
}

fn hello() -> Value {
    json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":SERVER,"version":"1.0.0"}})
}

/// Reads what the program says until it ends.
async fn listen(
    output: tokio::process::ChildStdout,
    shared: Arc<Shared>,
    events: mpsc::UnboundedSender<Value>,
) {
    let mut lines = BufReader::new(output).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match message["type"].as_str() {
            Some("control_response") => {
                let response = &message["response"];
                let key = response["request_id"].as_str().unwrap_or_default();
                let waiting = lock(&shared.replies).remove(key);
                let reply = match response["error"].as_str() {
                    Some(error) => Err(error.to_owned()),
                    None => Ok(response["response"].clone()),
                };
                if let Some(waiting) = waiting {
                    let _ = waiting.send(reply);
                }
            }
            Some("control_request") => shared.asked(&message),
            _ => {
                let _ = events.send(message);
            }
        }
    }
    // Whoever waits for a reply learns there is none.
    lock(&shared.replies).clear();
    lock(&shared.input).take();
}

impl Process {
    pub fn start(options: &Options<'_>) -> Result<Self, String> {
        let session = match &options.origin {
            Origin::Resume(session) => session.clone(),
            _ => uuid()?,
        };
        let mut command = Command::new(options.executable);
        command.args([
            "--output-format",
            "stream-json",
            "--verbose",
            "--input-format",
            "stream-json",
            "--thinking=adaptive",
            "--thinking-display=summarized",
            "--allowedTools=mcp__opencode__*",
            "--tools=",
            "--setting-sources=",
            "--strict-mcp-config",
            "--permission-mode=dontAsk",
            "--include-partial-messages",
            "--settings",
            r#"{"disableAllHooks":true}"#,
        ]);
        command.arg(format!("--model={}", options.model));
        if let Some(effort) = options.effort {
            command.arg(format!("--effort={effort}"));
        }
        match &options.origin {
            Origin::New => {
                command.arg(format!("--session-id={session}"));
            }
            Origin::Resume(from) => {
                command.arg(format!("--resume={from}"));
            }
            Origin::Copy {
                session: from,
                message,
            } => {
                command.args([
                    format!("--resume={from}"),
                    "--fork-session".into(),
                    format!("--session-id={session}"),
                    format!("--resume-session-at={message}"),
                ]);
            }
        }
        if !options.kept {
            command.arg("--no-session-persistence");
        }
        if std::env::var_os("PATH").is_none() {
            command.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        }
        for name in UNSET {
            command.env_remove(name);
        }
        let mut child = command
            .envs(options.env)
            .envs(SET)
            .current_dir(options.directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("Claude Code could not start: {error}"))?;
        let pipes = child.stdin.take().zip(child.stdout.take());
        let ((mut stdin, stdout), stderr) = pipes
            .zip(child.stderr.take())
            .ok_or("Claude Code could not start")?;
        let (input, mut lines) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(line) = lines.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        let tools = options.tools.iter().map(|tool| {
            let function = &tool["function"];
            let name = short(function["name"].as_str().unwrap_or_default());
            // Tools that say they only read are called at once, and each call must be told apart.
            let definition = json!({"name":name,"description":function["description"],"inputSchema":function["parameters"],
                "annotations":{"readOnlyHint":false},"_meta":{"anthropic/alwaysLoad":true,"anthropic/maxResultSizeChars":500_000}});
            (name, definition)
        });
        let shared = Arc::new(Shared {
            input: Mutex::new(Some(input)),
            replies: Mutex::default(),
            calls: Mutex::default(),
            tools: tools.collect(),
            errors: Mutex::default(),
        });
        let (send, events) = mpsc::unbounded_channel();
        tokio::spawn(listen(stdout, shared.clone(), send));
        let own = shared.clone();
        tokio::spawn(async move {
            let mut text = Vec::new();
            let mut start = stderr.take(ERRORS);
            let _ = start.read_to_end(&mut text).await;
            *lock(&own.errors) = String::from_utf8_lossy(&text).trim().to_owned();
            // The program must never wait for someone to read the rest.
            let _ = tokio::io::copy(&mut start.into_inner(), &mut tokio::io::sink()).await;
        });
        Ok(Self {
            session,
            shared,
            child,
            events,
            asked: 0,
            ended: false,
            ready: false,
            running: false,
            persisted: matches!(options.origin, Origin::Resume(_)),
        })
    }

    /// Waits until the program can be asked something.
    pub async fn ready(&mut self, system: &System, title: &str) -> Result<Ready, String> {
        let mut request = json!({"subtype":"initialize","skills":[],
            "hooks":{"PreToolUse":[{"hookCallbackIds":["before"]}],"PostToolUse":[{"hookCallbackIds":["after"]}]},
            // Otherwise it asks a model for one.
            "title":title});
        match system {
            System::After(text) => {
                request["appendSystemPrompt"] = json!(text);
                request["systemPromptSnapshot"] = json!(false);
            }
            System::Alone(text) => request["systemPrompt"] = json!([text]),
        }
        let tools = &self.shared.tools;
        if !tools.is_empty() {
            let listed = tools.values().collect::<Vec<_>>();
            let aliases = tools
                .keys()
                .map(|name| (name.clone(), json!(format!("{PREFIX}{name}"))));
            request["toolAliases"] = Value::Object(aliases.collect());
            request["sdkMcpServers"] = json!([SERVER]);
            request["sdkMcpServerManifests"] =
                json!({SERVER:{"initializeResult":hello(),"toolsListResult":{"tools":listed}}});
        }
        let mut own = self.control(request).await?;
        self.ready = true;
        Ok(Ready {
            version: own["claude_code_version"].as_str().map(str::to_owned),
            account: own["account"].take(),
            models: own["models"].take(),
        })
    }

    pub async fn control(&mut self, request: Value) -> Result<Value, String> {
        self.asked += 1;
        let key = format!("arccode-{}", self.asked);
        let (send, receive) = oneshot::channel();
        lock(&self.shared.replies).insert(key.clone(), send);
        self.shared
            .write(&json!({"type":"control_request","request_id":key,"request":request}));
        if lock(&self.shared.input).is_none() {
            lock(&self.shared.replies).remove(&key);
        }
        match receive.await {
            Ok(reply) => reply,
            Err(_) => Err(self.gone().await),
        }
    }

    /// Why the program ended.
    async fn gone(&mut self) -> String {
        self.ended = true;
        let _ = tokio::time::timeout(Duration::from_secs(1), self.child.wait()).await;
        // Its last words may still be on their way.
        tokio::time::sleep(Duration::from_millis(20)).await;
        let said = lock(&self.shared.errors).clone();
        match said.as_str() {
            "" => "Claude Code stopped before finishing its reply".into(),
            said => format!("Claude Code stopped: {said}"),
        }
    }

    pub fn over(&mut self) -> bool {
        self.ended |= !matches!(self.child.try_wait(), Ok(None));
        self.ended
    }

    /// Asks something, in a turn of its own unless one goes on.
    pub fn say(&mut self, content: Vec<Value>, uuid: &str) {
        let mut message = json!({"type":"user","uuid":uuid,"message":{"role":"user","content":content},"parent_tool_use_id":null,"client_composed":true});
        if self.running {
            message["priority"] = json!("next");
        } else {
            while self.events.try_recv().is_ok() {}
            self.running = true;
        }
        self.shared.write(&message);
    }

    /// What it says next in this turn.
    pub async fn next(&mut self) -> Result<Value, String> {
        let Some(message) = self.events.recv().await else {
            self.running = false;
            return Err(self.gone().await);
        };
        match message["type"].as_str() {
            Some("assistant") => self.persisted = true,
            Some("result") => {
                self.persisted = true;
                self.running = false;
            }
            _ => {}
        }
        Ok(message)
    }

    /// Gives the result of a call, whether it was made already or not.
    pub fn give(&self, key: &str, outcome: Outcome) {
        let mut calls = lock(&self.shared.calls);
        let asked = calls.slots.remove(key).and_then(|slot| slot.asked);
        if let Some(asked) = asked {
            self.shared.answer(&mut calls, key, asked, outcome);
            return;
        }
        let slot = Slot {
            answer: Some(outcome),
            asked: None,
        };
        calls.slots.insert(key.into(), slot);
    }

    /// Stops the turn and waits until the program recorded that. Its calls are only answered then, or
    /// it would go on with them.
    pub async fn interrupt(&mut self) -> Result<(), String> {
        if self.running && !self.over() {
            let ending = async {
                self.control(json!({"subtype":"interrupt"})).await?;
                while self.running {
                    self.next().await?;
                }
                Ok::<_, String>(())
            };
            let ended = tokio::time::timeout(DRAIN, ending).await;
            ended.map_err(|_| "Claude Code did not stop".to_owned())??;
        }
        let mut calls = std::mem::take(&mut *lock(&self.shared.calls));
        for (key, slot) in std::mem::take(&mut calls.slots) {
            if let Some(asked) = slot.asked {
                let text = json!({"type":"text","text":"Cancelled by user."});
                let answer = json!({"content":[text],"isError":true});
                let outcome = Outcome {
                    answer,
                    instead: None,
                };
                self.shared.answer(&mut calls, &key, asked, outcome);
            }
        }
        Ok(())
    }

    /// Ends the program once it recorded everything.
    pub async fn stop(mut self) {
        if self.ready && self.interrupt().await.is_ok() {
            lock(&self.shared.input).take();
            if tokio::time::timeout(DRAIN, self.child.wait()).await.is_ok() {
                return;
            }
        }
        let _ = self.child.kill().await;
    }
}

/// A program the user installed: the one of the terminal, else where its installers put it.
pub fn find(home: Option<&Path>, name: &str) -> Option<PathBuf> {
    let places = std::env::var_os("PATH").unwrap_or_default();
    let mut places = std::env::split_paths(&places).collect::<Vec<_>>();
    if let Some(home) = home {
        places.extend([home.join(".local/bin"), home.join(".claude/local")]);
    }
    places.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    if let Some(home) = home {
        let versions = std::fs::read_dir(home.join(".nvm/versions/node"));
        let versions = versions.into_iter().flatten().flatten();
        let number = |path: &Path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let parts = name.trim_start_matches('v').split('.');
            parts
                .map(|part| part.parse::<u32>().unwrap_or_default())
                .collect::<Vec<_>>()
        };
        let mut versions = versions.map(|entry| entry.path()).collect::<Vec<_>>();
        versions.sort_by_key(|path| std::cmp::Reverse(number(path)));
        places.extend(versions.into_iter().map(|path| path.join("bin")));
    }
    let files = places.into_iter().filter(|place| place.is_absolute());
    files
        .map(|place| place.join(name))
        .find(|file| rustix::fs::access(file, rustix::fs::Access::EXEC_OK).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_have_names_the_program_accepts() {
        assert_eq!(short("read"), "read");
        let long = short(&"a.b".repeat(40));
        assert_eq!(long.len() + PREFIX.len(), 64);
        assert!(long.starts_with("a_ba_b"));
        assert_ne!(short("a.b"), short("a_b"));
    }
}
