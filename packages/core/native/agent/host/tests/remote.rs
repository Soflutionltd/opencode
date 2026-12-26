//! Direct provider connections against a local Anthropic Messages endpoint.
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const KEY: &str = "fixture-provider-key";
const PASSWORD: &str = "fixture-launch-password-0123456789abcdef";

static STOLEN: AtomicBool = AtomicBool::new(false);

type Log = Arc<Mutex<Vec<Value>>>;

fn sse(events: &[Value]) -> Response {
    let body = events
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect::<String>();
    ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
}

fn reply(blocks: &[(Value, Value)], stop: &str) -> Response {
    let mut events = vec![
        json!({"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"m","usage":{"input_tokens":1,"output_tokens":1}}}),
    ];
    for (index, (start, delta)) in blocks.iter().enumerate() {
        events.push(json!({"type":"content_block_start","index":index,"content_block":start}));
        for piece in delta.as_array().unwrap() {
            events.push(json!({"type":"content_block_delta","index":index,"delta":piece}));
        }
        events.push(json!({"type":"content_block_stop","index":index}));
    }
    events.push(
        json!({"type":"message_delta","delta":{"stop_reason":stop},"usage":{"output_tokens":2}}),
    );
    events.push(json!({"type":"message_stop"}));
    sse(&events)
}

fn text(value: &str) -> (Value, Value) {
    (
        json!({"type":"text","text":""}),
        json!([{"type":"text_delta","text":value}]),
    )
}

fn call(id: &str, word: &str) -> (Value, Value) {
    (
        json!({"type":"tool_use","id":id,"name":"count","input":{}}),
        json!([{"type":"input_json_delta","partial_json":json!({"word":word}).to_string()}]),
    )
}

async fn provider(State(log): State<Log>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    assert_eq!(headers["x-api-key"], KEY);
    let seen = {
        let mut log = log.lock().unwrap();
        log.push(body.clone());
        log.len()
    };
    let messages = body["messages"].as_array().unwrap();
    let prompt = messages
        .iter()
        .rev()
        .find_map(|message| match &message["content"] {
            Value::String(text) => Some(text.as_str()),
            parts => parts
                .as_array()?
                .iter()
                .find_map(|part| part["text"].as_str()),
        })
        .unwrap();
    let last = messages.last().unwrap();
    if last["content"][0]["type"] == "tool_result" {
        return reply(&[text("done")], "end_turn");
    }
    match prompt {
        "tools" => reply(
            &[
                (
                    json!({"type":"thinking","thinking":"","signature":""}),
                    json!([{"type":"thinking_delta","thinking":"plan"},{"type":"signature_delta","signature":"signed"}]),
                ),
                text("Counting"),
                call("call_a", "alpha"),
                call("call_b", "be"),
            ],
            "tool_use",
        ),
        "throttled" if seen < 3 => (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "0")],
            Json(json!({"type":"error","error":{"type":"rate_limit_error","message":"slow down"}})),
        )
            .into_response(),
        "denied" => (
            StatusCode::UNAUTHORIZED,
            Json(json!({"type":"error","error":{"type":"authentication_error","message":format!("bad key {KEY}")}})),
        )
            .into_response(),
        "redirect" => (
            StatusCode::TEMPORARY_REDIRECT,
            [(header::LOCATION, "/stolen")],
        )
            .into_response(),
        "cut" => sse(&[
            json!({"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"m","usage":{"input_tokens":1,"output_tokens":1}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"partial"}}),
        ]),
        _ => reply(&[text("hello")], "end_turn"),
    }
}

struct Server {
    process: Child,
    base: String,
    http: reqwest::Client,
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.process.stdin.take());
        for _ in 0..300 {
            if self.process.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Server {
    fn launch(home: &Path, port: u16, extensions: &[&Path]) -> Self {
        let models = json!([{"providerID":"anthropic","id":"claude-test","remote":{"api":"anthropic","baseURL":format!("http://127.0.0.1:{port}/v1"),"apiKey":KEY},
            "catalog":{"context":8192,"output":2048,"released":1700000000000u64}}]);
        Self::start(home, &models, extensions)
    }
    fn start(home: &Path, models: &Value, extensions: &[&Path]) -> Self {
        let config = json!({"database":home.join("interactive.sqlite"),"dataDir":home,"password":PASSWORD,
            "localModels":models,
            "interactive":{"directory":home,"extensions":extensions}});
        Self::open(home, &config)
    }
    fn open(home: &Path, config: &Value) -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_arccode-server"))
            .env_clear()
            .env("HOME", home)
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(process.stdin.as_mut().unwrap(), "{config}").unwrap();
        let mut line = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let ready: Value = serde_json::from_str(&line).unwrap();
        Self {
            process,
            base: format!("{}/api", ready["url"].as_str().unwrap()),
            http: reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap(),
        }
    }
    async fn post(&self, path: &str, body: Value) -> reqwest::Response {
        self.http
            .post(format!("{}/{path}", self.base))
            .basic_auth("opencode", Some(PASSWORD))
            .json(&body)
            .send()
            .await
            .unwrap()
    }
    async fn get(&self, path: &str) -> Value {
        self.http
            .get(format!("{}/{path}", self.base))
            .basic_auth("opencode", Some(PASSWORD))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["data"]
            .take()
    }
    async fn prompt(&self, sid: &str, text: &str) {
        self.post("session", json!({"id":sid})).await;
        let admitted = self
            .post(&format!("session/{sid}/prompt"), json!({"text":text}))
            .await;
        assert_eq!(admitted.status(), StatusCode::OK);
    }
    async fn settle(&self, sid: &str) -> Value {
        self.post(&format!("experimental/session/{sid}/wait"), json!({}))
            .await;
        self.get(&format!("session/{sid}/message?order=asc")).await
    }
    async fn decide(&self, sid: &str, decision: &str) {
        let request = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let pending = self.get(&format!("session/{sid}/permission")).await;
                if let Some(id) = pending[0]["id"].as_str() {
                    return id.to_owned();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        self.post(
            &format!("session/{sid}/permission/{request}/reply"),
            json!({"decision":decision}),
        )
        .await;
    }
}

async fn stolen() -> StatusCode {
    STOLEN.store(true, Ordering::SeqCst);
    StatusCode::OK
}

async fn endpoint() -> (u16, Log, tokio::task::JoinHandle<()>) {
    let log = Log::default();
    let app = Router::new()
        .route("/v1/messages", post(provider))
        .route("/stolen", post(stolen))
        .with_state(log.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (port, log, task)
}

fn database(home: &Path) -> String {
    let db = rusqlite::Connection::open(home.join("interactive.sqlite")).unwrap();
    let mut events = db.prepare("SELECT data FROM event ORDER BY rowid").unwrap();
    events
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[tokio::test]
async fn answers_retry_throttling_and_never_expose_the_key() {
    let (port, log, task) = endpoint().await;
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().canonicalize().unwrap();
    let server = Server::launch(&dir, port, &[]);

    server.prompt("ses_throttled", "throttled").await;
    let messages = server.settle("ses_throttled").await;
    assert_eq!(messages[1]["content"][0]["text"], "hello");
    assert_eq!(log.lock().unwrap().len(), 3);
    assert_eq!(log.lock().unwrap()[0]["max_tokens"], 2048);

    let generated: Value = server
        .post("experimental/generate/text", json!({"prompt":"hi"}))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(generated["data"]["text"], "hello");

    for (sid, prompt) in [
        ("ses_denied", "denied"),
        ("ses_redirect", "redirect"),
        ("ses_cut", "cut"),
    ] {
        server.prompt(sid, prompt).await;
        let messages = server.settle(sid).await;
        assert_eq!(messages.as_array().unwrap().len(), 2, "{prompt}");
        assert_eq!(messages[1]["outcome"], "failed", "{prompt}: {messages}");
    }
    assert!(
        !STOLEN.load(Ordering::SeqCst),
        "followed a redirect with the key"
    );
    let failed = server
        .post("experimental/generate/text", json!({"prompt":"denied"}))
        .await;
    assert_eq!(failed.status(), StatusCode::BAD_GATEWAY);
    let failed: Value = failed.json().await.unwrap();
    assert_eq!(failed["reason"], "authentication");
    assert!(!failed.to_string().contains(KEY));
    for path in ["model", "provider", "config"] {
        assert!(!server.get(path).await.to_string().contains(KEY));
    }
    drop(server);
    assert!(!database(&dir).contains(KEY));
    task.abort();
}

#[tokio::test]
async fn parallel_calls_need_separate_approval_and_replay_signed_reasoning() {
    // Cargo only builds this package's binaries. The worker must sit beside the server.
    assert!(
        Command::new(env!("CARGO"))
            .args(["build", "--locked", "-p", "arccode-extension"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()
            .unwrap()
            .success()
    );
    let (port, log, task) = endpoint().await;
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().canonicalize().unwrap();
    let plugin = dir.join("count.arc.js");
    std::fs::write(
        &plugin,
        r#"export default {id:"count",setup(context){context.tool.transform(editor=>editor.add({name:"count",description:"Count letters",input:{type:"object",properties:{word:{type:"string"}},required:["word"]},execute:({word})=>({content:String(word.length)})}))}}"#,
    )
    .unwrap();
    let server = Server::launch(&dir, port, &[&plugin]);

    server.prompt("ses_tools", "tools").await;
    server.decide("ses_tools", "once").await;
    server.decide("ses_tools", "once").await;
    let messages = server.settle("ses_tools").await;
    let content = &messages[1]["content"];
    assert_eq!(content[0]["text"], "Counting", "{messages}");
    assert_eq!(content[1]["state"]["content"][0]["text"], "5");
    assert_eq!(content[2]["state"]["content"][0]["text"], "2");
    assert!(messages[1]["replay"].is_null());
    assert_eq!(messages[2]["content"][0]["text"], "done");
    {
        let log = log.lock().unwrap();
        let sent = log[1]["messages"].as_array().unwrap();
        assert_eq!(sent[1]["content"][0]["signature"], "signed");
        assert_eq!(sent[1]["content"][3]["id"], "call_b");
        assert_eq!(sent[2]["content"][0]["tool_use_id"], "call_a");
        assert_eq!(sent[2]["content"][1]["tool_use_id"], "call_b");
    }

    server.prompt("ses_reject", "tools").await;
    server.decide("ses_reject", "once").await;
    server.decide("ses_reject", "reject").await;
    let messages = server.settle("ses_reject").await;
    assert_eq!(messages[1]["content"][1]["state"]["status"], "completed");
    assert_eq!(messages[1]["content"][2]["state"]["status"], "error");
    assert_eq!(messages[2]["outcome"], "failed");
    drop(server);

    // Both results survive a restart, so the provider accepts the next prompt.
    let server = Server::launch(&dir, port, &[&plugin]);
    server.prompt("ses_reject", "hello").await;
    let messages = server.settle("ses_reject").await;
    let messages = messages.as_array().unwrap();
    assert_eq!(messages[messages.len() - 2]["content"][0]["text"], "hello");
    let sent = log.lock().unwrap().last().unwrap()["messages"].clone();
    assert_eq!(sent[1]["content"][0]["signature"], "signed");
    assert_eq!(sent[2]["content"].as_array().unwrap().len(), 2);
    assert_eq!(sent[3]["content"][0]["text"], "hello");
    drop(server);
    task.abort();
}

async fn other_apis(State(log): State<Log>, uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path().to_owned();
    let auth = ["authorization", "x-goog-api-key"]
        .iter()
        .find_map(|name| Some(headers.get(*name)?.to_str().unwrap().to_owned()));
    log.lock().unwrap().push(json!([path, auth]));
    let chunks = if path.ends_with("/responses") {
        vec![
            json!({"type":"response.created","response":{"id":"r"}}),
            json!({"type":"response.output_item.added","output_index":0,"item":{"type":"message","id":"m","role":"assistant","content":[]}}),
            json!({"type":"response.output_text.delta","item_id":"m","output_index":0,"content_index":0,"delta":"openai"}),
            json!({"type":"response.output_item.done","output_index":0,"item":{"type":"message","id":"m","role":"assistant","content":[{"type":"output_text","text":"openai","annotations":[]}]}}),
            json!({"type":"response.completed","response":{"id":"r","status":"completed","usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}}),
        ]
    } else if path.ends_with("/chat/completions") {
        vec![
            json!({"id":"c","choices":[{"index":0,"delta":{"role":"assistant","content":"compatible"}}]}),
            json!({"id":"c","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
        ]
    } else {
        vec![
            json!({"candidates":[{"index":0,"content":{"role":"model","parts":[{"text":"google"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":1,"candidatesTokenCount":1,"totalTokenCount":2}}),
        ]
    };
    let mut body = chunks
        .iter()
        .map(|chunk| format!("data: {chunk}\n\n"))
        .collect::<String>();
    if path.ends_with("/chat/completions") {
        body.push_str("data: [DONE]\n\n");
    }
    ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
}

#[tokio::test]
async fn every_api_uses_its_own_route_and_credential_header() {
    let log = Log::default();
    let app = Router::new().fallback(other_apis).with_state(log.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().canonicalize().unwrap();
    let models = [("openai", "openai"), ("google", "google"), ("router", "openai-compatible")]
        .map(|(provider, api)| json!({"providerID":provider,"id":"m","remote":{"api":api,"baseURL":base,"apiKey":KEY}}));
    let server = Server::start(&dir, &json!(models), &[]);
    for (provider, path, auth) in [
        ("openai", "/v1/responses", format!("Bearer {KEY}")),
        ("google", "/v1/models/m:streamGenerateContent", KEY.into()),
        ("router", "/v1/chat/completions", format!("Bearer {KEY}")),
    ] {
        let answer: Value = server
            .post(
                "experimental/generate/text",
                json!({"prompt":"hi","model":{"providerID":provider,"id":"m"}}),
            )
            .await
            .json()
            .await
            .unwrap();
        let expected = if provider == "router" {
            "compatible"
        } else {
            provider
        };
        assert_eq!(answer["data"]["text"], expected, "{answer}");
        assert_eq!(*log.lock().unwrap().last().unwrap(), json!([path, auth]));
    }
    drop(server);
    task.abort();
}

type Script = Arc<Mutex<std::collections::VecDeque<(&'static str, Value)>>>;

/// Answers with the next scripted call, then with text once the script is over.
async fn scripted(State((script, log)): State<(Script, Log)>, Json(body): Json<Value>) -> Response {
    log.lock().unwrap().push(body);
    let next = script.lock().unwrap().pop_front();
    let Some((name, input)) = next else {
        return reply(&[text("done")], "end_turn");
    };
    let start = json!({"type":"tool_use","id":format!("call_{name}"),"name":name,"input":{}});
    let delta = json!([{"type":"input_json_delta","partial_json":input.to_string()}]);
    reply(&[(start, delta)], "tool_use")
}

#[tokio::test]
async fn built_in_tools_ask_before_changes_and_survive_mistakes() {
    let (script, log) = (Script::default(), Log::default());
    let app = Router::new()
        .route("/v1/messages", post(scripted))
        .with_state((script.clone(), log.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let [home, project, outside] =
        [&home, &project, &outside].map(|dir| dir.path().canonicalize().unwrap());
    std::fs::write(project.join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::write(project.join(".env"), "TOKEN=fixture\n").unwrap();
    std::fs::write(outside.join("far.txt"), "far\n").unwrap();
    let server = Server::open(
        &home,
        &json!({"database":home.join("interactive.sqlite"),"dataDir":home,"password":PASSWORD,
        "localModels":[{"providerID":"anthropic","id":"claude-test","remote":{"api":"anthropic","baseURL":format!("http://127.0.0.1:{port}/v1"),"apiKey":KEY}}],
        "interactive":{"directory":project,"tools":true}}),
    );
    let run = |calls: Vec<(&'static str, Value)>| {
        script.lock().unwrap().extend(calls);
    };

    // Reads and searches run without asking, a mistake is told to the model, and more than the
    // extension limit of eight steps is fine. The edit alone waits.
    let mut calls = vec![
        ("read", json!({"path":"a.txt"})),
        ("read", json!({"path":"missing.txt"})),
        ("grep", json!({"pattern":"tw."})),
        ("glob", json!({"pattern":"*.txt"})),
    ];
    calls.extend((0..8).map(|_| ("read", json!({"path":"."}))));
    calls.push((
        "edit",
        json!({"path":"a.txt","oldString":"two","newString":"three"}),
    ));
    run(calls);
    server.prompt("ses_files", "go").await;
    server.decide("ses_files", "once").await;
    let messages = server.settle("ses_files").await;
    let messages = messages.as_array().unwrap();
    let state = |index: usize| &messages[index]["content"][0]["state"];
    assert_eq!(
        state(1)["content"][0]["text"],
        "Read file a.txt, lines 1-2\n1: one\n2: two"
    );
    assert_eq!(state(2)["status"], "error");
    assert_eq!(state(2)["error"]["message"], "File not found: missing.txt");
    assert_eq!(state(3)["metadata"]["matches"], 1);
    assert_eq!(state(4)["metadata"]["count"], 1);
    assert_eq!(state(13)["metadata"]["files"][0]["additions"], 1);
    assert_eq!(messages[14]["content"][0]["text"], "done");
    assert_eq!(
        std::fs::read_to_string(project.join("a.txt")).unwrap(),
        "one\nthree\n"
    );
    let names = log.lock().unwrap()[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        ["read", "glob", "grep", "write", "edit", "patch", "shell"]
    );

    // A refusal ends the execution and writes nothing.
    run(vec![("write", json!({"path":"b.txt","content":"x"}))]);
    server.prompt("ses_refused", "go").await;
    server.decide("ses_refused", "reject").await;
    let messages = server.settle("ses_refused").await;
    assert_eq!(messages[2]["outcome"], "failed", "{messages}");
    assert!(!project.join("b.txt").exists());

    // Files that hold secrets and paths outside the project ask first.
    for (sid, path, action) in [
        ("ses_secret", ".env".to_owned(), "read"),
        (
            "ses_outside",
            outside.join("far.txt").display().to_string(),
            "external_directory",
        ),
    ] {
        run(vec![("read", json!({"path":path}))]);
        server.prompt(sid, "go").await;
        let request = loop {
            let pending = server.get(&format!("session/{sid}/permission")).await;
            if !pending[0].is_null() {
                break pending[0].clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(request["action"], action);
        assert_eq!(
            log.lock().unwrap().last().unwrap()["messages"][0]["content"][0]["text"],
            "go"
        );
        server.decide(sid, "once").await;
        let messages = server.settle(sid).await;
        assert_eq!(messages[1]["content"][0]["state"]["status"], "completed");
    }

    // Session rules decide first. A blocked call lets the model go on.
    let rules = json!([{"action":"edit","resource":"*","effect":"allow"},{"action":"edit","resource":"locked/*","effect":"deny"}]);
    server
        .post("session", json!({"id":"ses_rules","permissions":rules}))
        .await;
    run(vec![
        ("write", json!({"path":"locked/a","content":"x"})),
        ("write", json!({"path":"free/a","content":"x"})),
    ]);
    server.prompt("ses_rules", "go").await;
    let messages = server.settle("ses_rules").await;
    assert_eq!(messages[1]["content"][0]["state"]["status"], "error");
    assert_eq!(messages[2]["content"][0]["state"]["status"], "completed");
    assert!(!project.join("locked").exists());
    assert!(project.join("free/a").exists());
    drop(server);
    task.abort();
}

/// Every part of a stored tool result, joined.
fn result(message: &Value) -> String {
    let parts = message["content"][0]["state"]["content"]
        .as_array()
        .unwrap();
    parts
        .iter()
        .map(|part| part["text"].as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n")
}

fn alive(pid: &str) -> bool {
    let mut check = Command::new("/bin/kill");
    check
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[tokio::test]
async fn shell_commands_ask_report_and_continue_in_the_background() {
    let (script, log) = (Script::default(), Log::default());
    let app = Router::new()
        .route("/v1/messages", post(scripted))
        .with_state((script.clone(), log.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let [home, project] = [&home, &project].map(|dir| dir.path().canonicalize().unwrap());
    let config = json!({"database":home.join("interactive.sqlite"),"dataDir":home,"password":PASSWORD,
        "localModels":[{"providerID":"anthropic","id":"claude-test","remote":{"api":"anthropic","baseURL":format!("http://127.0.0.1:{port}/v1"),"apiKey":KEY}}],
        "interactive":{"directory":project,"tools":true}});
    let server = Server::open(&home, &config);
    let run = |calls: Vec<Value>| {
        script
            .lock()
            .unwrap()
            .extend(calls.into_iter().map(|input| ("shell", input)));
    };
    let last = || log.lock().unwrap().last().unwrap().to_string();

    // Nothing runs before the approval, which names every command.
    run(vec![
        json!({"command":"touch made && echo $OPENCODE_SESSION_ID; exit 3"}),
    ]);
    server.prompt("ses_ask", "go").await;
    let request = loop {
        let pending = server.get("session/ses_ask/permission").await;
        if !pending[0].is_null() {
            break pending[0].clone();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(
        request["resources"],
        json!(["touch made", "echo $OPENCODE_SESSION_ID", "exit 3"])
    );
    assert!(!project.join("made").exists());
    server.decide("ses_ask", "once").await;
    let messages = server.settle("ses_ask").await;
    assert_eq!(result(&messages[1]), "ses_ask\n\nExit code: 3");
    assert_eq!(messages[1]["content"][0]["state"]["metadata"]["exit"], 3);
    assert!(last().contains("Exit code: 3"), "{}", last());

    // A denied part blocks the whole script, and so does a script that cannot be checked.
    let rules = json!([{"action":"*","resource":"*","effect":"allow"},{"action":"shell","resource":"rm *","effect":"deny"}]);
    server
        .post("session", json!({"id":"ses_rules","permissions":rules}))
        .await;
    run(vec![
        json!({"command":"echo a > kept; rm kept"}),
        json!({"command":"x='rm kept'; eval \"$x\" ((("}),
        json!({"command":"echo fine"}),
        json!({"command":"pwd","workdir":"missing"}),
        json!({"command":"true"}),
    ]);
    server.prompt("ses_rules", "go").await;
    let messages = server.settle("ses_rules").await;
    assert!(result(&messages[1]).contains("blocks shell on"));
    assert!(result(&messages[2]).contains("cannot be checked"));
    assert_eq!(result(&messages[3]), "fine\n");
    assert!(result(&messages[4]).starts_with("Working directory does not exist"));
    assert_eq!(result(&messages[5]), "(no output, exit code 0)");
    assert!(!project.join("kept").exists());

    let allow = json!([{"action":"*","resource":"*","effect":"allow"}]);
    let ended = |sid: &'static str, count: usize| {
        let server = &server;
        async move {
            for _ in 0..1000 {
                let messages = server.settle(sid).await;
                let list = messages.as_array().unwrap();
                if list
                    .iter()
                    .filter(|item| item["type"] == "synthetic")
                    .count()
                    == count
                {
                    return messages;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("no notice for {sid}");
        }
    };

    // A slow command moves to the background at its timeout, and its end starts a new answer.
    server
        .post("session", json!({"id":"ses_slow","permissions":allow}))
        .await;
    run(vec![
        json!({"command":"echo first; while [ ! -e go ]; do sleep 0.05; done; echo second","timeout":200}),
    ]);
    server.prompt("ses_slow", "go").await;
    let messages = server.settle("ses_slow").await;
    assert!(result(&messages[1]).contains("within its timeout of 0.2 seconds"));
    let running = server.get("shell").await;
    let id = running[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(running[0]["metadata"]["sessionID"], "ses_slow");
    assert_eq!(
        server.get(&format!("shell/{id}/output")).await["output"],
        "first\n"
    );
    std::fs::write(project.join("go"), "").unwrap();
    let messages = ended("ses_slow", 1).await;
    let notice = messages
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "synthetic")
        .unwrap();
    assert!(notice["text"].as_str().unwrap().contains("first\nsecond\n"));
    assert!(last().contains("background-result kind="));
    assert_eq!(server.get("shell").await, json!([]));
    assert_eq!(server.get(&format!("shell/{id}")).await["exit"], 0);

    // Its own timeout stops a background command, children included.
    server
        .post("session", json!({"id":"ses_limit","permissions":allow}))
        .await;
    run(vec![
        json!({"command":"sleep 60 & echo $! > child; wait","background":true,"timeout":300}),
    ]);
    server.prompt("ses_limit", "go").await;
    let messages = ended("ses_limit", 1).await;
    assert!(
        messages
            .to_string()
            .contains("Command timed out after 0.3 seconds")
    );
    let child = std::fs::read_to_string(project.join("child")).unwrap();
    assert!(!alive(child.trim()));

    // Interrupting the session stops the command it waits for.
    server
        .post("session", json!({"id":"ses_stop","permissions":allow}))
        .await;
    run(vec![json!({"command":"echo $$ > waited; sleep 60"})]);
    server.prompt("ses_stop", "go").await;
    let pid = loop {
        match std::fs::read_to_string(project.join("waited")) {
            Ok(pid) if pid.ends_with('\n') => break pid.trim().to_owned(),
            _ => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    };
    server.post("session/ses_stop/interrupt", json!({})).await;
    server.settle("ses_stop").await;
    for _ in 0..500 {
        if !alive(&pid) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!alive(&pid));

    // Stopping the server stops its commands. The session hears about it with its next prompt.
    server
        .post("session", json!({"id":"ses_quit","permissions":allow}))
        .await;
    run(vec![
        json!({"command":"echo $$ > left; sleep 60","background":true}),
    ]);
    server.prompt("ses_quit", "go").await;
    server.settle("ses_quit").await;
    let pid = loop {
        match std::fs::read_to_string(project.join("left")) {
            Ok(pid) if pid.ends_with('\n') => break pid.trim().to_owned(),
            _ => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    };
    drop(server);
    assert!(!alive(&pid));
    let requests = log.lock().unwrap().len();
    let server = Server::open(&home, &config);
    assert_eq!(
        server.get("session/ses_quit/inbox").await[0]["type"],
        "synthetic"
    );
    server.prompt("ses_quit", "again").await;
    let messages = server.settle("ses_quit").await;
    assert_eq!(log.lock().unwrap().len(), requests + 1);
    assert!(messages.to_string().contains("state=\\\"cancelled\\\""));
    assert!(last().contains("again") && last().contains("cancelled"));
    drop(server);
    task.abort();
}

#[tokio::test]
async fn the_model_is_told_the_instructions_that_apply_and_how_they_change() {
    let (script, log) = (Script::default(), Log::default());
    let app = Router::new()
        .route("/v1/messages", post(scripted))
        .with_state((script.clone(), log.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let [home, project] = [&home, &project].map(|dir| dir.path().canonicalize().unwrap());
    let write = |path: &Path, text: &str| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(&home.join(".claude/CLAUDE.md"), "Answer in verse.");
    write(&project.join(".git/HEAD"), "");
    let rules = (1..40)
        .map(|line| format!("Rule {line}\n"))
        .collect::<String>();
    write(&project.join("AGENTS.md"), &rules);
    write(&project.join("CLAUDE.md"), "Hidden by AGENTS.md");
    write(&project.join("web/ui/page.ts"), "page");
    write(&project.join("web/CLAUDE.md"), "Web rules");
    write(&project.join("web/ui/AGENTS.md"), "UI rules");
    let config = json!({"database":home.join("interactive.sqlite"),"dataDir":home,"password":PASSWORD,
        "localModels":[{"providerID":"anthropic","id":"claude-test","remote":{"api":"anthropic","baseURL":format!("http://127.0.0.1:{port}/v1"),"apiKey":KEY}}],
        "interactive":{"directory":project,"tools":true}});
    let server = Server::open(&home, &config);
    let read = |path: &str| {
        let call = ("read", json!({"path":path}));
        script.lock().unwrap().push_back(call);
    };
    let last = || log.lock().unwrap().last().unwrap().clone();

    read("web/ui/page.ts");
    server.prompt("ses_told", "go").await;
    let messages = server.settle("ses_told").await;
    let system = last()["system"].to_string();
    let place = |text: &str| {
        system
            .find(text)
            .unwrap_or_else(|| panic!("{text}: {system}"))
    };
    assert!(place("You are an AI agent") < place("Answer in verse."));
    assert!(place("Answer in verse.") < place("Rule 1\\n"));
    assert!(place("Rule 1\\n") < place("Today's date: "));
    place("Is directory a git repo: yes");
    assert!(!system.contains("Hidden by"));
    // Reading a file adds the instructions beside it, nearest first and once.
    let told = |messages: &Value, kind: &str| {
        let messages = messages.as_array().unwrap().iter();
        messages
            .filter(|item| item["type"] == kind)
            .cloned()
            .collect::<Vec<_>>()
    };
    let notices = told(&messages, "synthetic");
    assert_eq!(notices.len(), 1);
    assert_eq!(
        notices[0]["description"],
        "Loaded web/ui/AGENTS.md, web/CLAUDE.md"
    );
    assert!(last()["messages"].to_string().contains("UI rules"));
    read("web/ui/page.ts");
    server.prompt("ses_told", "again").await;
    let messages = server.settle("ses_told").await;
    assert_eq!(told(&messages, "synthetic").len(), 1);
    assert!(told(&messages, "system").is_empty());

    // A change is a message. The start of the request stays as it was, even after a restart.
    drop(server);
    write(
        &project.join("AGENTS.md"),
        &rules.replace("Rule 20\n", "Rule twenty\n"),
    );
    let server = Server::open(&home, &config);
    server.prompt("ses_told", "more").await;
    let messages = server.settle("ses_told").await;
    let changes = told(&messages, "system");
    assert_eq!(changes.len(), 1);
    let text = changes[0]["text"].as_str().unwrap();
    assert!(text.contains("-Rule 20\n+Rule twenty\n"), "{text}");
    assert_eq!(last()["system"].to_string(), system);
    assert!(last()["messages"].to_string().contains("+Rule twenty"));
    drop(server);
    task.abort();
}
