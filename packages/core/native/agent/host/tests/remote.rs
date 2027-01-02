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
    let once = |text: &str| {
        let log = log.lock().unwrap();
        let asked = log
            .iter()
            .filter(|body| body["messages"].to_string().contains(text));
        asked.count() == 1
    };
    match prompt {
        "network recovery" if seen <= 4 => std::future::pending().await,
        "offline until stopped" => std::future::pending().await,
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
        "quota" => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error":{"type":"usage_limit_reached","code":"insufficient_quota","message":"limit","resets_in_seconds":5400}})),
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
        "cut" if once("cut") => sse(&[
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
    async fn asked(&self, sid: &str) -> Value {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let pending = self.get(&format!("session/{sid}/permission")).await;
                if pending[0]["id"].is_string() {
                    return pending[0].clone();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }
    async fn decide(&self, sid: &str, decision: &str) {
        self.answer(sid, json!({"decision":decision})).await;
    }
    /// Answers the next request and returns it.
    async fn answer(&self, sid: &str, answer: Value) -> Value {
        let request = self.asked(sid).await;
        let id = request["id"].as_str().unwrap();
        let path = format!("session/{sid}/permission/{id}/reply");
        assert_eq!(
            self.post(&path, answer).await.status(),
            StatusCode::NO_CONTENT
        );
        request
    }
    /// The first session that works for this one, once there is one.
    async fn child(&self, sid: &str) -> String {
        let path = format!("session?parentID={sid}");
        for _ in 0..500 {
            if let Some(id) = self.get(&path).await[0]["id"].as_str() {
                return id.to_owned();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no subagent");
    }
    async fn reports_waiting(&self, sid: &str) -> usize {
        let inbox = self.get(&format!("session/{sid}/inbox")).await;
        inbox.as_array().unwrap().len()
    }
    /// What subagents told this session, once it answered `count` times.
    async fn reports(&self, sid: &str, count: usize) -> Vec<Value> {
        for _ in 0..500 {
            let messages = self.settle(sid).await;
            let messages = messages.as_array().unwrap();
            let told = messages
                .iter()
                .filter(|item| item["metadata"]["source"] == "subagent");
            let told = told.cloned().collect::<Vec<_>>();
            if told.len() >= count && messages.last().unwrap()["type"] == "idle" {
                assert_eq!(told.len(), count, "{messages:?}");
                return told;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{}", self.settle(sid).await);
    }
    async fn send(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let method = method.parse().unwrap();
        let request = self.http.request(method, format!("{}/{path}", self.base));
        let request = request.basic_auth("opencode", Some(PASSWORD)).json(&body);
        let reply = request.send().await.unwrap();
        (reply.status(), reply.json().await.unwrap_or_default())
    }
}

async fn stolen() -> StatusCode {
    STOLEN.store(true, Ordering::SeqCst);
    StatusCode::OK
}

async fn endpoint() -> (u16, Log, tokio::task::JoinHandle<()>) {
    let log = Log::default();
    let app = Router::new()
        .route(
            "/experimental/v2.0/api.json",
            axum::routing::get(|| async {
                Json(json!({"example":{"id":"example","name":"Example","env":["EXAMPLE_KEY"],
                    "models":{"local":{"id":"local","type":"chat","name":"Local","release_date":"2026-01-01",
                        "modalities":{"input":["text"],"output":["text"]},"capabilities":{"tools":{"supported":true}},
                        "limit":{"context":8192,"output":2048},"cost":{"text":{"input":{"price":1},"output":{"price":1}}},
                        "api":{"main":{"base_url":"http://127.0.0.1:9/v1","sdk":{"opencodeai":"@opencode/ai/providers/anthropic"}}}
                    }}}}))
            }),
        )
        .route("/v1/messages", post(provider))
        .route("/stolen", post(stolen))
        .with_state(log.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (port, log, task)
}

/// Clients that follow the events show these messages under the name of their event. With another one,
/// they would be shown twice.
fn named_by_events(home: &Path, kinds: &[&str]) {
    let db = rusqlite::Connection::open(home.join("interactive.sqlite")).unwrap();
    for kind in kinds {
        const ALL: &str = "SELECT count(*),count(event.id) FROM session_message message LEFT JOIN event ON event.id=replace(message.id,'msg_','evt_') WHERE message.type=? AND coalesce(json_extract(message.data,'$.reason'),'')<>'manual'";
        let count = db.query_row(ALL, [kind], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        });
        let (all, named) = count.unwrap();
        assert!(all > 0 && named == all, "{kind}: {named} of {all}");
    }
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
async fn session_resumes_after_four_provider_timeouts_and_can_be_stopped() {
    let (port, log, task) = endpoint().await;
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().canonicalize().unwrap();
    let folder = dir.join(".config/opencode");
    std::fs::create_dir_all(&folder).unwrap();
    let config = json!({"model":"fixture/test","snapshot":false,"providers":{"fixture":{
        "package":"@opencode/ai/providers/anthropic",
        "settings":{"apiKey":KEY,"baseURL":format!("http://127.0.0.1:{port}/v1"),"headerTimeout":500},
        "models":{"test":{"name":"Test"}}
    }}});
    std::fs::write(folder.join("opencode.json"), config.to_string()).unwrap();
    let launch = json!({"database":dir.join("interactive.sqlite"),"dataDir":dir,"password":PASSWORD,
        "catalog":{"port":port},"interactive":{"directory":dir,"tools":true,
        "config":{"directory":folder,"system":dir.join("system")}}});
    let server = Server::open(&dir, &launch);
    server.prompt("ses_resume", "network recovery").await;
    let wait = server
        .http
        .post(format!(
            "{}/experimental/session/ses_resume/wait",
            server.base
        ))
        .basic_auth("opencode", Some(PASSWORD))
        .json(&json!({}))
        .timeout(Duration::from_secs(60));
    wait.send().await.unwrap().error_for_status().unwrap();
    let messages = server.get("session/ses_resume/message?order=asc").await;
    assert_eq!(messages[1]["content"][0]["text"], "hello", "{messages}");
    assert_eq!(messages[2]["outcome"], "succeeded");
    assert_eq!(messages.as_array().unwrap().len(), 3);
    assert_eq!(log.lock().unwrap().len(), 5);
    server.prompt("ses_cancel", "offline until stopped").await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while log.lock().unwrap().len() < 7 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    server.post("session/ses_cancel/interrupt", json!({})).await;
    let stopped = server.settle("ses_cancel").await;
    assert_eq!(
        stopped.as_array().unwrap().last().unwrap()["outcome"],
        "interrupted"
    );
    task.abort();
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

    for (sid, prompt) in [("ses_denied", "denied"), ("ses_redirect", "redirect")] {
        server.prompt(sid, prompt).await;
        let messages = server.settle(sid).await;
        let messages = messages.as_array().unwrap();
        let last = messages.last().unwrap();
        assert_eq!(last["outcome"], "failed", "{prompt}: {messages:?}");
        // Refused before a word, it still says why.
        assert_eq!(messages.len(), 3, "{prompt}");
        assert_eq!(messages[1]["finish"], "error", "{messages:?}");
        let told = messages[1]["error"]["message"].as_str().unwrap();
        assert!(!told.is_empty() && !told.contains(KEY), "{told}");
    }
    // A reached limit says when it ends, which is when clients go on.
    server.prompt("ses_quota", "quota").await;
    let messages = server.settle("ses_quota").await;
    assert_eq!(messages[1]["error"]["type"], "provider.quota", "{messages}");
    assert_eq!(messages[1]["error"]["retryAfterMs"], 5_400_000);
    assert_eq!(messages[2]["outcome"], "failed");
    // What failed without a word is not sent again.
    server.prompt("ses_quota", "hi").await;
    let messages = server.settle("ses_quota").await;
    let messages = messages.as_array().unwrap();
    assert_eq!(messages[messages.len() - 2]["content"][0]["text"], "hello");
    // What was written before the end stays, marked as cut off, and the model is asked again.
    server.prompt("ses_cut", "cut").await;
    let messages = server.settle("ses_cut").await;
    assert_eq!(messages[1]["finish"], "error", "{messages}");
    assert!(messages[1]["error"]["message"].is_string());
    assert_eq!(messages[2]["content"][0]["text"], "hello");
    assert_eq!(messages[3]["outcome"], "succeeded");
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
        let (status, body) = server.send("GET", path, Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!body.to_string().contains(KEY));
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
    server.asked("ses_tools").await;
    // The reply is there before it ends, with both calls waiting.
    let messages = server.get("session/ses_tools/message?order=asc").await;
    assert_eq!(messages[1]["content"][1]["text"], "Counting");
    for (at, id) in [(2, "call_a"), (3, "call_b")] {
        assert_eq!(messages[1]["content"][at]["id"], id);
        assert_eq!(messages[1]["content"][at]["state"]["status"], "running");
    }
    assert!(messages[1]["time"]["completed"].is_null());
    let one = messages[1]["id"].as_str().unwrap();
    let one = server
        .get(&format!("session/ses_tools/message/{one}"))
        .await;
    assert_eq!(one["content"], messages[1]["content"]);
    server.decide("ses_tools", "once").await;
    server.decide("ses_tools", "once").await;
    let messages = server.settle("ses_tools").await;
    let content = &messages[1]["content"];
    assert_eq!(content[0]["type"], "reasoning", "{messages}");
    assert_eq!(content[0]["text"], "plan");
    assert_eq!(content[1]["text"], "Counting");
    assert_eq!(content[2]["state"]["content"][0]["text"], "5");
    assert_eq!(content[3]["state"]["content"][0]["text"], "2");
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
    let ended = |messages: &Value, status: &str| {
        let calls = messages[1]["content"].as_array().unwrap().iter();
        calls
            .filter(|part| part["state"]["status"] == status)
            .count()
    };
    server.decide("ses_reject", "once").await;
    let mut tries = 0..500;
    while ended(
        &server.get("session/ses_reject/message?order=asc").await,
        "completed",
    ) == 0
    {
        tries.next().expect("no call ended");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    server.decide("ses_reject", "reject").await;
    let messages = server.settle("ses_reject").await;
    assert_eq!(ended(&messages, "completed"), 1);
    assert_eq!(ended(&messages, "error"), 1);
    assert_eq!(messages[2]["outcome"], "interrupted");
    assert_eq!(messages[1]["error"]["type"], "aborted");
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

/// Answers with the next scripted call, then with text once the script is over. A subagent takes
/// the calls whose name starts with `child:`.
async fn scripted(State((script, log)): State<(Script, Log)>, Json(body): Json<Value>) -> Response {
    // Naming the conversation goes beside the script.
    if body["system"]
        .to_string()
        .contains("You name conversations")
    {
        return reply(&[text("\n A name \nmore")], "end_turn");
    }
    let child = body["messages"].to_string().contains(SPAWNED);
    let project_request = body["messages"]
        .to_string()
        .contains("[Message from project ");
    log.lock().unwrap().push(body);
    let next = {
        let mut script = script.lock().unwrap();
        let mine = |(name, _): &(&str, Value)| {
            name.starts_with("child:") == child && !(project_request && name.starts_with("sender:"))
        };
        let index = script.iter().position(mine);
        index.and_then(|index| script.remove(index))
    };
    let next = next.map(|(name, input)| {
        (
            name.trim_start_matches("child:")
                .trim_start_matches("sender:"),
            input,
        )
    });
    let Some((mut name, mut input)) = next else {
        return reply(&[text("done")], "end_turn");
    };
    // An answer that waits for the test to add the next ones.
    if name == "late" {
        let next = loop {
            let next = script.lock().unwrap().pop_front();
            if let Some(next) = next {
                break next;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        (name, input) = next;
    }
    match name {
        "say" => return reply(&[text(input.as_str().unwrap())], "end_turn"),
        "refuse" => {
            let error =
                json!({"type":"error","error":{"type":"invalid_request_error","message":input}});
            return (StatusCode::BAD_REQUEST, Json(error)).into_response();
        }
        "together" => {
            let calls = input.as_array().unwrap().iter().enumerate();
            let calls = calls.map(|(index, call)| {
                let id = format!("call_{index}");
                (
                    json!({"type":"tool_use","id":id,"name":call[0],"input":{}}),
                    json!([{"type":"input_json_delta","partial_json":call[1].to_string()}]),
                )
            });
            return reply(&calls.collect::<Vec<_>>(), "tool_use");
        }
        "hang" => tokio::time::sleep(Duration::from_secs(30)).await,
        // Says something, then goes on for longer than anyone waits.
        "begun" => {
            let events = [
                json!({"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"m","usage":{"input_tokens":1,"output_tokens":1}}}),
                json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":input}}),
            ];
            let events = events.map(|own| {
                let kind = own["type"].as_str().unwrap().to_owned();
                Ok::<_, std::io::Error>(format!("event: {kind}\ndata: {own}\n\n"))
            });
            let events = futures_util::stream::iter(events);
            let events = futures_util::StreamExt::chain(events, futures_util::stream::pending());
            let body = axum::body::Body::from_stream(events);
            return ([("content-type", "text/event-stream")], body).into_response();
        }
        _ => {}
    }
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
        [
            "read",
            "glob",
            "grep",
            "write",
            "edit",
            "shell",
            "question",
            "to_decide",
            "execute",
            "skill",
            "websearch",
            "subagent"
        ]
    );

    // A refusal ends the execution and writes nothing.
    run(vec![("write", json!({"path":"b.txt","content":"x"}))]);
    server.prompt("ses_refused", "go").await;
    server.decide("ses_refused", "reject").await;
    let messages = server.settle("ses_refused").await;
    assert_eq!(messages[2]["outcome"], "interrupted", "{messages}");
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

struct Scripted {
    script: Script,
    log: Log,
    config: Value,
    home: std::path::PathBuf,
    project: std::path::PathBuf,
    _dirs: [tempfile::TempDir; 2],
}

const SPAWNED: &str = "You are a subagent spawned by another session.";

/// A project with the built-in tools and a model that makes the calls it is given.
async fn scripted_project() -> Scripted {
    let (script, log) = (Script::default(), Log::default());
    let app = Router::new()
        .route("/v1/messages", post(scripted))
        .with_state((script.clone(), log.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let [home, project] = [0, 1].map(|index: usize| dirs[index].path().canonicalize().unwrap());
    let config = json!({"database":home.join("interactive.sqlite"),"dataDir":home,"password":PASSWORD,
        "localModels":[{"providerID":"anthropic","id":"claude-test","remote":{"api":"anthropic","baseURL":format!("http://127.0.0.1:{port}/v1"),"apiKey":KEY}}],
        "interactive":{"directory":project,"tools":true}});
    Scripted {
        script,
        log,
        config,
        home,
        project,
        _dirs: dirs,
    }
}

impl Scripted {
    fn run(&self, calls: Vec<(&'static str, Value)>) {
        self.script.lock().unwrap().extend(calls);
    }
}

#[tokio::test]
async fn calls_of_one_reply_run_together_and_do_not_undo_each_other() {
    let mut fixture = scripted_project().await;
    fixture.config["interactive"]["permissions"] =
        json!([{"action":"*","resource":"*","effect":"allow"}]);
    let server = Server::open(&fixture.home, &fixture.config);
    std::fs::write(fixture.project.join("a.txt"), "one two three").unwrap();
    let edit =
        |old: &str, new: &str| json!(["edit", {"path":"a.txt","oldString":old,"newString":new}]);
    // Each command waits for what the other one makes.
    let shell = |own: &str, other: &str| {
        let line = format!("touch {own}; until [ -e {other} ]; do sleep 0.05; done; echo {own}");
        json!(["shell", {"command":line,"timeout":10000}])
    };
    fixture.run(vec![(
        "together",
        json!([
            edit("one", "1"),
            shell("x", "y"),
            edit("two", "2"),
            shell("y", "x"),
            edit("three", "3")
        ]),
    )]);
    server.prompt("ses_together", "go").await;
    let messages = server.settle("ses_together").await;
    let calls = messages[1]["content"].as_array().unwrap();
    let texts = calls.iter().map(|call| {
        assert_eq!(call["state"]["status"], "completed", "{messages}");
        call["state"]["content"][0]["text"].as_str().unwrap()
    });
    let texts = texts.collect::<Vec<_>>();
    assert_eq!((texts[1], texts[3]), ("x\n", "y\n"));
    let made = std::fs::read_to_string(fixture.project.join("a.txt")).unwrap();
    assert_eq!(made, "1 2 3");
}

#[tokio::test]
async fn what_the_user_always_allows_is_kept_and_a_refusal_can_advise() {
    let mut fixture = scripted_project().await;
    let write = |name: &str| ("write", json!({"path":name,"content":"x"}));
    let shell = |line: &str| ("shell", json!({"command":line}));
    let server = Server::open(&fixture.home, &fixture.config);

    // Another conversation of the project waits for the same thing.
    fixture.run(vec![write("other")]);
    server.prompt("ses_other", "go").await;
    server.asked("ses_other").await;
    fixture.run(vec![write("a")]);
    server.prompt("ses_first", "go").await;
    let request = server
        .answer("ses_first", json!({"decision":"always"}))
        .await;
    assert_eq!(request["save"], json!(["*"]));
    server.settle("ses_first").await;
    server.settle("ses_other").await;
    fixture.run(vec![write("b"), shell("printf 1"), shell("printf 2")]);
    server.prompt("ses_always", "go").await;
    let request = server
        .answer("ses_always", json!({"decision":"always"}))
        .await;
    assert_eq!(request["resources"], json!(["printf 1"]));
    assert_eq!(request["save"], json!(["printf *"]));
    let messages = server.settle("ses_always").await;
    assert_eq!(result(&messages[3]), "2");
    for name in ["a", "b", "other"] {
        assert!(fixture.project.join(name).exists(), "{name}");
    }
    drop(server);

    // It lasts after a restart, and can be changed and taken back.
    let server = Server::open(&fixture.home, &fixture.config);
    let saved = server.get("permission/saved").await;
    let kept = |index: usize| (&saved[index]["action"], &saved[index]["resource"]);
    assert_eq!(kept(0), (&json!("edit"), &json!("*")));
    assert_eq!(kept(1), (&json!("shell"), &json!("printf *")));
    let path = |index: usize| format!("permission/saved/{}", saved[index]["id"].as_str().unwrap());
    let taken = json!({"action":"edit","resource":"*"});
    let (status, body) = server.send("PATCH", &path(1), taken).await;
    assert_eq!(
        (status, &body["_tag"]),
        (StatusCode::CONFLICT, &json!("ConflictError"))
    );
    let (_, body) = server
        .send("PATCH", &path(1), json!({"resource":"echo *"}))
        .await;
    assert_eq!(body["data"]["resource"], "echo *");
    let (status, _) = server.send("DELETE", &path(0), json!({})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = server.send("PATCH", &path(0), json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Advice reaches the model, which goes on. A plain refusal ends the execution.
    fixture.run(vec![
        write("c"),
        shell("echo hi"),
        write("d"),
        shell("echo no"),
    ]);
    server.prompt("ses_advice", "go").await;
    let advice = json!({"decision":"reject","message":"Use the docs folder"});
    server.answer("ses_advice", advice).await;
    server.decide("ses_advice", "reject").await;
    let messages = server.settle("ses_advice").await;
    assert_eq!(result(&messages[1]), "Use the docs folder");
    assert_eq!(result(&messages[2]), "hi\n");
    assert_eq!(messages[4]["outcome"], "interrupted", "{messages}");
    drop(server);
    fixture.script.lock().unwrap().clear();

    // Configured rules come before the session's and win over what is always allowed.
    fixture.config["interactive"]["permissions"] = json!([
        {"action":"edit","resource":"*","effect":"deny"},
        {"action":"shell","resource":"echo secret","effect":"deny"}
    ]);
    let server = Server::open(&fixture.home, &fixture.config);
    fixture.run(vec![shell("echo fine"), shell("echo secret"), write("e")]);
    server.prompt("ses_rules", "go").await;
    let messages = server.settle("ses_rules").await;
    assert_eq!(result(&messages[1]), "fine\n");
    assert!(result(&messages[2]).contains("blocks shell on echo secret"));
    assert!(result(&messages[3]).contains("blocks edit on e"));
    let offered = fixture.log.lock().unwrap().last().unwrap()["tools"].to_string();
    assert!(offered.contains(r#""name":"shell""#) && !offered.contains(r#""name":"write""#));
}

#[tokio::test]
async fn access_settings_decide_as_in_the_main_server() {
    let mut fixture = scripted_project().await;
    let folder = fixture.home.join("Access");
    std::fs::create_dir_all(folder.join("approvals")).unwrap();
    let settings = |rules: Value| {
        let settings =
            json!({"items":[],"rules":rules,"instructions":"","memory":true,"preferences":""});
        std::fs::write(folder.join("settings.json"), settings.to_string()).unwrap();
    };
    settings(json!([{"action":"shell","effect":"deny","match":"deploy"}]));
    let choose = |sid: &str, mode: &str| {
        let choice = json!({"revision":5,"mode":mode,"rules":["ask","ask","ask","ask"]});
        let path = folder.join(format!("approvals/{sid}.json"));
        std::fs::write(path, choice.to_string()).unwrap();
    };
    choose("ses_full", "full");
    fixture.config["interactive"]["control"] = json!({"folder":folder,"internal":true});
    let server = Server::open(&fixture.home, &fixture.config);
    let shell = |line: &str| ("shell", json!({"command":line}));

    // Full access asks the window that holds the choice, never for what is denied.
    fixture.run(vec![
        shell("printf 1"),
        shell("printf deploy"),
        ("write", json!({"path":".env","content":""})),
    ]);
    server.prompt("ses_full", "go").await;
    let request = server.answer("ses_full", json!({"decision":"once"})).await;
    assert_eq!(request["metadata"]["arcReview"], "5:shell");
    assert!(request["metadata"]["required"].is_null() && request["save"].is_null());
    let messages = server.settle("ses_full").await;
    assert_eq!(result(&messages[1]), "1");
    assert!(
        result(&messages[2]).contains("shell (global)"),
        "{messages}"
    );
    assert!(result(&messages[3]).contains("edit (protected)"));

    // Without a choice ordinary work is approved by the window, and the rest by the user.
    fixture.run(vec![
        shell("printf 1"),
        ("write", json!({"path":"kept","content":"k"})),
        shell("rm kept"),
    ]);
    server.prompt("ses_new", "go").await;
    for (review, required) in [
        (json!("1:shell"), Value::Null),
        (json!("1:edit"), Value::Null),
        (Value::Null, json!(true)),
    ] {
        let request = server.answer("ses_new", json!({"decision":"once"})).await;
        let about = &request["metadata"];
        assert_eq!(
            (&about["arcReview"], &about["required"]),
            (&review, &required)
        );
    }
    server.settle("ses_new").await;

    // Once a window showed that choice, ordinary work goes on without one. Another choice on disk,
    // which a command could have written, still asks.
    let shown = json!({"revision":1,"mode":"review","rules":["ask","ask","ask","ask"]});
    let accept = "experimental/session/ses_new/access";
    let (status, _) = server.send("PUT", accept, shown).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    fixture.run(vec![
        shell("printf alone"),
        // Looking outside the project is harmless too.
        shell("cd /usr; ls > /dev/null"),
        shell("rm kept"),
    ]);
    server.prompt("ses_new", "alone").await;
    let request = server.answer("ses_new", json!({"decision":"once"})).await;
    assert_eq!(request["metadata"]["command"], "rm kept", "{request}");
    server.settle("ses_new").await;
    choose("ses_new", "full");
    fixture.run(vec![shell("printf forged")]);
    server.prompt("ses_new", "forged").await;
    let request = server.answer("ses_new", json!({"decision":"once"})).await;
    assert_eq!(request["metadata"]["arcReview"], "5:shell");
    server.settle("ses_new").await;
    std::fs::remove_file(folder.join("approvals/ses_new.json")).unwrap();
    let nothing = json!({"revision":1,"mode":"ask","rules":["ask","ask","ask","ask"]});
    let (status, _) = server.send("PUT", accept, nothing).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // With the choice to be asked the user answers, and can allow the same work from then on, until
    // they take it back.
    choose("ses_ask", "ask");
    fixture.run(vec![shell("printf 2")]);
    server.prompt("ses_ask", "go").await;
    let request = server.answer("ses_ask", json!({"decision":"always"})).await;
    assert_eq!(request["metadata"]["required"], true);
    assert_eq!(request["message"], "shell (builtin)");
    assert_eq!(request["save"], json!(["printf *"]));
    server.settle("ses_ask").await;
    let script = "if true; then rm -f 'gone a'; fi";
    fixture.run(vec![shell("printf 3"), shell(script)]);
    server.prompt("ses_ask", "go").await;
    let request = server.answer("ses_ask", json!({"decision":"always"})).await;
    assert_eq!(request["save"], json!([script]), "{request}");
    server.settle("ses_ask").await;
    fixture.run(vec![shell(script), shell("rm -f 'gone b'")]);
    server.prompt("ses_ask", "go").await;
    let request = server.answer("ses_ask", json!({"decision":"once"})).await;
    assert_eq!(request["metadata"]["command"], "rm -f 'gone b'");
    server.settle("ses_ask").await;
    let saved = server.get("permission/saved?projectID=*").await;
    let kinds = [&saved[0]["action"], &saved[1]["action"]];
    assert_eq!(kinds, ["shell.program", "shell.command"], "{saved}");
    for own in saved.as_array().unwrap() {
        let path = format!("permission/saved/{}", own["id"].as_str().unwrap());
        let (status, _) = server.send("DELETE", &path, json!(null)).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }

    // A subagent works under the full access of the conversation that started it, and no other.
    choose("ses_custom", "ask");
    for (sid, review) in [
        ("ses_full", json!("5:shell")),
        ("ses_new", json!("1:shell")),
        ("ses_custom", Value::Null),
    ] {
        let agent = json!({"agent":"general","description":"Look","prompt":"go"});
        fixture.run(vec![
            ("subagent", agent),
            ("child:shell", json!({"command":"printf 2"})),
        ]);
        server.prompt(sid, "delegate").await;
        let child = server.child(sid).await;
        let request = server.answer(&child, json!({"decision":"once"})).await;
        assert_eq!(request["metadata"]["arcReview"], review, "{request}");
        server.reports(sid, 1).await;
    }

    // A rule allows, and settings that cannot be read allow nothing.
    settings(json!([{"action":"shell","effect":"allow","match":"printf"}]));
    fixture.run(vec![shell("printf 3")]);
    server.prompt("ses_rule", "go").await;
    assert_eq!(result(&server.settle("ses_rule").await[1]), "3");
    std::fs::write(folder.join("settings.json"), "{").unwrap();
    fixture.run(vec![shell("touch made")]);
    server.prompt("ses_broken", "go").await;
    let messages = server.settle("ses_broken").await;
    assert_eq!(messages[2]["outcome"], "failed", "{messages}");
    assert_eq!(
        messages[1]["error"]["message"],
        "Access settings cannot be read"
    );
    assert!(!fixture.project.join("made").exists());

    let history = std::fs::read_to_string(folder.join("history.jsonl")).unwrap();
    let origins = history
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .map(|line| {
            format!(
                "{} {}",
                line["effect"].as_str().unwrap(),
                line["origin"].as_str().unwrap()
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        origins,
        [
            "ask conversation",
            "deny global",
            "deny protected",
            "ask conversation",
            "ask conversation",
            "ask sensitive",
            "allow conversation",
            "allow conversation",
            "allow conversation",
            "ask sensitive",
            "ask conversation",
            "ask builtin",
            "allow engine",
            "ask sensitive",
            "allow engine",
            "ask sensitive",
            "allow engine",
            "ask conversation",
            "allow engine",
            "ask conversation",
            "allow engine",
            "ask builtin",
            "allow global"
        ]
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn protected_commands_run_at_once_and_ask_to_leave_the_project() {
    let mut fixture = scripted_project().await;
    let folder = fixture.home.join("Access");
    std::fs::create_dir_all(folder.join("approvals")).unwrap();
    let choice = json!({"revision":5,"mode":"protected","rules":["ask","ask","ask","ask"]});
    let path = folder.join("approvals/ses_kept.json");
    std::fs::write(path, choice.to_string()).unwrap();
    fixture.config["interactive"]["control"] = json!({"folder":folder,"internal":true});
    let server = Server::open(&fixture.home, &fixture.config);
    let shell = |line: &str| ("shell", json!({"command":line}));
    let away = fixture.home.join("away");
    let leave = format!("echo x > {}", away.display());

    // Nobody is asked, not even to look elsewhere, and nothing outside changes.
    fixture.run(vec![
        shell("echo in > made; cat made; echo t > $TMPDIR/t; cat $TMPDIR/t"),
        shell("cd /usr; pwd"),
        shell(&leave),
        shell(&format!(
            "cat {}",
            folder.join("approvals/ses_kept.json").display()
        )),
        ("shell", json!({"command":"echo later","background":true})),
    ]);
    server.prompt("ses_kept", "go").await;
    let messages = server.settle("ses_kept").await;
    assert_eq!(result(&messages[1]), "in\nt\n", "{messages}");
    assert_eq!(result(&messages[2]), "/usr\n");
    let failed = &messages[3]["content"][0]["state"]["content"];
    assert!(failed.to_string().contains("outside: true"), "{failed}");
    assert!(!away.exists());
    let offered = fixture.log.lock().unwrap()[0]["tools"].to_string();
    assert!(offered.contains("protected space"), "{offered}");

    // Outside, and for what is dangerous anywhere, the user is asked.
    fixture.run(vec![
        ("shell", json!({"command":leave,"outside":true})),
        shell("rm made"),
        ("write", json!({"path":"more","content":"m"})),
    ]);
    server.prompt("ses_kept", "again").await;
    let once = || json!({"decision":"once"});
    let mut asked = vec![];
    while asked.last().is_none_or(|own| own != "edit") {
        let request = server.answer("ses_kept", once()).await;
        asked.push(request["action"].as_str().unwrap().to_owned());
        if asked.last().unwrap() == "edit" {
            assert_eq!(request["metadata"]["arcReview"], "5:edit");
        }
    }
    server.settle("ses_kept").await;
    assert!(away.exists() && !fixture.project.join("made").exists());
    assert_eq!(
        asked.iter().filter(|own| *own == "shell").count(),
        2,
        "{asked:?}"
    );

    // Another conversation keeps asking, and its commands are not offered a way out.
    fixture.log.lock().unwrap().clear();
    fixture.run(vec![shell("echo asks")]);
    server.prompt("ses_other", "go").await;
    server.answer("ses_other", once()).await;
    server.settle("ses_other").await;
    let offered = fixture.log.lock().unwrap()[0]["tools"].to_string();
    assert!(!offered.contains("protected space"));
}

fn delegate(agent: &str, prompt: &str, session: &str) -> (&'static str, Value) {
    let input = json!({"agent":agent,"description":"Short label","prompt":prompt,"model":"","sessionID":session});
    ("subagent", input)
}

/// A command that ends once the project has a file of this name.
fn until(file: &str) -> Value {
    json!({"command":format!("while [ ! -e {file} ]; do sleep 0.05; done; echo {file}")})
}

#[tokio::test]
async fn a_subagent_works_beside_the_conversation_and_reports_to_it() {
    let mut fixture = scripted_project().await;
    fixture.config["interactive"]["permissions"] =
        json!([{"action":"shell","resource":"*","effect":"allow"}]);
    let server = Server::open(&fixture.home, &fixture.config);

    // The start is approved, and the conversation can end while the subagent works.
    fixture.run(vec![
        delegate("nobody", "x", ""),
        delegate("build", "x", ""),
        delegate("general", "x", "ses_missing"),
        delegate("explore", "find it", ""),
        ("child:shell", until("first")),
        ("child:write", json!({"path":"made","content":"x"})),
    ]);
    server.prompt("ses_main", "go").await;
    server.decide("ses_main", "once").await;
    let request = server
        .answer("ses_main", json!({"decision":"always"}))
        .await;
    assert_eq!(request["action"], "subagent");
    assert_eq!(request["resources"], json!(["explore"]));
    let messages = server.settle("ses_main").await;
    assert_eq!(result(&messages[1]), "Unknown agent: nobody");
    assert!(result(&messages[2]).contains("cannot run as a subagent"));
    assert_eq!(
        result(&messages[3]),
        "Subagent session not found: ses_missing"
    );
    let child = server.child("ses_main").await;
    let started = &messages[4]["content"][0]["state"];
    assert_eq!(started["metadata"]["sessionID"], child.as_str());
    let (_, session) = server
        .send("GET", &format!("session/{child}"), json!({}))
        .await;
    assert_eq!(session["data"]["agent"], "explore");
    assert_eq!(session["data"]["title"], "Short label");

    std::fs::write(fixture.project.join("first"), "").unwrap();
    let told = server.reports("ses_main", 1).await;
    let text = format!(
        "<background-result kind=\"subagent\" sessionID=\"{child}\" state=\"completed\" description=\"Short label\">\ndone\n</background-result>"
    );
    assert_eq!(told[0]["text"], text);
    let messages = server.settle(&child).await;
    assert_eq!(messages[0]["text"], format!("{SPAWNED}\nfind it"));
    assert_eq!(messages[1]["agent"], "explore");
    // It can only look, whatever it tries.
    assert!(
        result(&messages[2]).contains("blocks edit on made"),
        "{messages}"
    );
    let asked = fixture.log.lock().unwrap().clone();
    let asked = asked
        .iter()
        .find(|body| body["messages"].to_string().contains(SPAWNED))
        .unwrap();
    assert!(
        asked["system"]
            .to_string()
            .contains("file search specialist")
    );
    let tools = asked["tools"].as_array().unwrap().iter();
    let tools = tools
        .map(|tool| tool["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(tools, ["read", "glob", "grep", "shell", "websearch"]);

    // Continued as another agent, whose own work is listed until it ends.
    fixture.run(vec![
        delegate("general", "more", &child),
        (
            "child:shell",
            json!({"command":until("second")["command"],"background":true}),
        ),
    ]);
    server.prompt("ses_main", "again").await;
    server.decide("ses_main", "once").await;
    let told = server.reports("ses_main", 2).await;
    let text = told[1]["text"].as_str().unwrap();
    assert!(text.contains("state=\"running\"") && text.contains("still running:\n- shell (sh_"));
    std::fs::write(fixture.project.join("second"), "").unwrap();
    let told = server.reports("ses_main", 3).await;
    assert!(
        told[2]["text"]
            .as_str()
            .unwrap()
            .contains("state=\"completed\"")
    );
    let messages = server.settle(&child).await.to_string();
    assert!(messages.contains("agent-switched") && messages.contains("\"agent\":\"general\""));

    // Subagents can have their own, and no further.
    let depth = json!({"agent":"explore","description":"Deep","prompt":"x"});
    fixture.run(vec![
        delegate("general", "deeper", ""),
        ("child:subagent", depth.clone()),
    ]);
    server.prompt("ses_deep", "go").await;
    server.decide("ses_deep", "always").await;
    let child = server.child("ses_deep").await;
    let below = server.child(&child).await;
    server.reports(&child, 1).await;
    fixture.run(vec![("child:subagent", depth)]);
    server.prompt(&below, "go on").await;
    let messages = server.settle(&below).await;
    assert!(
        messages
            .to_string()
            .contains("Subagent depth limit reached (2)")
    );
    drop(server);
    named_by_events(&fixture.home, &["agent-switched", "idle"]);
}

#[tokio::test]
async fn a_message_joins_the_work_and_a_stop_is_reported() {
    let mut fixture = scripted_project().await;
    fixture.config["interactive"]["permissions"] = json!([
        {"action":"shell","resource":"*","effect":"allow"},
        {"action":"subagent","resource":"*","effect":"allow"},
        {"action":"subagent","resource":"explore","effect":"deny"}
    ]);
    let server = Server::open(&fixture.home, &fixture.config);
    fixture.run(vec![
        delegate("general", "work", ""),
        ("child:shell", until("go")),
    ]);
    server.prompt("ses_main", "go").await;
    let child = server.child("ses_main").await;
    server.settle("ses_main").await;
    let offered = fixture.log.lock().unwrap()[0]["tools"].to_string();
    assert!(offered.contains("- general:") && !offered.contains("- explore:"));

    // Both sessions get what arrives between two steps, without another execution.
    fixture.run(vec![delegate("general", "one more thing", &child)]);
    server.prompt("ses_main", "tell it").await;
    server.settle("ses_main").await;
    std::fs::write(fixture.project.join("go"), "").unwrap();
    server.reports("ses_main", 1).await;
    let messages = server.settle(&child).await;
    let kinds = messages.as_array().unwrap().iter();
    let kinds = kinds
        .map(|item| item["type"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        ["user", "assistant", "user", "assistant", "idle"],
        "{messages}"
    );
    assert_eq!(messages[2]["text"], "one more thing");

    // The user stops one, and the conversation hears of it.
    fixture.run(vec![
        delegate("general", "long", &child),
        ("child:shell", until("never")),
    ]);
    server.prompt("ses_main", "go").await;
    let active = format!("session/{child}/interrupt");
    loop {
        let (_, stopped) = server.send("POST", &active, json!({})).await;
        if stopped["interrupted"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let told = server.reports("ses_main", 2).await;
    assert_eq!(told[1]["metadata"]["state"], "cancelled");
    fixture.script.lock().unwrap().clear();

    // So does the one whose subagent was cut off with the service, once that is back. It decides
    // whether the subagent goes on.
    fixture.run(vec![
        delegate("general", "long", &child),
        ("child:shell", until("never")),
    ]);
    server.prompt("ses_main", "go").await;
    server.settle("ses_main").await;
    drop(server);
    let server = Server::open(&fixture.home, &fixture.config);
    let told = server.reports("ses_main", 3).await;
    let messages = server.settle("ses_main").await.to_string();
    assert_eq!(messages.matches("\"notice\":\"restart\"").count(), 1);
    let messages = server.settle(&child).await.to_string();
    assert_eq!(messages.matches("\"notice\":\"restart\"").count(), 0);
    assert!(
        told[2]["text"]
            .as_str()
            .unwrap()
            .contains("service stopped")
    );
}

#[tokio::test]
async fn policies_forbid_whatever_the_user_and_the_rules_allow() {
    let mut fixture = scripted_project().await;
    let local = json!({"type":"local","command":["/bin/cat"]});
    fixture.config["interactive"]["mcp"] = json!({"servers":{"other":local}});
    fixture.config["interactive"]["extensions"] = json!([fixture.project.join("missing.js")]);
    fixture.config["interactive"]["permissions"] =
        json!([{"action":"*","resource":"*","effect":"allow"}]);
    fixture.config["interactive"]["policies"] = json!([
        {"action":"mcp.use","resource":"*","effect":"deny"},
        {"action":"mcp.use","resource":"McpHub","effect":"allow"},
        {"action":"skill.use","resource":"*","effect":"deny"},
        {"action":"websearch.use","resource":"*","effect":"deny"},
        {"action":"plugin.use","resource":"*","effect":"deny"},
        {"action":"integration.connect","resource":"exa","effect":"deny"},
        {"action":"tool.use","resource":"shell:printf no*","effect":"deny"},
        {"action":"experimental.tool.auto","resource":"edit:*","effect":"deny"}
    ]);
    let server = Server::open(&fixture.home, &fixture.config);
    assert_eq!(server.get("mcp").await, json!([]));
    let put = "experimental/mcp/other";
    let (status, _) = server.send("PUT", put, json!({"config":local})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let account = json!({"integrationID":"exa","value":{"type":"key","key":"fixture"}});
    let (status, body) = server.send("POST", "credential", account).await;
    assert_eq!(
        (status, &body["kind"]),
        (StatusCode::BAD_REQUEST, &json!("integration_policy"))
    );

    fixture.run(vec![
        ("shell", json!({"command":"printf yes"})),
        ("shell", json!({"command":"printf no"})),
        ("write", json!({"path":"a","content":"x"})),
    ]);
    server.prompt("ses_policy", "go").await;
    let request = server
        .answer("ses_policy", json!({"decision":"always"}))
        .await;
    assert_eq!(request["action"], "edit");
    assert_eq!(request["metadata"]["required"], true);
    assert!(request["save"].is_null());
    let messages = server.settle("ses_policy").await;
    assert_eq!(result(&messages[1]), "yes");
    assert_eq!(result(&messages[2]), "Blocked by configuration policy");
    assert_eq!(server.get("permission/saved").await, json!([]));
}

#[tokio::test]
async fn configuration_files_set_agents_rules_servers_and_instructions() {
    let mut fixture = scripted_project().await;
    let (home, project) = (fixture.home.clone(), fixture.project.clone());
    let write = |path: std::path::PathBuf, text: &str| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let guide = Router::new().route("/guide", axum::routing::get(|| async { "Remote guide." }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/guide", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, guide).await.unwrap() });
    write(home.join(".config/opencode/AGENTS.md"), "Own rules.");
    write(
        home.join(".config/opencode/opencode.jsonc"),
        r#"{
            // The later file wins.
            "permissions": [{"action": "shell", "resource": "*", "effect": "deny"},],
            "agents": {"general": {"disabled": true}, "title": {"model": "a/b"}},
        }"#,
    );
    write(home.join("notes/one.md"), "First note.");
    write(home.join("notes/two.md"), "Second note.");
    let more = json!({
        "instructions":["~/notes/*.md", address, "docs/guide.md", home.join("missing.md")],
        "permission":{"bash":{"*":"allow","printf no*":"deny"}},
        "mcp":{"servers":{
            "Hub":{"type":"local","command":["/bin/cat"],"codemode":false,"disabled":true},
            "Other":{"type":"local","command":["/bin/cat"],"disabled":true}}},
        "websearch":false,
        "policies":[
            {"action":"mcp.use","resource":"*","effect":"deny"},
            {"action":"mcp.use","resource":"Hub","effect":"allow"},
            {"action":"tool.use","resource":"write:*","effect":"deny"}]
    });
    write(home.join("more.json"), &more.to_string());
    write(project.join("docs/guide.md"), "Project guide.");
    write(
        project.join("opencode.json"),
        r#"{"default_agent":"reviewer","policies":[{"action":"mcp.use","resource":"*","effect":"allow"}]}"#,
    );
    write(
        project.join(".opencode/agents/reviewer.md"),
        "---\ndescription: Reviews\nmode: all\nsteps: 2\npermissions:\n  - {action: edit, resource: '*', effect: deny}\nrequest:\n  headers: {x-agent: review}\n  body: {temperature: 0.5}\n---\nReview only.",
    );
    write(
        home.join("system/opencode.json"),
        r#"{"policies":[{"action":"tool.use","resource":"shell:printf secret*","effect":"deny"}]}"#,
    );
    fixture.config["interactive"]["config"] =
        json!({"file":home.join("more.json"),"system":home.join("system")});
    let server = Server::open(&home, &fixture.config);

    let agents = server.get("agent").await;
    let names = agents.as_array().unwrap().iter();
    let names = names
        .map(|agent| agent["id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "reviewer",
            "build",
            "explore",
            "compaction",
            "title",
            "plan",
            "coordinator",
            "arccode-review",
            "arccode-compare"
        ]
    );
    assert_eq!(agents[0]["steps"], 2);
    // A project cannot bring back what the user refused.
    let servers = server.get("mcp").await;
    assert_eq!(servers.as_array().unwrap().len(), 1);
    assert_eq!(servers[0]["name"], "Hub");

    fixture.run(vec![
        ("shell", json!({"command":"printf yes"})),
        ("shell", json!({"command":"printf no"})),
    ]);
    server.prompt("ses_conf", "go").await;
    let messages = server.settle("ses_conf").await;
    assert_eq!(messages[1]["agent"], "reviewer");
    assert_eq!(result(&messages[1]), "yes");
    // The second call came with the last step, which cannot use tools.
    assert_eq!(messages.as_array().unwrap().len(), 4, "{messages}");
    let sent = fixture.log.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["temperature"], 0.5);
    assert!(sent[1].to_string().contains("This is your last step"));
    let tools = sent[0]["tools"].to_string();
    assert!(!tools.contains("\"write\"") && tools.contains("\"shell\""));
    let system = sent[0]["system"].to_string();
    let mut place = 0;
    for text in [
        "Review only.",
        "Own rules.",
        "First note.",
        "Second note.",
        "Remote guide.",
        "Project guide.",
        "Today's date",
    ] {
        let found = system
            .find(text)
            .unwrap_or_else(|| panic!("{text}: {system}"));
        assert!(found > place || place == 0, "{text}");
        place = found;
    }
    assert!(!system.contains("You are an AI agent"));

    // Another agent takes over with the next prompt.
    let choose =
        |agent: &'static str| server.send("POST", "session/ses_conf/agent", json!({"agent":agent}));
    assert_eq!(choose("general").await.0, StatusCode::NOT_FOUND);
    assert_eq!(choose("build").await.0, StatusCode::NO_CONTENT);
    fixture.run(vec![
        ("shell", json!({"command":"printf no"})),
        ("shell", json!({"command":"printf secret"})),
        (
            "subagent",
            json!({"agent":"general","description":"x","prompt":"x"}),
        ),
    ]);
    server.prompt("ses_conf", "again").await;
    let messages = server.settle("ses_conf").await;
    let text = messages.to_string();
    assert!(text.contains("blocks shell on printf no"), "{text}");
    assert!(text.contains("Blocked by configuration policy"));
    assert!(text.contains("Unknown agent: general"));
}

/// Names conversations with its own answers, and says what each call consumed.
async fn naming(State(log): State<Log>, Json(body): Json<Value>) -> Response {
    let asked = body["system"]
        .to_string()
        .contains("You name conversations");
    let count = {
        let mut log = log.lock().unwrap();
        let earlier = log.iter().filter(|own| own["system"] == body["system"]);
        let count = earlier.count();
        log.push(body);
        count
    };
    let names = ["\n  Parser tests \nmore", "Lexer tests"];
    let said = if asked { names[count.min(1)] } else { "done" };
    let start = json!({"type":"text","text":""});
    sse(&[
        json!({"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"m",
            "usage":{"input_tokens":10,"cache_read_input_tokens":30,"cache_creation_input_tokens":5,"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":start}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":said}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":7}}),
        json!({"type":"message_stop"}),
    ])
}

#[tokio::test]
async fn conversations_are_named_and_their_usage_is_counted() {
    let mut fixture = scripted_project().await;
    let log = Log::default();
    let app = Router::new()
        .route("/v1/messages", post(naming))
        .with_state(log.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    fixture.config["localModels"][0]["remote"]["baseURL"] =
        json!(format!("http://127.0.0.1:{port}/v1"));
    let server = Server::open(&fixture.home, &fixture.config);
    let titled = async |sid: &str, wanted: &str| {
        let path = format!("session/{sid}");
        for _ in 0..500 {
            let session = server.get(&path).await;
            if session["title"] == wanted {
                return session;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{}", server.get(&path).await)
    };
    server.prompt("ses_one", "add tests to the parser").await;
    server.settle("ses_one").await;
    let session = titled("ses_one", "Parser tests").await;
    // One call for the answer and one for the name.
    let twice = json!({"input":20,"output":14,"reasoning":0,"cache":{"read":60,"write":10}});
    assert_eq!(session["tokens"], twice);
    let messages = server.get("session/ses_one/message?order=asc").await;
    let answer = &messages[1];
    let once = json!({"input":10,"output":7,"reasoning":0,"cache":{"read":30,"write":5}});
    assert_eq!(answer["tokens"], once);

    // A second message keeps the name. Clearing it asks for another one.
    server.prompt("ses_one", "now the lexer").await;
    server.settle("ses_one").await;
    assert_eq!(log.lock().unwrap().len(), 3);
    let empty = json!({"title":""});
    let (status, _) = server.send("PATCH", "session/ses_one", empty).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    titled("ses_one", "Lexer tests").await;
    let asked = log.lock().unwrap().last().unwrap()["messages"].to_string();
    for part in [
        "Original request:\\nadd tests",
        "User: now the lexer",
        "Current title: Parser tests",
    ] {
        assert!(asked.contains(part), "{asked}");
    }

    // A name the user gave stays.
    let own = json!({"id":"ses_two","title":"Mine"});
    server.post("session", own).await;
    server
        .post("session/ses_two/prompt", json!({"text":"hi"}))
        .await;
    server.settle("ses_two").await;
    assert_eq!(log.lock().unwrap().len(), 5);
}

const SUMMARY: &str = "## Objective\n- Summed up";

struct Reader {
    log: Log,
    /// The longest request it takes, in characters.
    limit: std::sync::atomic::AtomicUsize,
    /// What it says it read.
    read: std::sync::atomic::AtomicU64,
}

/// Sums up when asked, and refuses what is too long.
async fn reading(State(own): State<Arc<Reader>>, Json(body): Json<Value>) -> Response {
    use std::sync::atomic::Ordering::Relaxed;
    if body["system"]
        .to_string()
        .contains("You name conversations")
    {
        return reply(&[text("Name")], "end_turn");
    }
    let messages = body["messages"].to_string();
    own.log.lock().unwrap().push(body);
    if messages.len() > own.limit.load(Relaxed) {
        let error = json!({"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 9 tokens > 8 maximum"}});
        return (StatusCode::BAD_REQUEST, Json(error)).into_response();
    }
    let said = if messages.contains("structured summary")
        || messages.contains("Update the existing checkpoint")
    {
        SUMMARY
    } else {
        "done"
    };
    let start = json!({"type":"text","text":""});
    let read = own.read.load(Relaxed);
    sse(&[
        json!({"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"m",
            "usage":{"input_tokens":read,"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":start}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":said}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":7}}),
        json!({"type":"message_stop"}),
    ])
}

#[tokio::test]
async fn long_conversations_are_summed_up() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut fixture = scripted_project().await;
    let own = Arc::new(Reader {
        log: Log::default(),
        limit: usize::MAX.into(),
        read: 100.into(),
    });
    let app = Router::new()
        .route("/v1/messages", post(reading))
        .with_state(own.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let model = &mut fixture.config["localModels"][0];
    model["remote"]["baseURL"] = json!(format!("http://127.0.0.1:{port}/v1"));
    model["catalog"] = json!({"context":100_000,"output":2048,"released":1_700_000_000_000_u64});
    let server = Server::open(&fixture.home, &fixture.config);
    let last = || own.log.lock().unwrap().last().unwrap()["messages"].to_string();
    let count = || own.log.lock().unwrap().len();
    let kinds = |messages: &Value| {
        let messages = messages.as_array().unwrap().iter();
        let kinds = messages.map(|item| item["type"].as_str().unwrap().to_owned());
        kinds
            .filter(|kind| kind != "idle" && kind != "system")
            .collect::<Vec<_>>()
    };

    // Nothing to sum up yet.
    server.post("session", json!({"id":"ses_one"})).await;
    let compact = "session/ses_one/compact";
    let reply = server.post(compact, json!({"id":"msg_first"})).await;
    assert_eq!(reply.status(), StatusCode::OK);
    let messages = server.settle("ses_one").await;
    assert_eq!(messages[0]["status"], "failed", "{messages}");
    assert_eq!(messages[0]["error"]["type"], "compaction.unavailable");
    assert_eq!(count(), 0);

    // The user asks. The latest exchange stays readable beside the summary, and nothing is answered.
    server.prompt("ses_one", "first question").await;
    server.settle("ses_one").await;
    server.prompt("ses_one", "second question").await;
    server.settle("ses_one").await;
    let asked = server.post(compact, json!({"id":"msg_asked"})).await;
    let asked = asked.json::<Value>().await.unwrap();
    assert_eq!(asked["data"]["type"], "compaction");
    let messages = server.settle("ses_one").await;
    assert_eq!(count(), 3);
    assert!(last().contains("first question"));
    let done = messages.as_array().unwrap().iter();
    let done = done
        .filter(|item| item["id"] == "msg_asked")
        .collect::<Vec<_>>();
    assert_eq!(done[0]["status"], "completed", "{messages}");
    assert_eq!(done[0]["reason"], "manual");
    assert_eq!(done[0]["summary"], SUMMARY);
    assert_eq!(done[0]["tokens"]["input"], 100);
    let taken = server.post(compact, json!({"id":"msg_asked"})).await;
    assert_eq!(taken.status(), StatusCode::CONFLICT);

    // The next question goes with the summary instead of what it replaces.
    own.read.store(90_000, Relaxed);
    server.prompt("ses_one", "third question").await;
    server.settle("ses_one").await;
    let sent = last();
    assert!(sent.contains("<conversation-checkpoint>") && sent.contains("Summed up"));
    assert!(sent.contains("[User]: second question"));
    assert!(!sent.contains("first question"), "{sent}");

    // That reply filled the window, so the next question is summed up first.
    own.read.store(200, Relaxed);
    server.prompt("ses_one", "fourth question").await;
    let messages = server.settle("ses_one").await;
    let shown = kinds(&messages);
    assert_eq!(
        shown[shown.len() - 3..],
        ["user", "compaction", "assistant"]
    );
    assert_eq!(count(), 6);
    let log = own.log.lock().unwrap()[4]["messages"].to_string();
    assert!(log.contains("Update the existing checkpoint"));
    assert!(last().contains("[User]: fourth question"));

    // A refusal for length is recovered once, with a shorter text.
    let long = "word ".repeat(12_000);
    server.prompt("ses_one", &long).await;
    server.settle("ses_one").await;
    own.limit.store(40_000, Relaxed);
    let before = count();
    server.prompt("ses_one", "last question").await;
    let messages = server.settle("ses_one").await;
    let shown = kinds(&messages);
    assert_eq!(
        shown[shown.len() - 3..],
        ["user", "compaction", "assistant"],
        "{shown:?}"
    );
    assert!(count() >= before + 3);
    assert!(last().contains("last question"));
    drop(server);
    named_by_events(&fixture.home, &["compaction", "idle"]);
}

#[tokio::test]
async fn the_agent_that_plans_only_writes_plans() {
    let fixture = scripted_project().await;
    let server = Server::open(&fixture.home, &fixture.config);
    let last = || fixture.log.lock().unwrap().last().unwrap().clone();
    let choose = async |agent: &str| {
        let body = json!({"agent":agent});
        server.post("session/ses_plan/agent", body).await;
    };
    let plans = fixture.home.join(".opencode/plan");
    let folder = plans.to_str().unwrap();
    fixture.run(vec![]);
    server.prompt("ses_plan", "hello").await;
    server.settle("ses_plan").await;
    assert!(!last().to_string().contains("Plan mode"));

    choose("plan").await;
    fixture.run(vec![("write", json!({"path":"a.txt","content":"x"}))]);
    server.prompt("ses_plan", "write it").await;
    server.settle("ses_plan").await;
    let sent = last().to_string();
    assert!(sent.contains("You are in Plan mode."));
    let told = format!("Cannot use write to modify files outside the Plan directory: {folder}");
    assert!(sent.contains(&told), "{sent}");
    assert!(!fixture.project.join("a.txt").exists());

    choose("build").await;
    fixture.run(vec![]);
    server.prompt("ses_plan", "go").await;
    server.settle("ses_plan").await;
    let sent = last().to_string();
    assert!(sent.contains("you are NO LONGER in Plan mode"));

    // A copy is told so with its next prompt.
    let (_, copy) = server
        .send("POST", "session/ses_plan/fork", json!({}))
        .await;
    let copy = copy["data"]["id"].as_str().unwrap().to_owned();
    server.prompt(&copy, "and here").await;
    let messages = server.settle(&copy).await;
    assert!(messages.to_string().contains("Fork notice"));
    assert!(
        last()
            .to_string()
            .contains("copied up to the previous message")
    );
}

#[test]
fn links_open_conversations_messages_and_projects() {
    let read = |url| message_link::parts(url, &["arc"]);
    assert_eq!(read("arc://session/ses_1"), Some(("ses_1", None)));
    let message = "arc://session/ses_1?message=msg_2";
    assert_eq!(read(message), Some(("ses_1", Some("msg_2"))));
    assert_eq!(read("arc://session/bnd_3"), Some(("bnd_3", None)));
    assert_eq!(read("arc://session/bnd_3?message=msg_2"), None);
    assert_eq!(read("arc://session/bnd_"), None);
    assert_eq!(read("arc://project/bnd_3"), None);
    assert_eq!(read("web://session/bnd_3"), None);
}

#[tokio::test]
async fn chats_are_filed_in_projects() {
    let fixture = scripted_project().await;
    let server = Server::open(&fixture.home, &fixture.config);
    let kept = async || server.get("experimental/binder").await;
    fixture.run(vec![]);
    server.prompt("ses_filed", "go").await;
    server.settle("ses_filed").await;

    let path = "experimental/binder";
    let (status, _) = server.send("POST", path, json!({"name":"  "})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let new = json!({"name":" Holidays ","sessionID":"ses_filed"});
    let (status, made) = server.send("POST", path, new).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let own = kept().await["projects"][0].clone();
    assert_eq!(own["name"], "Holidays");
    assert_eq!(kept().await["chats"]["ses_filed"], own["id"]);

    // Out of it, then back.
    let out = json!({"sessionID":"ses_filed","project":null});
    assert_eq!(server.send("PUT", path, out).await.0, StatusCode::OK);
    assert_eq!(kept().await["chats"], json!({}));
    let lost = json!({"sessionID":"ses_filed","project":"bnd_none"});
    assert_eq!(server.send("PUT", path, lost).await.0, 404);
    let nobody = json!({"sessionID":"ses_none","project":own["id"]});
    assert_eq!(server.send("PUT", path, nobody).await.0, 400);

    // A draft is filed by its folder, and the chat it becomes takes its place.
    let session = server.get("session/ses_filed").await;
    let folder = &session["location"]["directory"];
    assert!(folder.is_string(), "{session}");
    let draft = json!({"directory":"/nowhere/yet","project":own["id"]});
    assert_eq!(server.send("PUT", path, draft).await.0, StatusCode::OK);
    assert_eq!(kept().await["drafts"].as_array().unwrap().len(), 1);
    let draft = json!({"directory":folder,"project":own["id"]});
    assert_eq!(server.send("PUT", path, draft).await.0, StatusCode::OK);
    assert_eq!(kept().await["chats"]["ses_filed"], own["id"]);
    assert_eq!(kept().await["drafts"].as_array().unwrap().len(), 1);

    let one = format!("{path}/{}", own["id"].as_str().unwrap());
    let edit = json!({"name":"Trips","pinned":true});
    assert_eq!(server.send("PATCH", &one, edit).await.0, StatusCode::OK);
    assert_eq!(kept().await["projects"][0]["name"], "Trips");
    assert_eq!(kept().await["projects"][0]["pinned"], true);

    // Without its project the chat is still there; without the chat nothing is left of it.
    assert_eq!(server.send("DELETE", &one, json!({})).await.0, 200);
    assert_eq!(kept().await, json!({"projects":[],"chats":{},"drafts":[]}));
    assert_eq!(server.get("session/ses_filed").await["id"], "ses_filed");
    let new = json!({"name":"Home","sessionID":"ses_filed"});
    server.send("POST", path, new).await;
    server.send("DELETE", "session/ses_filed", json!({})).await;
    assert_eq!(kept().await["chats"], json!({}));
    assert_eq!(kept().await["projects"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn what_is_left_to_decide_waits_until_it_is_answered() {
    let fixture = scripted_project().await;
    let server = Server::open(&fixture.home, &fixture.config);
    let points = async || server.get("experimental/point").await;
    let add = |question: &str| {
        let point = json!({"question":question,"context":"Why.","options":["Go","No"]});
        ("to_decide", json!({"add":[point]}))
    };
    fixture.run(vec![add("Ship it?"), add("Which icon?"), add("ship  IT?")]);
    server.prompt("ses_left", "go").await;
    server.settle("ses_left").await;
    let waiting = points().await;
    assert_eq!(waiting.as_array().unwrap().len(), 2, "{waiting}");
    assert!(waiting.to_string().contains("Which icon?"));
    let find = |all: &Value, question: &str| {
        let mut all = all.as_array().unwrap().iter();
        all.find(|own| own["question"] == question).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (ship, which) = (find(&waiting, "ship  IT?"), find(&waiting, "Which icon?"));
    assert_eq!(waiting[0]["sessionID"], "ses_left");

    // Put aside, it still waits.
    let path = format!("experimental/point/{which}");
    let (status, _) = server.send("PUT", &path, json!({"later":true})).await;
    assert_eq!(status, StatusCode::OK);
    let all = points().await;
    let aside = all.as_array().unwrap().iter();
    let aside = aside.filter(|own| own["later"] == true).collect::<Vec<_>>();
    assert_eq!(aside.len(), 1);
    // Until the next morning.
    let wait = aside[0]["until"].as_i64().unwrap() - arccode_server::conversation::now();
    assert!((7 * 3_600_000..=33 * 3_600_000).contains(&wait), "{wait}");

    // The answer is a message of the user, and the agent is told what still waits.
    fixture.log.lock().unwrap().clear();
    let path = format!("experimental/point/{ship}/answer");
    let (status, _) = server.send("POST", &path, json!({"text":" "})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, sent) = server.send("POST", &path, json!({"text":"Go"})).await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let messages = server.settle("ses_left").await;
    assert!(
        messages.to_string().contains(r"> ship  IT?\n\nGo"),
        "{messages}"
    );
    let log = fixture.log.lock().unwrap()[0].to_string();
    assert!(log.contains("left the user to decide") && log.contains(&which));
    let (status, _) = server.send("POST", &path, json!({"text":"Go"})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Raised again, it is still the same point.
    fixture.run(vec![add("which ICON?"), add("Which icon?")]);
    server.prompt("ses_left", "go").await;
    server.settle("ses_left").await;
    assert_eq!(find(&points().await, "Which icon?"), which);

    // Several are answered with one message, all or none.
    fixture.run(vec![add("Dark?"), add("Sound?")]);
    server.prompt("ses_left", "go").await;
    server.settle("ses_left").await;
    let all = points().await;
    let (dark, sound) = (find(&all, "Dark?"), find(&all, "Sound?"));
    let listed = server.get("session/ses_left/message?order=asc").await;
    let raised = all.as_array().unwrap().iter();
    let raised = raised.map(|own| own["messageID"].as_str().unwrap());
    let of = |id: &str| {
        let mut all = listed.as_array().unwrap().iter();
        all.any(|own| own["id"] == id && own["type"] == "assistant")
    };
    assert!(raised.into_iter().all(of), "{all}");
    let both = |last: &str| json!({"answers":[{"id":dark,"text":"Yes"},{"id":last,"text":"No"}]});
    let all = "experimental/point";
    assert_eq!(server.send("POST", all, both(&dark)).await.0, 400);
    assert_eq!(server.send("POST", all, both("pnt_gone")).await.0, 404);
    assert_eq!(points().await.as_array().unwrap().len(), 3);
    let (status, sent) = server.send("POST", all, both(&sound)).await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let messages = server.settle("ses_left").await;
    let said = r"> Dark?\n\nYes\n\n> Sound?\n\nNo";
    assert!(messages.to_string().contains(said), "{messages}");
    assert_eq!(points().await.as_array().unwrap().len(), 1);

    // The agent takes away what was settled in the conversation.
    fixture.run(vec![("to_decide", json!({"done":[which]}))]);
    server.prompt("ses_left", "keep the icon").await;
    server.settle("ses_left").await;
    assert_eq!(points().await, json!([]));

    // A deleted conversation leaves nothing.
    fixture.run(vec![add("Later?"), add("Never?")]);
    server.prompt("ses_left", "go").await;
    server.settle("ses_left").await;
    let never = find(&points().await, "Never?");
    let path = format!("experimental/point/{never}");
    assert_eq!(server.send("DELETE", &path, json!({})).await.0, 200);
    assert_eq!(points().await.as_array().unwrap().len(), 1);
    server.send("DELETE", "session/ses_left", json!({})).await;
    assert_eq!(points().await, json!([]));
}

#[tokio::test]
async fn the_model_can_ask_the_user() {
    let fixture = scripted_project().await;
    let server = Server::open(&fixture.home, &fixture.config);
    let asked = json!({"questions":[
        {"question":"Which color?","header":"Color","options":[{"label":"Red","description":"warm"}]},
        {"question":"Which sizes?","header":"Sizes","multiple":true,"options":[{"label":"S","description":"small"}]},
        {"question":"Why?","header":"Why","options":[]}]});
    let waiting = async |sid: &str| {
        let path = format!("session/{sid}/form");
        for _ in 0..500 {
            let forms = server.get(&path).await;
            if forms[0]["id"].is_string() {
                return forms[0].clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no form")
    };
    let last = |messages: &Value| {
        let calls = messages.as_array().unwrap().iter().rev();
        let mut calls = calls.filter(|item| item["content"][0]["type"] == "tool");
        calls.next().unwrap()["content"][0]["state"].clone()
    };

    fixture.run(vec![("question", asked.clone())]);
    server.prompt("ses_ask", "go").await;
    let form = waiting("ses_ask").await;
    assert_eq!(form["metadata"]["kind"], "question");
    assert_eq!(form["metadata"]["tool"]["id"], "call_question");
    assert_eq!(form["fields"][0]["title"], "Color");
    assert_eq!(form["fields"][1]["type"], "multiselect");
    assert_eq!(server.get("form").await[0], form);
    let path = format!("session/ses_ask/form/{}", form["id"].as_str().unwrap());
    let answer = json!({"answer":{"q0":"Blue","q1":["S","XL"]}});
    let (status, _) = server
        .send("POST", &format!("{path}/reply"), answer.clone())
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let messages = server.settle("ses_ask").await;
    let state = last(&messages);
    assert_eq!(
        state["metadata"]["answers"],
        json!([["Blue"], ["S", "XL"], []])
    );
    assert_eq!(
        state["content"][0]["text"],
        "User has answered your questions: \"Which color?\"=\"Blue\", \"Which sizes?\"=\"S, XL\", \"Why?\"=\"Unanswered\". You can now continue with the user's answers in mind."
    );
    let (status, body) = server.send("POST", &format!("{path}/reply"), answer).await;
    assert_eq!(
        (status, &body["_tag"]),
        (StatusCode::CONFLICT, &json!("FormAlreadySettledError"))
    );

    // Closing the form ends the work. A client that cannot ask says why, and the model goes on.
    for (query, told, asked_again) in [
        ("", "The user dismissed this question", 0),
        ("?message=Nobody%20is%20here", "Nobody is here", 1),
    ] {
        let before = fixture.log.lock().unwrap().len();
        fixture.run(vec![("question", asked.clone())]);
        server.prompt("ses_ask", "again").await;
        let form = waiting("ses_ask").await;
        let path = format!(
            "session/ses_ask/form/{}{query}",
            form["id"].as_str().unwrap()
        );
        let (status, _) = server.send("DELETE", &path, json!({})).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let messages = server.settle("ses_ask").await;
        assert_eq!(last(&messages)["error"]["message"], told, "{messages}");
        assert_eq!(fixture.log.lock().unwrap().len(), before + 1 + asked_again);
    }

    // A message sent instead of an answer reaches the model at once. One that waits its turn does
    // not close the question.
    fixture.run(vec![("question", asked.clone())]);
    server.prompt("ses_ask", "once more").await;
    let form = waiting("ses_ask").await;
    let later = json!({"text":"for later","delivery":"queue"});
    server.post("session/ses_ask/prompt", later).await;
    assert_eq!(waiting("ses_ask").await["id"], form["id"]);
    let before = fixture.log.lock().unwrap().len();
    server.prompt("ses_ask", "something else").await;
    let messages = server.settle("ses_ask").await;
    let told = last(&messages)["error"]["message"].clone();
    assert!(told.as_str().unwrap().contains("sent a message instead"));
    let next = fixture.log.lock().unwrap()[before].to_string();
    assert!(next.contains("something else") && !next.contains("for later"));

    // Stopping the work takes the form back.
    fixture.run(vec![("question", asked)]);
    server.prompt("ses_ask", "stop").await;
    let form = waiting("ses_ask").await;
    server.post("session/ses_ask/interrupt", json!({})).await;
    server.settle("ses_ask").await;
    let path = format!("session/ses_ask/form/{}", form["id"].as_str().unwrap());
    assert_eq!(server.get(&path).await["state"]["status"], "cancelled");

    // Clients and extensions can show their own.
    let own = json!({"id":"frm_own","title":"Mine","fields":[{"key":"a","type":"boolean"}]});
    for wanted in [StatusCode::OK, StatusCode::CONFLICT] {
        let (status, _) = server
            .send("POST", "session/ses_ask/form", own.clone())
            .await;
        assert_eq!(status, wanted);
    }
}

#[tokio::test]
async fn a_question_waits_across_a_restart_without_its_model() {
    let mut fixture = scripted_project().await;
    let options = json!({"permission":"allow"});
    std::fs::write(fixture.project.join("opencode.json"), options.to_string()).unwrap();
    fixture.config["interactive"]["config"] = json!({"system":fixture.home.join("system")});
    let asked = || fixture.log.lock().unwrap().len();
    let question = json!({"questions":[
        {"question":"The red one is warm.\n\nWhich color?","header":"Color","options":[{"label":"Red","description":"warm"}]},
        {"question":"Which sizes?","header":"Sizes","multiple":true,"options":[{"label":"S","description":"small"}]}]});
    let waiting = async |server: &Server, sid: &str| {
        for _ in 0..500 {
            let forms = server.get(&format!("session/{sid}/form")).await;
            if forms[0]["id"].is_string() {
                assert_eq!(forms.as_array().unwrap().len(), 1);
                return forms[0].clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no form")
    };
    let said = |messages: &Value| {
        let own = messages.as_array().unwrap().iter();
        let own = own.filter(|own| own["type"] == "user");
        own.map(|own| own["text"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let restarts = |messages: &Value| {
        messages
            .to_string()
            .matches("\"notice\":\"restart\"")
            .count()
    };

    let mut server = Server::open(&fixture.home, &fixture.config);
    fixture.run(vec![("question", question.clone())]);
    server.prompt("ses_ask", "go").await;
    let first = waiting(&server, "ses_ask").await;
    let later = json!({"text":"for later","delivery":"queue"});
    server.post("session/ses_ask/prompt", later).await;
    let before = asked();
    // As often as the service restarts, and with nothing sent to a provider.
    for _ in 0..2 {
        drop(server);
        server = Server::open(&fixture.home, &fixture.config);
        let form = waiting(&server, "ses_ask").await;
        assert_ne!(form["id"], first["id"]);
        for part in ["title", "metadata", "fields"] {
            assert_eq!(form[part], first[part]);
        }
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(asked(), before);
    let form = waiting(&server, "ses_ask").await;
    fixture.run(vec![("say", json!("Blue it is")), ("say", json!("Done"))]);
    let path = format!(
        "session/ses_ask/form/{}/reply",
        form["id"].as_str().unwrap()
    );
    let answer = json!({"answer":{"q0":"Blue","q1":["S","XL"]}});
    let (status, _) = server.send("POST", &path, answer).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    while asked() < before + 2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let messages = server.settle("ses_ask").await;
    assert_eq!(
        said(&messages),
        ["go", "Color: Blue\nSizes: S, XL", "for later"]
    );
    assert_eq!(restarts(&messages), 0);
    let told = fixture.log.lock().unwrap()[before].to_string();
    assert!(told.contains("Which color?") && told.contains("Color: Blue"));

    // It is over, and a message instead of an answer takes the next one back.
    fixture.run(vec![("question", question.clone())]);
    server.prompt("ses_ask", "again").await;
    waiting(&server, "ses_ask").await;
    drop(server);
    server = Server::open(&fixture.home, &fixture.config);
    waiting(&server, "ses_ask").await;
    fixture.run(vec![("say", json!("Fine"))]);
    server.prompt("ses_ask", "something else").await;
    server.settle("ses_ask").await;
    assert_eq!(server.get("session/ses_ask/form").await, json!([]));
    drop(server);
    server = Server::open(&fixture.home, &fixture.config);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(server.get("session/ses_ask/form").await, json!([]));

    // Work that was cut short beside the question needs the model, which asks again.
    let command = json!({"command":"echo began; sleep 60","background":true});
    fixture.run(vec![("shell", command), ("question", question.clone())]);
    server.prompt("ses_both", "go").await;
    waiting(&server, "ses_both").await;
    drop(server);
    fixture.run(vec![("question", question)]);
    let server = Server::open(&fixture.home, &fixture.config);
    waiting(&server, "ses_both").await;
    let messages = server.get("session/ses_both/message").await;
    assert_eq!(restarts(&messages), 1, "{messages}");
}

#[tokio::test]
async fn the_model_searches_the_web_where_the_user_allows() {
    use axum::{body::Bytes, http::Uri, response::IntoResponse};
    let mut fixture = scripted_project().await;
    let asked = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let refusing = Arc::new(Mutex::new(Vec::<String>::new()));
    let (log, refused) = (asked.clone(), refusing.clone());
    let answer = move |uri: Uri, body: Bytes| {
        let name = uri.path().trim_matches('/').to_owned();
        let body = serde_json::from_slice(&body).unwrap();
        log.lock().unwrap().push((name.clone(), body));
        let refused = refused.lock().unwrap().contains(&name);
        async move {
            if refused {
                return StatusCode::PAYMENT_REQUIRED.into_response();
            }
            let hit = json!({"url":format!("https://{name}.test"),"title":"Found","snippet":"text","content":"text",
                "description":"text","publish_date":"2026-01-02","excerpts":["one","two"]});
            if name == "tavily" {
                return axum::Json(json!({"results":[hit]})).into_response();
            }
            let text = if name == "exa" {
                "Title: Found\nURL: https://exa.test\nText: text".to_owned()
            } else {
                json!({"results":[hit],"data":{"web":[hit]}}).to_string()
            };
            let result = json!({"content":[{"type":"text","text":text}],"structuredContent":{"results":[hit]}});
            let told = json!({"jsonrpc":"2.0","id":1,"result":result});
            format!("event: message\ndata: {told}\n\n").into_response()
        }
    };
    let app = axum::Router::new().fallback(answer);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    fixture.config["searchPort"] = json!(listener.local_addr().unwrap().port());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let server = Server::open(&fixture.home, &fixture.config);
    let search = || fixture.run(vec![("websearch", json!({"query":"rust news"}))]);
    let waiting = async |title: &str| {
        for _ in 0..500 {
            let forms = server.get("session/ses_web/form").await;
            if forms[0]["title"] == title {
                return forms[0].clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no form")
    };
    let reply = async |form: &Value, answer: Value| {
        let path = format!(
            "session/ses_web/form/{}/reply",
            form["id"].as_str().unwrap()
        );
        let (status, _) = server.send("POST", &path, json!({"answer":answer})).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    };
    let last = |messages: &Value| {
        let calls = messages.as_array().unwrap().iter().rev();
        let mut calls = calls.filter(|item| item["content"][0]["type"] == "tool");
        calls.next().unwrap()["content"][0]["state"].clone()
    };
    let listed = server.get("websearch/provider").await;
    let listed = listed.as_array().unwrap().iter();
    let listed = listed.map(|own| own["id"].as_str().unwrap().to_owned());
    let listed = listed.collect::<Vec<_>>();
    assert_eq!(
        listed,
        ["exa", "firecrawl", "parallel", "tavily", "tinyfish"]
    );
    let (status, body) = server.send("POST", "websearch", json!({"query":"a"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["kind"], "websearch_provider_required");
    for name in &listed {
        let own = json!({"query":"a","providerID":name});
        let (status, body) = server.send("POST", "websearch", own).await;
        assert_eq!(status, StatusCode::OK, "{name}: {body}");
        assert_eq!(body["data"]["providerID"], json!(name));
        let hit = &body["data"]["results"][0];
        assert_eq!(hit["url"], format!("https://{name}.test"));
        assert_eq!(hit["title"], "Found");
        let content = if name == "parallel" {
            "one\n\ntwo"
        } else {
            "text"
        };
        assert_eq!(hit["content"], content, "{name}");
        assert_eq!(
            hit["time"]["published"].is_i64(),
            name == "parallel" || name != "exa"
        );
    }

    // The search is approved, then the user says who can make it.
    search();
    server.prompt("ses_web", "go").await;
    server.decide("ses_web", "once").await;
    let form = waiting("Web Search").await;
    assert_eq!(form["metadata"]["kind"], "websearch.provider");
    assert_eq!(
        form["fields"][0]["options"][0]["label"],
        "Allow search via Exa, Firecrawl, Parallel, Tavily, TinyFish"
    );
    reply(&form, json!({"choice":"allow"})).await;
    let state = last(&server.settle("ses_web").await);
    let first = state["metadata"]["provider"].as_str().unwrap().to_owned();
    let text = state["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with(&format!("## [Found](https://{first}.test)")));

    // One that refuses is replaced, and the conversation keeps the other.
    refusing.lock().unwrap().push(first.clone());
    let mut kept = Vec::new();
    for _ in 0..2 {
        search();
        server.prompt("ses_web", "again").await;
        server.decide("ses_web", "once").await;
        let state = last(&server.settle("ses_web").await);
        assert_eq!(state["status"], "completed", "{state}");
        kept.push(state["metadata"]["provider"].clone());
    }
    assert_ne!(kept[0], json!(first));
    assert_eq!(kept[0], kept[1]);
    refusing.lock().unwrap().clone_from(&listed);
    search();
    server.prompt("ses_web", "none").await;
    server.decide("ses_web", "once").await;
    let state = last(&server.settle("ses_web").await);
    assert_eq!(
        state["error"]["message"],
        "Web search request failed (HTTP 402)"
    );
    refusing.lock().unwrap().clear();

    // An account opens the one that needs it.
    let key = json!({"key":"own"});
    server.post("integration/perplexity/connect/key", key).await;
    let all = server.get("websearch/provider").await;
    assert_eq!(all.as_array().unwrap().len(), 6);
    drop(server);

    // The configuration goes before what the user chose, and can turn searches off.
    let folder = fixture.home.join("settings");
    std::fs::create_dir(&folder).unwrap();
    fixture.config["interactive"]["config"] = json!({"directory":folder,"system":folder});
    let write = |value: Value| {
        std::fs::write(
            folder.join("opencode.json"),
            json!({"websearch":value}).to_string(),
        )
        .unwrap()
    };
    write(json!({"provider":"tavily"}));
    let server = Server::open(&fixture.home, &fixture.config);
    let (_, body) = server.send("POST", "websearch", json!({"query":"a"})).await;
    assert_eq!(body["data"]["providerID"], "tavily");
    drop(server);
    write(json!(false));
    let server = Server::open(&fixture.home, &fixture.config);
    let (_, body) = server.send("POST", "websearch", json!({"query":"a"})).await;
    assert_eq!(body["kind"], "websearch_disabled");
    fixture.run(vec![]);
    server.prompt("ses_off", "hello").await;
    server.settle("ses_off").await;
    let tools = fixture.log.lock().unwrap().last().unwrap()["tools"].to_string();
    assert!(tools.contains("\"question\"") && !tools.contains("\"websearch\""));
    task.abort();
}

const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

#[tokio::test]
async fn files_go_with_a_prompt_and_images_are_shown() {
    use base64::{Engine, prelude::BASE64_STANDARD};
    let mut fixture = scripted_project().await;
    let model = &mut fixture.config["localModels"][0];
    model["catalog"] =
        json!({"context":100_000,"output":2048,"released":1_700_000_000_000_u64,"media":["image"]});
    std::fs::create_dir(fixture.project.join("docs")).unwrap();
    std::fs::write(fixture.project.join("docs/a.txt"), "one\ntwo\nthree").unwrap();
    let pixel = BASE64_STANDARD.decode(PIXEL).unwrap();
    std::fs::write(fixture.project.join("shot.png"), &pixel).unwrap();
    std::fs::write(fixture.project.join("note.pdf"), "%PDF-1.7\n").unwrap();
    let server = Server::open(&fixture.home, &fixture.config);
    let last = |log: &Log| log.lock().unwrap().last().unwrap()["messages"].clone();

    server.post("session", json!({"id":"ses_files"})).await;
    let folder = fixture.project.to_str().unwrap();
    let image = format!("data:image/png;base64,{PIXEL}");
    let prompt = json!({"id":"msg_files","text":"look","agents":[{"name":"explore"}],"files":[
        {"uri":image,"name":"pasted.png","mime":"image/png","mention":{"start":0,"end":4,"text":"look"}},
        {"uri":format!("file://{folder}/docs/a.txt?start=2&end=2")},
        {"uri":format!("file://{folder}/docs")},
        {"uri":format!("file://{folder}/note.pdf")}]});
    let path = "session/ses_files/prompt";
    let sent = server.post(path, prompt.clone()).await;
    assert_eq!(sent.status(), StatusCode::OK);
    let sent = sent.json::<Value>().await.unwrap();
    assert_eq!(sent["data"]["payload"]["files"][0]["data"], PIXEL);
    let messages = server.settle("ses_files").await;
    assert_eq!(messages[0]["files"][0]["data"], PIXEL, "{messages}");
    assert_eq!(messages[0]["files"][1]["name"], "a.txt");
    assert_eq!(messages[0]["agents"][0]["name"], "explore");
    let content = last(&fixture.log)[0]["content"].clone();
    let said = content[0]["text"].as_str().unwrap();
    assert_eq!(
        said,
        format!(
            "look\n\nAttached file: a.txt\n\ntwo\n\nAttached directory: {folder}/docs\n\na.txt"
        )
    );
    assert_eq!(content[1]["text"], "Attached file (look): pasted.png");
    assert_eq!(content[2]["source"]["data"], PIXEL, "{content}");
    assert_eq!(content[2]["source"]["media_type"], "image/png");
    let refused = content[4]["text"].as_str().unwrap();
    assert!(refused.contains("does not support pdf input"), "{content}");

    // The same message again changes nothing, and its files come back.
    let again = server.post(path, prompt).await;
    let again = again.json::<Value>().await.unwrap();
    assert_eq!(again["data"]["payload"], sent["data"]["payload"]);

    // An image a tool reads is shown too, and both stay in the conversation after a restart.
    fixture.run(vec![("read", json!({"path":"shot.png"}))]);
    server.prompt("ses_files", "read it").await;
    let messages = server.settle("ses_files").await;
    let shown = messages.to_string();
    assert!(shown.contains("Image read successfully: shot.png [image/png]"));
    assert!(shown.contains(&format!("\"uri\":\"{image}\"")), "{shown}");
    drop(server);
    let server = Server::open(&fixture.home, &fixture.config);
    server.prompt("ses_files", "and now").await;
    server.settle("ses_files").await;
    let sent = last(&fixture.log).to_string();
    assert_eq!(sent.matches(PIXEL).count(), 2, "{sent}");

    // Stored once, beside the database.
    let blobs = std::fs::read_dir(fixture.home.join("blobs")).unwrap();
    let mut sizes = blobs
        .map(|file| file.unwrap().metadata().unwrap().len())
        .collect::<Vec<_>>();
    sizes.sort_unstable();
    assert_eq!(sizes, [9, pixel.len() as u64]);

    // A stored file can be sent again by its address. Mistakes are refused before anything is kept.
    let hash = std::fs::read_dir(fixture.home.join("blobs")).unwrap();
    let hash = hash
        .map(|file| file.unwrap())
        .find(|file| file.metadata().unwrap().len() == pixel.len() as u64);
    let hash = hash.unwrap().file_name().into_string().unwrap();
    let stored = json!({"text":"","files":[{"uri":format!("media:{hash}")}]});
    let sent = server.post(path, stored).await;
    assert_eq!(sent.status(), StatusCode::OK);
    server.settle("ses_files").await;
    for (uri, message) in [
        ("file:///nowhere/a", "Unable to read attachment"),
        ("https://a.test/a", "Unsupported attachment URI"),
        ("media:00", "no longer stored"),
    ] {
        let wrong = json!({"text":"x","files":[{"uri":uri}]});
        let reply = server.post(path, wrong).await;
        assert_eq!(reply.status(), StatusCode::BAD_REQUEST);
        let reply = reply.json::<Value>().await.unwrap();
        assert!(reply["message"].as_str().unwrap().contains(message));
    }
}

#[tokio::test]
async fn skills_are_listed_loaded_and_given_with_a_prompt() {
    let mut fixture = scripted_project().await;
    let (home, project) = (fixture.home.clone(), fixture.project.clone());
    let write = |path: std::path::PathBuf, text: &str| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let skill = |about: &str, body: &str| format!("---\ndescription: {about}\n---\n{body}");
    write(
        home.join(".claude/skills/tidy/SKILL.md"),
        &skill("Overridden", "Old."),
    );
    write(
        project.join(".opencode/skills/tidy/SKILL.md"),
        &skill("Tidies files", "Sort first."),
    );
    write(project.join(".opencode/skills/tidy/list.txt"), "a");
    write(
        project.join("extra/secret/SKILL.md"),
        &skill("Never", "Hidden."),
    );
    write(
        project.join("extra/closed/SKILL.md"),
        &skill("Closed", "Closed."),
    );
    let rules = json!({"skills":["extra"],
        "permissions":[{"action":"skill","resource":"closed","effect":"deny"}],
        "policies":[{"action":"skill.use","resource":"secret","effect":"deny"}]});
    write(project.join("opencode.json"), &rules.to_string());
    fixture.config["interactive"]["config"] = json!({"system":home.join("system")});
    let server = Server::open(&home, &fixture.config);

    let known = server.get("skill").await;
    let names = known.as_array().unwrap().iter();
    let names = names.map(|skill| skill["id"].as_str().unwrap());
    assert_eq!(
        names.collect::<Vec<_>>(),
        ["opencode", "report", "browser", "tidy", "closed"]
    );
    assert_eq!(known[3]["description"], "Tidies files");

    fixture.run(vec![
        ("skill", json!({"id":"tidy"})),
        ("skill", json!({"id":"closed"})),
        ("skill", json!({"id":"secret"})),
        (
            "read",
            json!({"path":"skill://opencode/SKILL.md","limit":1}),
        ),
        ("read", json!({"path":"skill://opencode/other.md"})),
        ("read", json!({"path":"skill://opencode/"})),
    ]);
    server.prompt("ses_skill", "go").await;
    let messages = server.settle("ses_skill").await;
    let text = result(&messages[1]);
    assert!(text.contains("# Skill: tidy\n\nSort first."), "{text}");
    assert!(text.contains("tidy/list.txt</file>"));
    assert!(result(&messages[2]).contains("blocks skill on closed"));
    assert_eq!(result(&messages[3]), "Unable to load skill secret");
    let text = result(&messages[4]);
    assert!(
        text.starts_with("Read file skill://opencode/SKILL.md, lines 1-1"),
        "{text}"
    );
    assert_eq!(
        result(&messages[5]),
        "File not found: skill://opencode/other.md"
    );
    assert!(result(&messages[6]).ends_with("entries 1-1\nSKILL.md"));
    let sent = fixture.log.lock().unwrap()[0].clone();
    assert!(sent["tools"].to_string().contains("\"skill\""));
    let system = sent["system"].to_string();
    assert!(system.contains("<id>tidy</id>") && system.contains("<id>report</id>"));
    assert!(!system.contains("<id>closed</id>") && !system.contains("<id>secret</id>"));

    // New and removed skills are told at the next prompt, without a restart.
    write(
        project.join("extra/fresh/SKILL.md"),
        &skill("New one", "Fresh."),
    );
    std::fs::remove_dir_all(project.join(".opencode/skills/tidy")).unwrap();
    let ask = |skills: Value| {
        let body = json!({"text":"","skills":skills});
        server.send("POST", "session/ses_skill/prompt", body)
    };
    let (status, error) = ask(json!([{"id":"none"}])).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error["_tag"], "SkillNotFoundError");
    assert_eq!(
        ask(json!([{"id":"fresh","name":"fresh"},{"id":"fresh"}]))
            .await
            .0,
        StatusCode::OK
    );
    let messages = server.settle("ses_skill").await;
    let messages = messages.as_array().unwrap();
    let change = messages.iter().find(|item| item["type"] == "system");
    let change = change.unwrap()["text"].as_str().unwrap();
    assert!(change.contains("previously listed:\n  <skill>\n    <id>fresh</id>"));
    assert!(change.contains("same ID:\n  <skill>\n    <id>tidy</id>"));
    let given = messages.iter().rfind(|item| item["type"] == "user");
    let given = &given.unwrap()["skills"];
    assert!(given[0]["text"].as_str().unwrap().contains("Fresh."));
    assert!(given[1]["text"].is_null());

    // The user can also start one by itself.
    let start = |id: &str, resume: bool| {
        let path = "experimental/session/ses_skill/skill";
        server.send("POST", path, json!({"id":id,"resume":resume}))
    };
    let count = || fixture.log.lock().unwrap().len();
    let before = count();
    assert_eq!(start("none", true).await.0, StatusCode::NOT_FOUND);
    assert_eq!(start("fresh", false).await.0, StatusCode::NO_CONTENT);
    assert_eq!(count(), before);
    assert_eq!(start("tidy", true).await.0, StatusCode::NO_CONTENT);
    let messages = server.settle("ses_skill").await;
    let messages = messages.as_array().unwrap();
    assert_eq!(count(), before + 1);
    let kinds = messages.iter().rev().take(4).map(|item| &item["type"]);
    assert_eq!(
        kinds.collect::<Vec<_>>(),
        ["idle", "assistant", "skill", "skill"]
    );
    let sent = fixture.log.lock().unwrap().last().unwrap()["messages"].to_string();
    assert!(sent.contains("Fresh.") && sent.contains("Old."));
}

#[tokio::test]
async fn commands_send_what_was_written_in_advance() {
    let mut fixture = scripted_project().await;
    let (home, project) = (fixture.home.clone(), fixture.project.clone());
    let write = |path: &str, text: &str| {
        let path = project.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "opencode.json",
        &json!({"command":{"old":{"template":"Old $1.","model":"wrong","subtask":false}},
            "commands":{"greet":{"template":"Replaced"},"lost":{"template":"x","agent":"nobody"},
                "far":{"template":"x","model":"anthropic/other"},"void":{"template":""}},
            "agents":{"poet":{"system":"Rhyme."}}})
        .to_string(),
    );
    write(
        ".opencode/commands/greet.md",
        "---\ndescription: Greets\nagent: poet\n---\nGreet $1 and $2 from !`pwd; echo loud >&2`.",
    );
    write(
        ".opencode/command/deep/look.md",
        "---\nagent: explore\n---\nLook at $ARGUMENTS",
    );
    write(".git/HEAD", "");
    fixture.config["interactive"]["config"] = json!({"system":home.join("system")});
    let server = Server::open(&home, &fixture.config);
    let known = server.get("command").await;
    let names = known.as_array().unwrap().iter();
    let names = names.map(|command| command["name"].as_str().unwrap());
    assert_eq!(
        names.collect::<Vec<_>>(),
        [
            "init",
            "review",
            "debug",
            "automation",
            "goal",
            "old",
            "greet",
            "lost",
            "far",
            "void",
            "deep/look"
        ]
    );
    assert_eq!(known[6]["description"], "Greets");

    server.post("session", json!({"id":"ses_command"})).await;
    let run = async |name: &str, text: &str| {
        let body = json!({"name":name,"text":text,"delivery":"steer"});
        server
            .send("POST", "session/ses_command/command", body)
            .await
    };
    let last = async || {
        let messages = server.settle("ses_command").await;
        let messages = messages.as_array().unwrap();
        let sent = messages.iter().rfind(|item| item["type"] == "user");
        sent.unwrap()["text"].as_str().unwrap().to_owned()
    };
    assert_eq!(run("old", "\"a b\" c").await.0, StatusCode::NO_CONTENT);
    assert_eq!(last().await, "Old a b c.");
    assert_eq!(run("review", " main ").await.0, StatusCode::NO_CONTENT);
    assert!(last().await.contains("Input: main\n"));
    assert_eq!(run("init", "").await.0, StatusCode::NO_CONTENT);
    let place = format!("already exists at `{}`", project.display());
    assert!(last().await.contains(&place));
    assert_eq!(run("greet", "Ann Bob Cy").await.0, StatusCode::NO_CONTENT);
    let text = format!("Greet Ann and Bob Cy from {}\nloud\n.", project.display());
    assert_eq!(last().await, text);
    let (_, session) = server.send("GET", "session/ses_command", json!({})).await;
    assert_eq!(session["data"]["agent"], "poet");

    for (name, status, tag, reason) in [
        (
            "none",
            404,
            "CommandNotFoundError",
            "Command not found: none",
        ),
        (
            "lost",
            500,
            "CommandExecutionError",
            "Agent not found: nobody",
        ),
        (
            "far",
            500,
            "CommandExecutionError",
            "Model \"anthropic/other\" is not available. Use the models tool to see what is available.",
        ),
        (
            "void",
            500,
            "CommandExecutionError",
            "The command has nothing to say",
        ),
    ] {
        let (code, error) = run(name, "").await;
        assert_eq!(code.as_u16(), status, "{error}");
        assert_eq!(
            (&error["_tag"], &error["message"]),
            (&json!(tag), &json!(reason))
        );
        assert_eq!(error["command"], name);
    }

    // An agent that only works for others gets a session of its own, and reports.
    assert_eq!(run("deep/look", "it all").await.0, StatusCode::NO_CONTENT);
    let told = server.reports("ses_command", 1).await;
    let child = server.child("ses_command").await;
    assert!(told[0]["text"].as_str().unwrap().contains(&child));
    let messages = server.settle(&child).await;
    assert_eq!(messages[0]["text"], format!("{SPAWNED}\nLook at it all"));
    assert_eq!(messages[1]["agent"], "explore");

    // Files are read again.
    write(".opencode/commands/fresh.md", "Fresh");
    assert_eq!(run("fresh", "").await.0, StatusCode::NO_CONTENT);
    assert_eq!(last().await, "Fresh");
}

fn git(folder: &Path, arguments: &[&str]) {
    let done = Command::new("git")
        .args(["-c", "user.name=x", "-c", "user.email=x@example.com"])
        .args(arguments)
        .current_dir(folder)
        .env("HOME", folder)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(done.success(), "{arguments:?}");
}

#[tokio::test]
async fn clients_see_the_files_and_the_git_state_of_a_project() {
    let set = scripted_project().await;
    let (project, server) = (&set.project, Server::open(&set.home, &set.config));
    let write = |name: &str, text: &str| {
        std::fs::create_dir_all(project.join(name).parent().unwrap()).unwrap();
        std::fs::write(project.join(name), text).unwrap();
    };
    write("src/main.rs", "one\ntwo\n");
    assert_eq!(server.get("vcs").await, json!({"branch":{}}));
    assert_eq!(server.get("vcs/status").await, json!([]));

    // A repository is made once.
    let (status, _) = server.send("POST", "vcs/init", json!({})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, refused) = server.send("POST", "vcs/init", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["_tag"], "ConflictError");

    // Before the first commit, everything is new.
    git(project, &["checkout", "-q", "-b", "main"]);
    let rows = server.get("vcs/diff?mode=working").await;
    assert_eq!(rows[0]["file"], "src/main.rs");
    assert!(rows[0]["patch"].as_str().unwrap().ends_with("+one\n+two\n"));
    assert_eq!(server.get("vcs/diff?mode=committed").await, json!([]));
    assert!(server.get("vcs/base").await.is_null());

    write(".gitignore", "*.log\n");
    git(project, &["add", "-A"]);
    git(project, &["commit", "-qm", "first"]);
    git(project, &["checkout", "-q", "-b", "feature", "main"]);
    write("feature.txt", "x\n");
    git(project, &["add", "-A"]);
    git(project, &["commit", "-qm", "second"]);
    write("src/main.rs", "one\n2\n");
    write("new/a.txt", "a\nb\n");
    write("new/[b]*.txt", "b");
    write("noise.log", "");
    assert_eq!(
        server.get("vcs").await,
        json!({"provider":"git","branch":{"current":"feature","default":"main"}})
    );
    assert_eq!(
        server.get("vcs/branch?search=FEAT&limit=1").await,
        json!(["feature"])
    );
    assert_eq!(
        server.get("vcs/base").await,
        json!({"name":"main","ref":"refs/heads/main","source":"reflog"})
    );
    assert_eq!(
        server.get("vcs/status").await,
        json!([
            {"file":"new/[b]*.txt","additions":1,"deletions":0,"status":"added"},
            {"file":"new/a.txt","additions":2,"deletions":0,"status":"added"},
            {"file":"src/main.rs","additions":1,"deletions":1,"status":"modified"},
        ])
    );
    let files = |rows: Value| {
        let rows = rows.as_array().unwrap().iter();
        rows.map(|row| row["file"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let rows = server
        .get("vcs/diff?mode=branch&untracked=folders&context=0")
        .await;
    assert!(rows[2]["patch"].as_str().unwrap().contains("@@ -2 +2 @@"));
    assert_eq!(files(rows), ["feature.txt", "new/", "src/main.rs"]);
    let rows = server.get("vcs/diff?mode=committed").await;
    assert_eq!(files(rows), ["feature.txt"]);
    let (status, refused) = server
        .send("GET", "vcs/diff?mode=branch&base=nowhere", json!({}))
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refused["message"], "No merge base available for nowhere");
    // Looking changed nothing.
    assert_eq!(server.get("vcs/status").await[0]["status"], "added");

    let listed = server.get("fs/list").await;
    let listed = listed.as_array().unwrap().iter();
    let listed = listed.map(|entry| entry["path"].as_str().unwrap());
    assert_eq!(
        listed.collect::<Vec<_>>(),
        [
            ".git/",
            "new/",
            "src/",
            ".gitignore",
            "feature.txt",
            "noise.log"
        ]
    );
    let (status, _) = server.send("GET", "fs/list?path=nowhere", json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // What Git ignores is not found.
    assert_eq!(server.get("fs/find?query=noise").await, json!([]));
    assert_eq!(
        server.get("fs/find?query=main&type=file").await,
        json!([{"path":"src/main.rs","type":"file"}])
    );

    let read = |path: &str, name: &'static str, value: String| {
        let request = server.http.get(format!("{}/fs/read/{path}", server.base));
        let request = request.basic_auth("opencode", Some(PASSWORD));
        request.header(name, value).send()
    };
    let part = read("src/main.rs", "range", "bytes=4-4".into())
        .await
        .unwrap();
    assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(part.headers()["content-range"], "bytes 4-4/6");
    let etag = part.headers()["etag"].to_str().unwrap().to_owned();
    assert_eq!(part.text().await.unwrap(), "2");
    let same = read("src/main.rs", "if-none-match", etag).await.unwrap();
    assert_eq!(same.status(), StatusCode::NOT_MODIFIED);
    // Neither a path nor a link leads out of the project.
    std::fs::write(set.home.join("secret"), "s").unwrap();
    std::os::unix::fs::symlink(set.home.join("secret"), project.join("link")).unwrap();
    let away = format!("..%2F{}%2Fsecret", set.home.file_name().unwrap().display());
    for path in ["link", "src", &away] {
        let refused = read(path, "accept", "*/*".into()).await.unwrap();
        assert_eq!(refused.status(), StatusCode::NOT_FOUND, "{path}");
    }

    let sent = server.http.post(format!(
        "{}/experimental/fs/write?path=deep/er/file.txt",
        server.base
    ));
    let sent = sent.basic_auth("opencode", Some(PASSWORD)).body("written");
    let saved = sent.send().await.unwrap().json::<Value>().await.unwrap();
    let target = project.join("deep/er/file.txt");
    assert_eq!(saved["data"]["path"], json!(target));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "written");
    assert_eq!(
        std::fs::read_dir(target.parent().unwrap()).unwrap().count(),
        1
    );
    let (_, place) = server.send("GET", "location", json!({})).await;
    assert_eq!(place["project"]["directory"], json!(project));

    // A file that is shown is told when anything changes it, goes or comes back.
    let url = format!("{}/event?types=filesystem.changed", server.base);
    let request = server.http.get(url).basic_auth("opencode", Some(PASSWORD));
    let mut stream = request.send().await.unwrap();
    let path = json!({"path":"deep/er/file.txt"});
    for wrong in ["link", "nowhere", "../secret"] {
        let body = json!({"path":wrong});
        let (status, _) = server.send("POST", "experimental/fs/watch", body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{wrong}");
    }
    let (status, _) = server
        .send("POST", "experimental/fs/watch", path.clone())
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let mut told = async || {
        loop {
            let part = stream.chunk().await.unwrap().unwrap();
            let part = String::from_utf8_lossy(&part).into_owned();
            let event = part.lines().find_map(|line| line.strip_prefix("data: "));
            let event = event.and_then(|own| serde_json::from_str::<Value>(own).ok());
            if let Some(event) = event.filter(|own| own["type"] == "filesystem.changed") {
                assert_eq!(event["data"]["file"], json!(target));
                assert_eq!(event["location"]["directory"], json!(project));
                return event["data"]["event"].as_str().unwrap().to_owned();
            }
        }
    };
    std::fs::write(&target, "again, longer").unwrap();
    assert_eq!(told().await, "change");
    std::fs::remove_file(&target).unwrap();
    assert_eq!(told().await, "unlink");
    std::fs::write(&target, "back").unwrap();
    assert_eq!(told().await, "change");
    let (status, _) = server.send("DELETE", "experimental/fs/watch", path).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    std::fs::write(&target, "not told").unwrap();
    let more = tokio::time::timeout(Duration::from_millis(1200), told()).await;
    assert!(more.is_err());
}

#[tokio::test]
async fn a_conversation_is_copied_and_the_user_acts_beside_the_model() {
    let mut fixture = scripted_project().await;
    fixture.config["interactive"]["permissions"] =
        json!([{"action":"*","resource":"*","effect":"allow"}]);
    let project = fixture.project.clone();
    let server = Server::open(&fixture.home, &fixture.config);
    let last = || fixture.log.lock().unwrap().last().unwrap().clone();

    // Nothing to copy yet.
    server.post("session", json!({"id":"ses_own"})).await;
    let (status, error) = server.send("POST", "session/ses_own/fork", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["kind"], "empty_session");

    // The user moves the command the model waits for to the background.
    std::fs::write(project.join("AGENTS.md"), "Be brief.").unwrap();
    fixture.run(vec![(
        "shell",
        json!({"command":"touch begun; while [ ! -e go ]; do sleep 0.05; done; echo end"}),
    )]);
    server.prompt("ses_own", "first").await;
    while !project.join("begun").exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // What waits can be steered, queued and taken back.
    let waiting = json!({"id":"msg_wait","text":"never said","delivery":"queue"});
    server.post("session/ses_own/prompt", waiting).await;
    let path = "session/ses_own/inbox/msg_wait";
    let same = json!({"delivery":"queue"});
    let (status, _) = server.send("PATCH", path, same).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(server.reports_waiting("ses_own").await, 1);
    for _ in 0..2 {
        let (status, _) = server.send("DELETE", path, json!({})).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    assert_eq!(server.reports_waiting("ses_own").await, 0);
    let (status, _) = server
        .send("POST", "session/ses_own/background", json!({}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let messages = server.settle("ses_own").await;
    assert!(result(&messages[1]).starts_with("Command moved to the background"));
    assert!(!result(&messages[1]).contains("timeout"));
    assert!(last().to_string().contains("- shell: touch begun"));
    std::fs::write(project.join("go"), "").unwrap();
    while !server
        .settle("ses_own")
        .await
        .to_string()
        .contains("state=\\\"completed")
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // The answer to that may still be under way.
    server.settle("ses_own").await;

    // A steered message is read at once: the command goes on in the background.
    for (turn, again) in ["late1", "late2"].into_iter().enumerate() {
        let command = format!("touch {again}; while [ ! -e {again}go ]; do sleep 0.05; done");
        fixture.run(vec![("shell", json!({"command":command}))]);
        server.prompt("ses_own", "again").await;
        while !project.join(again).exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        if turn == 0 {
            let steered = json!({"text":"read me now","delivery":"steer"});
            server.post("session/ses_own/prompt", steered).await;
        } else {
            let waiting = json!({"id":"msg_turn","text":"read me now","delivery":"queue"});
            server.post("session/ses_own/prompt", waiting).await;
            let path = "session/ses_own/inbox/msg_turn";
            let steer = json!({"delivery":"steer"});
            let (status, error) = server.send("PATCH", path, steer).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{error}");
        }
        server.settle("ses_own").await;
        let read = last().to_string();
        assert!(read.contains("read me now"), "{read}");
        assert!(read.contains("moved to the background"), "{read}");
        assert_eq!(server.reports_waiting("ses_own").await, 0);
        std::fs::write(project.join(format!("{again}go")), "").unwrap();
        let ended = format!("command=\\\"touch {again}");
        while !server.settle("ses_own").await.to_string().contains(&ended) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        server.settle("ses_own").await;
    }

    // A command of the user runs without the model, which reads it with the next prompt.
    let asked = fixture.log.lock().unwrap().len();
    let own = json!({"id":"msg_own","command":"echo mine; pwd; exit 4"});
    for status in [StatusCode::NO_CONTENT, StatusCode::CONFLICT] {
        let (found, error) = server
            .send("POST", "session/ses_own/shell", own.clone())
            .await;
        assert_eq!(found, status, "{error}");
    }
    let shown = server.get("session/ses_own/message/msg_own").await;
    let said = format!("mine\n{}\n", project.display());
    assert_eq!(shown["type"], "shell");
    assert_eq!(shown["status"], "exited");
    assert_eq!(shown["exit"], 4);
    assert_eq!(shown["output"]["output"], *said);
    assert_eq!(server.reports_waiting("ses_own").await, 1);
    assert_eq!(fixture.log.lock().unwrap().len(), asked);
    std::fs::write(project.join("AGENTS.md"), "Be long.").unwrap();
    let second = json!({"id":"msg_second","text":"second"});
    server.post("session/ses_own/prompt", second).await;
    server.settle("ses_own").await;
    let sent = last();
    assert!(
        sent["messages"]
            .to_string()
            .contains("executed by the user")
    );
    assert!(sent["messages"].to_string().contains("Exit code: 4"));

    // A copy goes on from the same request, so the provider's cache still serves it.
    let patch = json!({"title":"Plan (fork #1)"});
    server.send("PATCH", "session/ses_own", patch).await;
    let (_, copy) = server.send("POST", "session/ses_own/fork", json!({})).await;
    let copy = &copy["data"];
    assert_eq!(copy["title"], "Plan (fork #2)");
    assert_eq!(copy["fork"]["sessionID"], "ses_own");
    assert_eq!(copy["fork"]["boundary"]["type"], "through");
    assert!(copy["parentID"].is_null());
    let sid = copy["id"].as_str().unwrap();
    let kinds = |messages: Value| {
        let messages = messages.as_array().unwrap().iter();
        messages
            .map(|item| item["type"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        kinds(server.settle(sid).await),
        kinds(server.settle("ses_own").await)
    );
    server.prompt(sid, "third").await;
    server.settle(sid).await;
    let next = last();
    assert_eq!(next["system"], sent["system"]);
    let before = sent["messages"].as_array().unwrap();
    let strip = |value: &Value| {
        value
            .to_string()
            .replace(",\"cache_control\":{\"type\":\"ephemeral\"}", "")
            .replace("\"cache_control\":{\"type\":\"ephemeral\"},", "")
    };
    for (index, message) in before.iter().enumerate() {
        assert_eq!(strip(&next["messages"][index]), strip(message));
    }
    // The original does not know.
    assert!(!server.settle("ses_own").await.to_string().contains("third"));

    // Before a message: neither it nor what the model was told with it.
    let (_, copy) = server
        .send(
            "POST",
            "session/ses_own/fork",
            json!({"before":"msg_second"}),
        )
        .await;
    let sid = copy["data"]["id"].as_str().unwrap();
    assert!(!server.settle(sid).await.to_string().contains("second"));
    let (status, error) = server
        .send("POST", "session/ses_own/fork", json!({"before":"msg_none"}))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error["_tag"], "MessageNotFoundError");
    server.prompt(sid, "other").await;
    server.settle(sid).await;
    assert!(last()["messages"].to_string().contains("other"));
    assert!(last().to_string().contains("Be long."));
}

#[tokio::test]
async fn changes_are_shown_and_taken_back_with_the_messages() {
    let mut fixture = scripted_project().await;
    fixture.config["interactive"]["permissions"] =
        json!([{"action":"*","resource":"*","effect":"allow"}]);
    let project = fixture.project.clone();
    let write = |name: &str, text: &str| std::fs::write(project.join(name), text).unwrap();
    let read = |name: &str| std::fs::read_to_string(project.join(name)).ok();
    git(&project, &["init", "-q"]);
    write(".gitignore", "*.log\n");
    write("kept", "one\n");
    write("gone", "still here\n");
    git(&project, &["add", "."]);
    let server = Server::open(&fixture.home, &fixture.config);
    let diff = async |query: &str| {
        let (status, body) = server
            .send("GET", &format!("session/ses_undo/diff{query}"), json!(null))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let rows = body["data"].as_array().unwrap().iter();
        let named = rows.map(|row| {
            let (file, kind) = (row["file"].as_str(), row["status"].as_str());
            format!("{} {}", kind.unwrap(), file.unwrap())
        });
        named.collect::<Vec<_>>()
    };
    server.post("session", json!({"id":"ses_undo"})).await;
    assert!(diff("").await.is_empty());
    let say = async |id: &str, calls: Vec<(&'static str, Value)>| {
        fixture.run(calls);
        let body = json!({"id":id,"text":id});
        let sent = server.post("session/ses_undo/prompt", body).await;
        assert_eq!(sent.status(), StatusCode::OK);
        server.settle("ses_undo").await
    };
    let shell = |command: &str| ("shell", json!({"command":command}));
    let messages = say(
        "msg_one",
        vec![
            shell("printf 'one\\ntwo\\n' > kept; echo x > a.log"),
            shell("mkdir 'new dir' && echo new > 'new dir/é*.txt'"),
        ],
    )
    .await;
    let seen = &messages[1]["snapshot"];
    assert_eq!(seen["files"], json!(["kept"]));
    assert_ne!(seen["start"], seen["end"]);
    assert_eq!(messages[2]["snapshot"]["start"], seen["end"]);
    // The user changes something between.
    write("own", "mine\n");
    say("msg_two", vec![shell("rm gone; echo three >> kept")]).await;
    let first = ["modified kept", "added new dir/é*.txt"];
    assert_eq!(diff("?from=msg_one").await, first);
    assert_eq!(diff("").await, ["deleted gone", "modified kept"]);
    assert_eq!(
        diff("?from=msg_one&to=msg_two&context=1").await,
        [
            "deleted gone",
            "modified kept",
            "added new dir/é*.txt",
            "added own"
        ]
    );
    let (status, error) = server
        .send(
            "GET",
            "session/ses_undo/diff?from=msg_two&to=msg_one",
            json!(null),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["field"], "to");

    // Back to the second message, then further to the first, then all of it again.
    let stage = async |body: Value| {
        let (status, reply) = server
            .send("POST", "session/ses_undo/revert/stage", body)
            .await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        reply["data"].clone()
    };
    let revert = stage(json!({"messageID":"msg_two"})).await;
    assert_eq!(revert["files"].as_array().unwrap().len(), 2);
    assert_eq!(read("kept").unwrap(), "one\ntwo\n");
    assert_eq!(read("gone").unwrap(), "still here\n");
    stage(json!({"messageID":"msg_one"})).await;
    assert_eq!(read("kept").unwrap(), "one\n");
    assert_eq!(read("new dir/é*.txt"), None);
    assert_eq!(read("own").unwrap(), "mine\n");
    let (_, session) = server.send("GET", "session/ses_undo", json!(null)).await;
    assert_eq!(session["data"]["revert"]["messageID"], "msg_one");
    let (status, _) = server
        .send("DELETE", "session/ses_undo/revert", json!(null))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(read("kept").unwrap(), "one\ntwo\nthree\n");
    assert_eq!(read("gone"), None);
    assert_eq!(read("new dir/é*.txt").unwrap(), "new\n");

    // Only the conversation goes back, and what followed is forgotten with the next prompt.
    let revert = stage(json!({"messageID":"msg_two","files":false})).await;
    assert_eq!(revert, json!({"messageID":"msg_two","files":[]}));
    assert_eq!(read("gone"), None);
    let messages = say("msg_three", vec![]).await;
    let sent = fixture.log.lock().unwrap().last().unwrap().to_string();
    assert!(sent.contains("msg_one") && !sent.contains("msg_two") && sent.contains("msg_three"));
    assert!(!messages.to_string().contains("msg_two"));
    let (_, session) = server.send("GET", "session/ses_undo", json!(null)).await;
    assert!(session["data"]["revert"].is_null());

    // What was running when the user stopped it stays in the conversation, and can be taken back.
    fixture.run(vec![shell("echo half > part; echo said; sleep 60")]);
    let last = json!({"id":"msg_four","text":"four"});
    server.post("session/ses_undo/prompt", last).await;
    while read("part").is_none_or(|text| text.is_empty()) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (status, error) = server
        .send(
            "POST",
            "session/ses_undo/revert/stage",
            json!({"messageID":"msg_four"}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["_tag"], "SessionBusyError");
    server.post("session/ses_undo/interrupt", json!({})).await;
    let messages = server.settle("ses_undo").await;
    let cut = messages
        .as_array()
        .unwrap()
        .iter()
        .rfind(|item| item["type"] == "assistant")
        .unwrap();
    assert_eq!(cut["error"]["message"], "Step interrupted");
    assert_eq!(cut["finish"], "error");
    assert_eq!(cut["snapshot"]["files"], json!(["part"]));
    assert_eq!(result(cut), "Tool execution interrupted");
    stage(json!({"messageID":"msg_four"})).await;
    assert_eq!(read("part"), None);
    let (status, _) = server
        .send("POST", "session/ses_undo/revert/commit", json!({}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, session) = server.send("GET", "session/ses_undo", json!(null)).await;
    assert_eq!(session["data"]["outcome"], "succeeded");
    let (status, error) = server
        .send(
            "POST",
            "session/ses_undo/revert/stage",
            json!({"messageID":"msg_four"}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
    // The project's own repository has seen nothing of it.
    let objects = std::process::Command::new("git")
        .args(["diff", "--cached", "--name-only"])
        .current_dir(&project)
        .output()
        .unwrap();
    let staged = String::from_utf8(objects.stdout).unwrap();
    assert_eq!(staged, ".gitignore\ngone\nkept\n");
}

#[tokio::test]
async fn any_folder_can_be_opened_while_the_service_runs() {
    let mut fixture = scripted_project().await;
    fixture.config["interactive"]["open"] = json!(true);
    let around = tempfile::tempdir().unwrap();
    let around = around.path().canonicalize().unwrap();
    let [main, linked, plain] = ["main", "linked", "plain"].map(|name| around.join(name));
    std::fs::create_dir_all(main.join("sub")).unwrap();
    std::fs::create_dir(&plain).unwrap();
    std::fs::write(main.join("sub/file"), "x").unwrap();
    git(&main, &["init", "-q"]);
    git(&main, &["add", "."]);
    git(&main, &["commit", "-qm", "first"]);
    git(&main, &["worktree", "add", "-q", linked.to_str().unwrap()]);
    let first = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&main)
        .output()
        .unwrap();
    let first = String::from_utf8(first.stdout).unwrap();
    let first = first.trim();

    let server = Server::open(&fixture.home, &fixture.config);
    let location = async |server: &Server, folder: &Path| {
        let path = format!("location?location[directory]={}", folder.display());
        server.send("GET", &path, json!(null)).await
    };
    for (folder, top, canonical) in [
        (&main, &main, &main),
        (&main.join("sub"), &main, &main),
        (&linked, &linked, &main),
    ] {
        let (status, found) = location(&server, folder).await;
        assert_eq!(status, StatusCode::OK, "{found}");
        assert_eq!(found["directory"], json!(folder));
        let project = json!({"id":first,"directory":top,"canonical":canonical});
        assert_eq!(found["project"], project);
    }
    let (_, found) = location(&server, &plain).await;
    let before = found["project"]["id"].as_str().unwrap().to_owned();
    assert_eq!(before.len(), 40);
    let (status, error) = location(&server, &around.join("absent")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error["_tag"], "LocationNotFoundError");
    let (status, _) = location(&server, Path::new("main")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Each conversation works in its folder, and what is allowed holds for the whole project.
    let create = async |server: &Server, sid: &str, folder: &Path| {
        let body = json!({"id":sid,"location":{"directory":folder}});
        let created = server.post("session", body).await;
        assert_eq!(created.status(), StatusCode::OK);
        created.json::<Value>().await.unwrap()["data"].take()
    };
    let inner = create(&server, "ses_sub", &main.join("sub")).await;
    assert_eq!(inner["subpath"], "sub");
    assert_eq!(inner["projectID"], first);
    create(&server, "ses_linked", &linked).await;
    create(&server, "ses_plain", &plain).await;
    fixture.run(vec![("shell", json!({"command":"pwd"}))]);
    server.prompt("ses_sub", "go").await;
    let folder = format!(
        "permission/request?location[directory]={}",
        linked.display()
    );
    server.asked("ses_sub").await;
    assert_eq!(server.get(&folder).await, json!([]));
    server.decide("ses_sub", "always").await;
    let messages = server.settle("ses_sub").await;
    let sub = main.join("sub");
    assert_eq!(result(&messages[1]).trim(), sub.to_str().unwrap());
    fixture.run(vec![("shell", json!({"command":"pwd"}))]);
    server.prompt("ses_linked", "go").await;
    let messages = server.settle("ses_linked").await;
    assert_eq!(result(&messages[1]).trim(), linked.to_str().unwrap());

    let (_, projects) = server.send("GET", "project", json!(null)).await;
    let projects = projects.as_array().unwrap();
    assert_eq!(projects.len(), 3);
    assert_eq!(
        projects.iter().filter(|item| item["id"] == first).count(),
        1
    );
    let patch = json!({"name":"Mine","canonical":linked});
    let (status, renamed) = server
        .send("PATCH", &format!("project/{first}"), patch)
        .await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!(renamed["name"], "Mine");
    assert_eq!(renamed["canonical"], json!(linked));

    // After a restart the folders open again as they are needed, one of them as a repository.
    fixture.run(vec![("shell", json!({"command":"pwd; sleep 60"}))]);
    server.prompt("ses_linked", "go").await;
    server
        .answer("ses_linked", json!({"decision":"once"}))
        .await;
    let later = json!({"id":"msg_later","text":"later","delivery":"queue"});
    server.post("session/ses_linked/prompt", later).await;
    drop(server);
    git(&plain, &["init", "-q"]);
    git(&plain, &["commit", "-q", "--allow-empty", "-m", "own"]);
    std::fs::remove_dir_all(&sub).unwrap();
    let server = Server::open(&fixture.home, &fixture.config);
    // What waited still does, until the user sends it.
    let path = "session/ses_linked/inbox/msg_later";
    let (status, _) = server
        .send("PATCH", path, json!({"delivery":"steer"}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let messages = server.settle("ses_linked").await;
            let messages = messages.as_array().unwrap();
            let later = messages.iter().position(|item| item["id"] == "msg_later");
            if later.is_some_and(|at| messages.len() > at + 2) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let (_, found) = location(&server, &plain).await;
    assert_ne!(found["project"]["id"], *before);
    let moved = server.get("session/ses_plain").await;
    assert_eq!(moved["projectID"], found["project"]["id"]);
    let (status, error) = server
        .send("POST", "session/ses_sub/prompt", json!({"text":"gone"}))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error["_tag"], "LocationNotFoundError");
    assert_eq!(
        server
            .get("session/ses_sub/message")
            .await
            .as_array()
            .unwrap()
            .len(),
        4
    );
}

#[tokio::test]
async fn work_goes_on_in_other_checkouts_and_after_a_reload() {
    let mut fixture = scripted_project().await;
    fixture.config["interactive"]["open"] = json!(true);
    let settings = fixture.home.join("settings");
    fixture.config["interactive"]["config"] = json!({"directory":settings});
    let main = fixture.project.join("main");
    std::fs::create_dir_all(main.join("sub")).unwrap();
    std::fs::write(main.join("sub/file"), "x").unwrap();
    std::fs::create_dir(&settings).unwrap();
    git(&main, &["init", "-q"]);
    git(&main, &["add", "."]);
    git(&main, &["commit", "-qm", "first"]);
    let server = Server::open(&fixture.home, &fixture.config);
    let place = format!("location?location[directory]={}", main.display());
    let (_, found) = server.send("GET", &place, json!(null)).await;
    let id = found["project"]["id"].as_str().unwrap().to_owned();
    let listed = async || {
        let path = format!("worktree?projectID={id}");
        server.send("GET", &path, json!(null)).await.1
    };

    // A checkout is made, prepared as the project asks, and undone when that fails.
    let start = json!({"commands":{"start":"echo \"$OPENCODE_WORKTREE_BASE\" > base; test ! -e sub/bad || { echo no >&2; exit 3; }"}});
    server.send("PATCH", &format!("project/{id}"), start).await;
    let wanted = json!({"projectID":id,"name":"side"});
    let (status, made) = server.send("POST", "worktree", wanted.clone()).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let side = std::path::PathBuf::from(made["directory"].as_str().unwrap());
    let folder = fixture.home.join("worktree").join(&id[..6]);
    assert_eq!(side, folder.join("side"));
    let base = std::fs::read_to_string(side.join("base")).unwrap();
    assert_eq!(base.trim(), main.to_str().unwrap());
    let (_, second) = server.send("POST", "worktree", wanted.clone()).await;
    assert_eq!(second["directory"], json!(folder.join("side-2")));
    std::fs::write(main.join("sub/bad"), "").unwrap();
    git(&main, &["add", "."]);
    git(&main, &["commit", "-qm", "bad"]);
    let (status, error) = server.send("POST", "worktree", wanted).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        error["data"]["message"],
        "The project's setup script failed with exit code 3: no"
    );
    assert!(!folder.join("side-3").exists());
    assert_eq!(listed().await.as_array().unwrap().len(), 3);

    // Changes are only thrown away by force, and the main checkout never is.
    let gone = json!({"projectID":id,"directory":folder.join("side-2"),"force":false});
    let (status, error) = server.send("DELETE", "worktree", gone.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["data"]["forceRequired"], true, "{error}");
    let mut gone = gone;
    gone["force"] = json!(true);
    let (status, _) = server.send("DELETE", "worktree", gone).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!folder.join("side-2").exists());
    let own = json!({"projectID":id,"directory":main,"force":true});
    let (status, _) = server.send("DELETE", "worktree", own).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(main.join("sub/file").exists());
    let other = fixture.project.join("other");
    git(&main, &["worktree", "add", "-q", other.to_str().unwrap()]);
    let again = json!({"projectID":id});
    let (status, _) = server.send("POST", "worktree/refresh", again).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let known = listed().await;
    let known = known.as_array().unwrap();
    assert!(known.contains(&json!({"directory":other,"strategy":"git"})));
    assert!(known.contains(&json!({"directory":main})));

    // A move asked for while the model works is made at its next step, before what was said after it.
    server
        .post(
            "session",
            json!({"id":"ses_a","location":{"directory":main}}),
        )
        .await;
    fixture.run(vec![
        ("shell", json!({"command":"echo a > one; pwd"})),
        ("shell", json!({"command":"echo b > two; pwd"})),
    ]);
    server.prompt("ses_a", "go").await;
    server.asked("ses_a").await;
    let to = json!({"directory":"../../nowhere"});
    let (status, _) = server.send("POST", "session/ses_a/move", to).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let to = json!({"directory":side});
    let (status, error) = server.send("POST", "session/ses_a/move", to).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{error}");
    let inbox = server.get("session/ses_a/inbox").await;
    assert_eq!(inbox[0]["type"], "move");
    server
        .post(
            "session/ses_a/prompt",
            json!({"id":"msg_after","text":"after"}),
        )
        .await;
    server.decide("ses_a", "once").await;
    server.decide("ses_a", "once").await;
    let messages = server.settle("ses_a").await;
    let messages = messages.as_array().unwrap();
    let kinds = messages.iter().map(|item| item["type"].as_str().unwrap());
    let kinds = kinds.filter(|kind| *kind != "system").collect::<Vec<_>>();
    assert_eq!(
        kinds,
        [
            "user",
            "assistant",
            "location-switched",
            "user",
            "assistant",
            "assistant",
            "idle"
        ]
    );
    let steps = messages.iter().filter(|item| item["type"] == "assistant");
    let steps = steps.collect::<Vec<_>>();
    assert_eq!(result(steps[0]).trim(), main.to_str().unwrap());
    assert_eq!(result(steps[1]).trim(), side.to_str().unwrap());
    assert!(main.join("one").exists() && side.join("two").exists());
    let session = server.get("session/ses_a").await;
    assert_eq!(session["location"]["directory"], json!(side));
    let last = fixture.log.lock().unwrap().last().unwrap().to_string();
    assert!(last.contains(&format!(
        "The working directory has been changed to {}.",
        side.display()
    )));
    let (status, error) = server.send("GET", "session/ses_a/diff", json!(null)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");

    // At rest it is made at once, and earlier work is still shown from where it was made.
    fixture.run(vec![("shell", json!({"command":"echo c > three"}))]);
    let next = json!({"id":"msg_next","text":"next"});
    server.post("session/ses_a/prompt", next).await;
    server.decide("ses_a", "once").await;
    server.settle("ses_a").await;
    let to = json!({"directory":main});
    let (status, _) = server.send("POST", "session/ses_a/move", to).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let session = server.get("session/ses_a").await;
    assert_eq!(session["location"]["directory"], json!(main));
    let diff = server.get("session/ses_a/diff?from=msg_next").await;
    assert_eq!(diff[0]["file"], "three", "{diff}");
    assert!(server.get("session/active").await.get("ses_a").is_none());

    // Read again, a folder follows its configuration. What runs in it goes on.
    let agent = format!("agent?location[directory]={}", main.display());
    let named = async || {
        let agents = server.get(&agent).await;
        let agents = agents.as_array().unwrap().clone();
        agents.iter().any(|agent| agent["id"] == "helper")
    };
    fixture.run(vec![
        ("shell", json!({"command":"sleep 30","background":true})),
        ("shell", json!({"command":"echo d"})),
        ("shell", json!({"command":"echo e"})),
    ]);
    server
        .post("session/ses_a/prompt", json!({"text":"more"}))
        .await;
    server.decide("ses_a", "once").await;
    server.asked("ses_a").await;
    assert!(!named().await);
    let agents = json!({"agents":{"helper":{"description":"Helps","mode":"primary"}},"permissions":[{"action":"shell","resource":"echo e","effect":"allow"}]});
    std::fs::write(settings.join("opencode.json"), agents.to_string()).unwrap();
    let (status, error) = server.send("POST", "location/reload", json!(null)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{error}");
    assert!(named().await);
    // The last call no longer has to be approved.
    server.decide("ses_a", "once").await;
    let messages = server.settle("ses_a").await;
    let done = messages.as_array().unwrap().iter().rev();
    let done = done.filter(|item| item["type"] == "assistant").nth(1);
    assert_eq!(result(done.unwrap()).trim(), "e");
    let shells = format!("shell?location[directory]={}", main.display());
    assert_eq!(server.get(&shells).await.as_array().unwrap().len(), 1);

    // A folder that becomes a repository is a project of its own at once.
    let plain = fixture.project.join("plain");
    let inner = plain.join("in");
    std::fs::create_dir_all(&inner).unwrap();
    let place = format!("location[directory]={}", plain.display());
    let path = format!("location?location[directory]={}", inner.display());
    let (_, before) = server.send("GET", &path, json!(null)).await;
    assert_eq!(before["project"]["directory"], json!(inner));
    let (status, error) = server
        .send("POST", &format!("vcs/init?{place}"), json!(null))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{error}");
    let (_, after) = server.send("GET", &path, json!(null)).await;
    assert_eq!(after["project"]["directory"], json!(plain));
}

#[tokio::test]
async fn background_work_is_listed_and_can_be_stopped() {
    let mut fixture = scripted_project().await;
    fixture.config["interactive"]["open"] = json!(true);
    let settings = fixture.home.join("settings");
    std::fs::create_dir(&settings).unwrap();
    let options = json!({"experimental":{"sidebar_multi_select":true}});
    std::fs::write(settings.join("opencode.json"), options.to_string()).unwrap();
    fixture.config["interactive"]["config"] = json!({"directory":settings});
    fixture.config["interactive"]["permissions"] =
        json!([{"action":"*","resource":"*","effect":"allow"}]);
    let server = Server::open(&fixture.home, &fixture.config);
    let mut events = server
        .http
        .get(format!(
            "{}/event?types=experimental.job.updated",
            server.base
        ))
        .basic_auth("opencode", Some(PASSWORD))
        .send()
        .await
        .unwrap();
    let mut heard = String::new();

    let sleep = json!({"command":"sleep 60","background":true});
    fixture.run(vec![
        ("shell", sleep.clone()),
        delegate("general", "work", ""),
        ("child:shell", sleep.clone()),
        ("child:shell", json!({"command":"sleep 61"})),
    ]);
    server.prompt("ses_jobs", "go").await;
    server.settle("ses_jobs").await;
    let child = server.child("ses_jobs").await;
    let jobs = async |query: &str| {
        let jobs = server.get(&format!("experimental/job{query}")).await;
        jobs.as_array().unwrap().clone()
    };
    let wait = async |query: &str, count: usize| {
        for _ in 0..500 {
            let found = jobs(query).await;
            if found.len() == count {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{:?}", jobs(query).await);
    };
    let all = wait("", 3).await;
    let own = jobs("?sessionID=ses_jobs").await;
    let kinds = own.iter().map(|job| job["kind"].as_str().unwrap());
    assert_eq!(kinds.collect::<Vec<_>>(), ["shell", "subagent"]);
    assert_eq!(own[1]["id"], json!(child));
    assert_eq!(own[1]["childSessionID"], json!(child));
    assert_eq!(own[1]["agent"], "general");
    let below = jobs("?sessionID=ses_jobs&descendants=true&kind=shell").await;
    assert_eq!(below.len(), 2);
    assert!(jobs("?status=completed").await.is_empty());
    let (status, _) = server
        .send("GET", "experimental/job?sessionID=ses_none", json!(null))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A quiet stop tells nobody. The other one tells the conversation, which goes on.
    let stop = async |id: &str, query: &str| {
        let path = format!("experimental/job/{id}/cancel{query}");
        let (status, error) = server.send("POST", &path, json!(null)).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{error}");
    };
    let before = server.settle("ses_jobs").await;
    let deep = all.iter().find(|job| job["sessionID"] == *child).unwrap();
    stop(deep["id"].as_str().unwrap(), "?quiet=true").await;
    stop(&child, "?quiet=true").await;
    wait("", 1).await;
    server.settle(&child).await;
    assert_eq!(server.settle("ses_jobs").await, before);
    stop(own[0]["id"].as_str().unwrap(), "").await;
    wait("", 0).await;
    let told = async || {
        let messages = server.settle("ses_jobs").await;
        messages.to_string().contains("state=\\\"cancelled\\\"")
    };
    for _ in 0..500 {
        if told().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(told().await);
    stop("sh_unknown", "").await;
    while heard.matches("\"cancelled\"").count() < 3 {
        let more = tokio::time::timeout(Duration::from_secs(5), events.chunk());
        let more = more.await.unwrap().unwrap().unwrap();
        heard += &String::from_utf8_lossy(&more);
    }
    assert_eq!(heard.matches("\"running\"").count(), 3, "{heard}");

    // What a client asks for when it starts.
    let (_, flags) = server.send("GET", "experimental/flag", json!(null)).await;
    let wanted = json!({"full_codemode":false,"mcp_apps":false,"sidebar_multi_select":true,"no_project":true});
    assert_eq!(flags["data"], wanted);
    let (_, shells) = server.send("GET", "config/shell", json!(null)).await;
    let shells = shells.as_array().unwrap();
    assert!(shells.iter().any(|shell| shell["path"] == "/bin/sh"));
    let (status, made) = server
        .send("POST", "experimental/location/scratch", json!(null))
        .await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let folder = made["directory"].as_str().unwrap();
    let name = Path::new(folder).file_name().unwrap().to_str().unwrap();
    let path = format!("location?location[directory]={folder}");
    let (_, found) = server.send("GET", &path, json!(null)).await;
    assert_eq!(found["project"]["id"], format!("scratch-{name}"));
    let (_, projects) = server.send("GET", "project", json!(null)).await;
    assert!(!projects.to_string().contains("scratch-"));
    let (status, error) = server.send("GET", "plugin/gui?id=none", json!(null)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error["_tag"], "PluginNotFoundError");
}

#[tokio::test]
async fn deleting_a_conversation_stops_its_work_and_its_subagents() {
    let mut fixture = scripted_project().await;
    fixture.config["interactive"]["permissions"] =
        json!([{"action":"*","resource":"*","effect":"allow"}]);
    let server = Server::open(&fixture.home, &fixture.config);
    let mut events = server
        .http
        .get(format!("{}/event?types=session.deleted", server.base))
        .basic_auth("opencode", Some(PASSWORD))
        .send()
        .await
        .unwrap();
    let begin = async |sid: &str| {
        fixture.run(vec![
            ("shell", json!({"command":"sleep 60","background":true})),
            delegate("general", "work", ""),
            ("child:shell", json!({"command":"touch begun; sleep 61"})),
        ]);
        server.prompt(sid, "go").await;
        server.settle(sid).await;
        let child = server.child(sid).await;
        for _ in 0..500 {
            if std::fs::remove_file(fixture.project.join("begun")).is_ok() {
                return child;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the subagent does nothing");
    };
    let delete = async |sid: &str| {
        let path = format!("session/{sid}");
        server.send("DELETE", &path, json!(null)).await.0
    };

    // Everything goes, whatever still ran.
    let child = begin("ses_gone").await;
    assert_eq!(server.get("experimental/job").await[1]["id"], json!(child));
    let calls = fixture.log.lock().unwrap().len();
    // Two clients at once do not get in each other's way.
    let (first, second) = tokio::join!(delete("ses_gone"), delete("ses_gone"));
    assert!([first, second].contains(&StatusCode::NO_CONTENT));
    for sid in ["ses_gone", &child] {
        let path = format!("session/{sid}");
        let (status, _) = server.send("GET", &path, json!(null)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(delete(sid).await, StatusCode::NOT_FOUND);
    }
    assert_eq!(server.get("experimental/job").await, json!([]));
    let mut heard = String::new();
    while heard.matches("\"aggregateID\"").count() < 2 {
        let more = tokio::time::timeout(Duration::from_secs(5), events.chunk());
        let more = more.await.unwrap().unwrap().unwrap();
        heard += &String::from_utf8_lossy(&more);
    }
    let (parent, below) = (heard.find("ses_gone"), heard.find(child.as_str()));
    assert!(parent < below, "{heard}");
    assert_eq!(fixture.log.lock().unwrap().len(), calls);

    // The conversation a deleted one worked for is told, and goes on.
    let child = begin("ses_stays").await;
    assert_eq!(delete(&child).await, StatusCode::NO_CONTENT);
    let messages = server.settle("ses_stays").await.to_string();
    assert!(messages.contains("Subagent cancelled"), "{messages}");

    // Its name can be used again, and starts from nothing.
    server.prompt("ses_gone", "again").await;
    let messages = server.settle("ses_gone").await;
    assert_eq!(messages[0]["text"], "again");
}

#[tokio::test]
async fn files_go_with_the_last_conversation_that_uses_them() {
    let fixture = scripted_project().await;
    let server = Server::open(&fixture.home, &fixture.config);
    let kept = || {
        let files = std::fs::read_dir(fixture.home.join("blobs")).unwrap();
        files.count()
    };
    let attach = async |sid: &str, mid: &str, text: &str| {
        let path = format!("session/{sid}/prompt");
        let file =
            json!({"uri":format!("data:application/zip;base64,{text}"),"mime":"application/zip"});
        let prompt = json!({"id":mid,"text":"x","files":[file]});
        let sent = server.post(&path, prompt).await;
        assert_eq!(sent.status(), StatusCode::OK);
        server.settle(sid).await;
    };
    let delete = async |sid: &str| {
        let path = format!("session/{sid}");
        let (status, _) = server.send("DELETE", &path, json!(null)).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    };
    server.post("session", json!({"id":"ses_one"})).await;
    server.post("session", json!({"id":"ses_two"})).await;
    attach("ses_one", "msg_1", "AAAA").await;
    attach("ses_one", "msg_2", "BBBB").await;
    attach("ses_two", "msg_3", "BBBB").await;
    let (_, fork) = server
        .send("POST", "session/ses_one/fork", json!({"before":"msg_2"}))
        .await;
    let fork = fork["data"]["id"].as_str().unwrap().to_owned();
    attach("ses_one", "msg_4", "CCCC").await;
    assert_eq!(kept(), 3);
    delete("ses_one").await;
    assert_eq!(kept(), 2);
    delete("ses_two").await;
    assert_eq!(kept(), 1);
    let copied = server.get(&format!("session/{fork}/message")).await;
    assert!(copied.to_string().contains("AAAA"), "{copied}");

    // Going back leaves a file until the service starts again, as an interruption can.
    attach(&fork, "msg_5", "DDDD").await;
    let path = format!("session/{fork}/revert/stage");
    server
        .post(&path, json!({"messageID":"msg_5","files":false}))
        .await;
    let path = format!("session/{fork}/revert/commit");
    server.post(&path, json!({})).await;
    assert_eq!(kept(), 2);
    std::fs::write(fixture.home.join("blobs/blob_0.part"), "cut off").unwrap();
    std::fs::write(fixture.home.join("blobs/mine.txt"), "not ours").unwrap();
    drop(server);
    let server = Server::open(&fixture.home, &fixture.config);
    assert_eq!(kept(), 2);
    let (status, _) = server
        .send("DELETE", &format!("session/{fork}"), json!(null))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(kept(), 1);
}

#[tokio::test]
async fn automations_start_by_themselves() {
    let mut fixture = scripted_project().await;
    fixture.config["interactive"]["open"] = json!(true);
    let settings = fixture.home.join("settings");
    std::fs::create_dir(&settings).unwrap();
    let options = json!({"timezone":"Asia/Kolkata"});
    std::fs::write(settings.join("opencode.json"), options.to_string()).unwrap();
    fixture.config["interactive"]["config"] = json!({"directory":settings});
    let server = Server::open(&fixture.home, &fixture.config);
    let base = "experimental/automation";
    let ask = async |method: &str, path: &str, body: Value| {
        let (status, reply) = server.send(method, &format!("{base}{path}"), body).await;
        (status.as_u16(), reply)
    };
    let read = async |id: &str| ask("GET", &format!("/{id}"), json!(null)).await.1["data"].clone();
    let until = async |id: &str, done: &dyn Fn(&Value) -> bool| {
        for _ in 0..1000 {
            let own = read(id).await;
            if done(&own) {
                return own;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{}", read(id).await);
    };

    // A prompt at a time, for a conversation that is at rest.
    server.prompt("ses_timer", "hello").await;
    server.settle("ses_timer").await;
    let prompt = json!({"type":"prompt","prompt":"check the build"});
    let soon = json!({"sessionID":"ses_timer","name":"Soon","trigger":{"type":"at","at":"in 1 second"},"action":prompt});
    let (status, made) = ask("POST", "", soon).await;
    assert_eq!(status, 200, "{made}");
    let soon = made["data"]["id"].as_str().unwrap();
    assert_eq!(made["data"]["tz"], "Asia/Kolkata");
    assert_eq!(made["data"]["status"], "active");
    let done = until(soon, &|own| own["status"] == "done").await;
    assert_eq!(done["lastOutcome"], "fired", "{done}");
    assert_eq!(done["lastOutput"], "Prompted ses_timer");
    assert!(done["nextDueAt"].is_null());
    let messages = server.settle("ses_timer").await;
    let sent = messages.as_array().unwrap().iter();
    let sent = sent.filter(|message| message["text"] == "check the build");
    let sent = sent.collect::<Vec<_>>();
    assert_eq!(sent.len(), 1, "{messages}");
    assert_eq!(sent[0]["metadata"]["automation"]["trigger"], "schedule");
    assert_eq!(sent[0]["description"], "Automation \"Soon\"");
    assert_eq!(messages.as_array().unwrap().last().unwrap()["type"], "idle");

    // What cannot be done is refused before anything is kept.
    let cron = json!({"type":"cron","cron":"0 9 * * mon"});
    for (trigger, action, more, reason) in [
        (
            json!({"type":"every","every":"10 seconds"}),
            prompt.clone(),
            json!({}),
            "every must be at least 1 minute",
        ),
        (
            json!({"type":"at","at":"2020-01-01"}),
            prompt.clone(),
            json!({}),
            "Time is in the past: 2020-01-01",
        ),
        (
            json!({"type":"cron","cron":"0 0 30 2 *"}),
            prompt.clone(),
            json!({}),
            "cron never runs: 0 0 30 2 *",
        ),
        (
            json!({"type":"cron","cron":"0 9 * * mon","tz":"Mars"}),
            prompt.clone(),
            json!({}),
            "Unknown time zone: Mars",
        ),
        (
            cron.clone(),
            prompt.clone(),
            json!({"expires":"in 1 second"}),
            "The automation expires before it first runs",
        ),
        (
            cron.clone(),
            json!({"type":"prompt","prompt":"x","to":{"subagent":"nobody"}}),
            json!({}),
            "Unknown subagent: nobody",
        ),
        (
            cron.clone(),
            json!({"type":"shell","command":"true"}),
            json!({}),
            "Permission denied: shell (true)",
        ),
        (
            cron.clone(),
            json!({"type":"code","code":"return"}),
            json!({}),
            "Permission denied: execute (*)",
        ),
    ] {
        let mut body =
            json!({"sessionID":"ses_timer","name":"x","trigger":trigger,"action":action});
        for (key, value) in more.as_object().unwrap() {
            body[key] = value.clone();
        }
        let (status, error) = ask("POST", "", body).await;
        assert!(matches!(status, 400 | 403), "{status}");
        assert_eq!(error["message"], reason);
    }

    // The model makes one with a command, which the user approves once.
    let weekly = json!({"name":"Weekly","trigger":cron,"action":{"type":"shell","command":"echo made > made; pwd"},"timeout":"1 minute"});
    fixture.run(vec![
        ("automation_create", weekly),
        ("automation_list", json!({})),
    ]);
    server.prompt("ses_timer", "every week").await;
    let request = server.answer("ses_timer", json!({"decision":"once"})).await;
    assert_eq!(request["action"], "shell");
    assert_eq!(request["metadata"]["automation"], "Weekly");
    assert!(request["save"].as_array().is_none_or(Vec::is_empty));
    let messages = server.settle("ses_timer").await.to_string();
    assert!(
        messages.contains("cron \\\"0 9 * * mon\\\" (Asia/Kolkata), active, next "),
        "{messages}"
    );
    let (_, all) = ask("GET", "?sessionID=ses_timer", json!(null)).await;
    let weekly = all["data"][1]["id"].as_str().unwrap().to_owned();
    let (status, _) = ask("POST", &format!("/{weekly}/run"), json!(null)).await;
    assert_eq!(status, 200);
    let ran = until(&weekly, &|own| own["lastOutput"].is_string()).await;
    let shown = ran["lastOutput"].as_str().unwrap();
    assert!(shown.starts_with("Exit code: 0\n/"), "{shown}");
    assert_eq!(
        (&ran["runCount"], &ran["lastOutcome"]),
        (&json!(1), &json!("fired"))
    );
    assert!(fixture.project.join("made").exists());

    // A subagent works for each run without telling the conversation.
    let path = format!("/{weekly}");
    let action = json!({"type":"prompt","prompt":"look around","to":{"subagent":"general"}});
    let (status, error) = ask("PATCH", &path, json!({"action":action})).await;
    assert_eq!(status, 400, "{error}");
    let wanted = json!({"action":action,"timeout":false,"name":"Look"});
    let (status, error) = ask("PATCH", &path, wanted.clone()).await;
    assert_eq!(status, 400);
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("Cannot start subagent general")
    );
    let rules = json!({"permissions":[{"action":"subagent","resource":"*","effect":"allow"}]});
    let (status, error) = server.send("PATCH", "session/ses_timer", rules).await;
    assert!(status.is_success(), "{error}");
    let before = server.settle("ses_timer").await;
    let (status, changed) = ask("PATCH", &path, wanted).await;
    assert_eq!(status, 200, "{changed}");
    assert_eq!(changed["data"]["nextDueAt"], ran["nextDueAt"]);
    let (_, ran) = ask("POST", &format!("{path}/run"), json!(null)).await;
    let output = ran["data"]["lastOutput"].as_str().unwrap();
    let child = output.strip_prefix("Started subagent ").unwrap();
    assert!(child.starts_with("ses_aut_") && child.ends_with("_2"));
    let messages = server.settle(child).await;
    assert_eq!(messages[0]["text"], "look around");
    assert_eq!(server.settle("ses_timer").await, before);

    // Paused, it only runs once resumed. Without its conversation it stops and says why.
    for (order, status) in [("pause", "paused"), ("resume", "active")] {
        let (_, own) = ask("POST", &format!("{path}/{order}"), json!(null)).await;
        assert_eq!(own["data"]["status"], status);
        let (code, _) = ask("POST", &format!("/{weekly}/run"), json!(null)).await;
        assert_eq!(code, if order == "pause" { 400 } else { 200 });
    }
    server.settle(&format!("ses_{weekly}_3")).await;
    let (status, _) = server
        .send("DELETE", "session/ses_timer", json!(null))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, own) = ask("POST", &format!("{path}/run"), json!(null)).await;
    assert_eq!(own["data"]["status"], "paused");
    assert_eq!(
        own["data"]["lastOutput"],
        "The session that created this automation no longer exists"
    );

    // They outlive the service, and one missed meanwhile runs late, once.
    server.post("session", json!({"id":"ses_late"})).await;
    let missed = json!({"sessionID":"ses_late","name":"Missed","trigger":{"type":"at","at":"in 1 second"},"action":prompt});
    let (_, missed) = ask("POST", "", missed).await;
    let missed = missed["data"]["id"].as_str().unwrap().to_owned();
    drop(server);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let server = Server::open(&fixture.home, &fixture.config);
    for _ in 0..1000 {
        let own = server.get(&format!("{base}/{missed}")).await;
        if own["status"] == "done" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let messages = server.settle("ses_late").await;
    assert_eq!(messages[0]["text"], "check the build");
    let (status, _) = server
        .send("DELETE", &format!("{base}/{missed}"), json!(null))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, error) = server
        .send("GET", &format!("{base}/{missed}"), json!(null))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error["_tag"], "AutomationNotFoundError");
}

#[tokio::test]
async fn an_automation_runs_a_program_without_a_model() {
    let mut fixture = scripted_project().await;
    fixture.config["interactive"]["open"] = json!(true);
    std::fs::write(fixture.project.join(".env"), "KEY=1\n").unwrap();
    let server = Server::open(&fixture.home, &fixture.config);
    let base = "experimental/automation";
    let ask = async |method: &str, path: &str, body: Value| {
        let (status, reply) = server.send(method, &format!("{base}{path}"), body).await;
        (status.as_u16(), reply)
    };
    server.prompt("ses_code", "hello").await;
    server.settle("ses_code").await;
    let cron = json!({"type":"cron","cron":"0 9 * * mon"});
    let body = |code: &str| json!({"sessionID":"ses_code","name":"x","trigger":cron,"action":{"type":"code","code":code}});

    // What a program reaches is known before anything is approved.
    for (code, reason) in [
        (
            "const t = tools; t.shell({})",
            "not alias or pass the tools object. (line 1, column 11)",
        ),
        (
            "tools[now]()",
            "not with dynamic bracket expressions. (line 1, column 7)",
        ),
        (
            "await tools.automation.create({})",
            "Tool automation.create cannot be used inside an automation",
        ),
        (
            "await tools.nothing.here({})",
            "Unknown Code Mode tool: nothing.here",
        ),
        ("return (", "SyntaxError: "),
    ] {
        let (status, error) = ask("POST", "", body(code)).await;
        assert_eq!(status, 400, "{error}");
        let told = error["message"].as_str().unwrap();
        assert!(told.contains(reason), "{told}");
    }
    let mut quick = body("return");
    quick["trigger"] = json!({"type":"every","every":"10 seconds"});
    let (_, error) = ask("POST", "", quick).await;
    assert_eq!(error["message"], "every must be at least 15 seconds");

    // The user approves its tools once, whatever they will be called with.
    let code = "const seen = (state ?? 0) + 1;\nconsole.log(`run ${input.runs} ${args.name}`);\nconst text = await tools.shell({ command: `echo ${seen} >> seen; cat seen` });\nif (seen < 2) return { state: seen };\nreturn { state: seen, done: true, send: { prompt: `Seen ${text}` } };";
    let made = json!({"name":"Count","trigger":cron,"action":{"type":"code","code":code,"args":{"name":"Bob"}}});
    fixture.run(vec![("automation_create", made)]);
    server.prompt("ses_code", "count").await;
    let request = server.answer("ses_code", json!({"decision":"once"})).await;
    assert_eq!(request["action"], "shell");
    assert_eq!(request["resources"], json!(["*"]));
    assert_eq!(request["metadata"]["code"], code);
    assert_eq!(request["metadata"]["tools"], json!(["shell"]));
    assert!(request["save"].as_array().is_none_or(Vec::is_empty));
    server.settle("ses_code").await;
    let (_, all) = ask("GET", "?sessionID=ses_code", json!(null)).await;
    let path = format!("/{}", all["data"][0]["id"].as_str().unwrap());
    let run = async || {
        let (status, own) = ask("POST", &format!("{path}/run"), json!(null)).await;
        assert_eq!(status, 200, "{own}");
        own["data"].clone()
    };
    let own = run().await;
    assert_eq!((&own["state"], &own["runCount"]), (&json!(1), &json!(1)));
    assert_eq!(own["lastOutput"], "run 0 Bob");
    let own = run().await;
    assert_eq!((&own["state"], &own["status"]), (&json!(2), &json!("done")));
    assert_eq!(own["lastOutput"], "Prompted ses_code\nrun 1 Bob");
    let messages = server.settle("ses_code").await;
    let sent = messages.as_array().unwrap().iter();
    let sent =
        sent.filter(|message| message["text"] == "Seen 1\n2\n" || message["text"] == "Seen 1\n2");
    assert_eq!(sent.count(), 1, "{messages}");

    // Nobody can answer for what was not approved. What fails keeps nothing.
    let settle = async |asked: &str| {
        let mut rules = ["execute", "shell"]
            .map(|own| json!({"action":own,"resource":"*","effect":"allow"}))
            .to_vec();
        rules.push(json!({"action":"shell","resource":asked,"effect":"ask"}));
        let path = "session/ses_code";
        let (status, error) = server
            .send("PATCH", path, json!({"permissions":rules}))
            .await;
        assert!(status.is_success(), "{error}");
    };
    // An approval does not stand for what the user wants to be asked each time.
    settle("git push*").await;
    let (status, error) = ask("POST", "", body("await tools.shell({command:'ls'})")).await;
    assert_eq!(status, 403);
    assert_eq!(error["message"], "Permission denied: shell (*, git push*)");
    let open = json!({"permissions":[{"action":"*","resource":"*","effect":"allow"}]});
    let alone = "and nobody is present to give it";
    for (code, more, outcome, output) in [
        (
            "return await tools.shell({command:'git push'})",
            json!({}),
            "failed",
            alone,
        ),
        (
            "await tools.read({path:'.env'})",
            json!({}),
            "failed",
            alone,
        ),
        (
            "await globalThis.tools['glob']({pattern:'*'})",
            json!({}),
            "failed",
            "Unknown tool",
        ),
        (
            "while (true);",
            json!({"timeout":"1 second"}),
            "failed",
            "Timed out after 1 second",
        ),
        (
            "await tools.shell({command:'sleep 9', timeout:100})",
            json!({}),
            "failed",
            "The command was stopped after 100 ms",
        ),
        (
            "return 'x'.repeat(40000)",
            json!({}),
            "failed",
            "exceeded the 32768-byte output limit",
        ),
        (
            "console.log('a'); return { sate: 1 }",
            json!({}),
            "failed",
            "return nothing or { state?, done?, send? }",
        ),
        (
            "const a = await tools.read({path:'seen'})",
            json!({}),
            "fired",
            "",
        ),
    ] {
        let mut wanted = body(code);
        for (key, value) in more.as_object().unwrap() {
            wanted[key] = value.clone();
        }
        server.send("PATCH", "session/ses_code", open.clone()).await;
        let (status, made) = ask("POST", "", wanted).await;
        assert_eq!(status, 200, "{code}: {made}");
        settle("git push*").await;
        let id = made["data"]["id"].as_str().unwrap();
        let (_, own) = ask("POST", &format!("/{id}/run"), json!(null)).await;
        let own = &own["data"];
        assert_eq!(own["lastOutcome"], outcome, "{code}: {own}");
        assert!(
            own["lastOutput"].as_str().unwrap_or("").contains(output),
            "{own}"
        );
        assert_eq!(own["runCount"], i32::from(outcome == "fired"));
        assert!(own["state"].is_null());
    }

    settle("nothing").await;
    let (status, _) = ask("POST", "", body("await tools.shell({command:'ls'})")).await;
    assert_eq!(status, 403);
    server.send("PATCH", "session/ses_code", open).await;

    // A program under way does not hold the others, is not started twice, and ends with its automation.
    let (_, long) = ask(
        "POST",
        "",
        body("const a = await tools.shell({command:'sleep 60', timeout:60000})"),
    )
    .await;
    let long = format!("/{}", long["data"]["id"].as_str().unwrap());
    let order = format!("{long}/run");
    let watch = async {
        while ask("GET", &long, json!(null)).await.1["data"]["running"] != true {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let (status, error) = ask("POST", &order, json!(null)).await;
        assert_eq!(
            (status, &error["message"]),
            (400, &json!("The automation is already running"))
        );
        run_quick(&server, body("return")).await;
        assert_eq!(ask("DELETE", &long, json!(null)).await.0, 204);
    };
    let ((status, _), ()) = tokio::join!(ask("POST", &order, json!(null)), watch);
    assert_eq!(status, 404);
}

async fn run_quick(server: &Server, body: Value) {
    let (_, made) = server.send("POST", "experimental/automation", body).await;
    let path = format!(
        "experimental/automation/{}/run",
        made["data"]["id"].as_str().unwrap()
    );
    let (_, own) = server.send("POST", &path, json!(null)).await;
    assert_eq!(own["data"]["lastOutcome"], "fired");
}

#[tokio::test]
async fn a_goal_goes_on_until_a_reviewer_finds_it_met() {
    let fixture = scripted_project().await;
    std::fs::write(fixture.project.join("a.txt"), "one\n").unwrap();
    let opened = |fixture: &Scripted| Server::open(&fixture.home, &fixture.config);
    let mut server = opened(&fixture);
    let sent = |log: &Log| log.lock().unwrap().clone();
    let read = || ("read", json!({"path":"a.txt"}));
    let judged = |verdict: &str, reason: &str| {
        let said = json!({"verdict":verdict,"reason":reason,"next_step":"Look again"});
        ("say", json!(format!("Verdict: {said}")))
    };
    async fn order(server: &Server, sid: &str, text: &str) -> (StatusCode, Value) {
        let body = json!({"name":"goal","text":text});
        server
            .send("POST", &format!("session/{sid}/command"), body)
            .await
    }
    async fn goal(server: &Server, sid: &str) -> Value {
        let body = json!({"input":{"sessionID":sid}});
        let (status, reply) = server.send("POST", "rpc/opencode.goal/get", body).await;
        assert_eq!(status, StatusCode::OK);
        reply["output"].clone()
    }

    server.post("session", json!({"id":"ses_goal"})).await;
    assert_eq!(goal(&server, "ses_goal").await, Value::Null);
    for (text, reason) in [
        ("", "Usage: /goal <objective> | pause | resume | clear"),
        ("pause", "No active goal to pause."),
        ("Resume", "No paused goal to resume."),
        ("clear", "No goal is set."),
    ] {
        let (status, body) = order(&server, "ses_goal", text).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["message"], reason);
    }

    // One run, however often it is told to go on.
    fixture.run(vec![
        read(),
        ("say", json!("It is there")),
        judged("continue", "Not shown"),
        read(),
        ("say", json!("Shown")),
        ("say", json!("no idea")),
        judged("done", "It was shown"),
    ]);
    let (status, _) = order(&server, "ses_goal", "\"Show <a>\"").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let messages = server.settle("ses_goal").await;
    let found = goal(&server, "ses_goal").await;
    assert_eq!(found["status"], "complete", "{found} {messages}");
    assert_eq!(found["reason"], "It was shown");
    assert_eq!((&found["rounds"], &found["stalls"]), (&json!(1), &json!(0)));
    assert_eq!(found["objective"], "Show <a>");
    let told = messages.as_array().unwrap().iter();
    let told = told.filter(|item| item["metadata"]["source"] == "goal");
    let told = told.collect::<Vec<_>>();
    assert_eq!(told.len(), 2, "{messages}");
    assert_eq!(told[0]["type"], "synthetic");
    assert_eq!(told[0]["description"], "Goal: Show <a>");
    assert!(told[0]["text"].as_str().unwrap().contains("Show &lt;a&gt;"));
    let onward = told[1]["text"].as_str().unwrap();
    assert!(onward.contains("Not shown\nNext step: Look again"));
    let mut runs = messages.as_array().unwrap().iter();
    assert_eq!(
        runs.by_ref().filter(|item| item["type"] == "idle").count(),
        1
    );
    let (_, session) = server.send("GET", "session/ses_goal", json!({})).await;
    assert_eq!(session["data"]["title"], "Show <a>");
    let log = sent(&fixture.log);
    assert_eq!(log.len(), 7);
    let asked = log[2]["messages"].to_string();
    assert!(asked.contains("You are now the reviewer") && asked.contains("It is there"));
    assert_eq!(log[2]["tools"], log[1]["tools"]);
    // It is not told what a user did not say.
    assert!(!asked.contains("paused"));
    let (_, refused) = order(&server, "ses_goal", " ").await;
    let status = "Goal achieved: Show <a>\nIt was shown\nUsage: ";
    assert!(refused["message"].as_str().unwrap().starts_with(status));

    // A reviewer who reads too much has the conversation summed up once.
    fixture.run(vec![
        read(),
        ("say", json!("Read")),
        ("refuse", json!("prompt is too long: 9 tokens > 8 maximum")),
        ("say", json!(SUMMARY)),
        judged("blocked", "Needs a key"),
    ]);
    order(&server, "ses_goal", "Ship it").await;
    let messages = server.settle("ses_goal").await;
    let found = goal(&server, "ses_goal").await;
    assert_eq!(found["status"], "paused", "{found} {messages}");
    assert_eq!(found["reason"], "Needs a key");
    let kinds = messages.as_array().unwrap().iter();
    assert_eq!(kinds.filter(|item| item["type"] == "compaction").count(), 1);

    // Three rounds without doing anything.
    fixture.run(vec![
        ("say", json!("Thinking")),
        judged("continue", "a"),
        ("say", json!("Thinking")),
        judged("continue", "b"),
        ("say", json!("Thinking")),
        judged("continue", "c"),
    ]);
    order(&server, "ses_goal", "resume").await;
    server.settle("ses_goal").await;
    let found = goal(&server, "ses_goal").await;
    assert_eq!(found["reason"], "Not making progress: c", "{found}");
    assert_eq!(found["rounds"], 3);

    // The user stops it, and a word of theirs is read by the reviewer.
    fixture.run(vec![("hang", json!({}))]);
    order(&server, "ses_goal", "resume").await;
    while !fixture.script.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    server.post("session/ses_goal/interrupt", json!({})).await;
    server.settle("ses_goal").await;
    let found = goal(&server, "ses_goal").await;
    assert_eq!(found["reason"], "Stopped by the user", "{found}");
    fixture.run(vec![("say", json!("Hm")), ("late", json!({}))]);
    order(&server, "ses_goal", "resume").await;
    while !fixture.script.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    server.prompt("ses_goal", "please stop").await;
    fixture.run(vec![
        judged("continue", "d"),
        ("say", json!("Fine")),
        judged("paused", "Asked to stop"),
    ]);
    server.settle("ses_goal").await;
    let found = goal(&server, "ses_goal").await;
    assert_eq!(found["reason"], "Asked to stop", "{found}");

    // A start of the service goes on with the goal, as with the conversation.
    fixture.run(vec![("hang", json!({}))]);
    order(&server, "ses_goal", "resume").await;
    while !fixture.script.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    drop(server);
    fixture.run(vec![("say", json!("Back")), judged("done", "All there")]);
    server = opened(&fixture);
    server.settle("ses_goal").await;
    let found = goal(&server, "ses_goal").await;
    assert_eq!(found["status"], "complete", "{found}");
    let (status, _) = order(&server, "ses_goal", "clear").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(goal(&server, "ses_goal").await, Value::Null);

    // Taking back its first message drops a goal. One with a file is a message of the user.
    std::fs::write(fixture.project.join("b.txt"), "two\n").unwrap();
    let uri = format!("file://{}/b.txt", fixture.project.display());
    fixture.run(vec![("say", json!("Ok")), judged("done", "Yes")]);
    server.post("session", json!({"id":"ses_file"})).await;
    let body = json!({"name":"goal","text":"Read it","files":[{"uri":uri,"name":"b.txt"}]});
    let (status, body) = server.send("POST", "session/ses_file/command", body).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let messages = server.settle("ses_file").await;
    assert_eq!(goal(&server, "ses_file").await["status"], "complete");
    let first = messages.as_array().unwrap().iter();
    let first = first.clone().find(|item| item["type"] == "user").unwrap();
    assert_eq!(first["metadata"]["source"], "goal");
    let back = json!({"messageID":first["id"]});
    let base = "session/ses_file/revert";
    let (status, body) = server.send("POST", &format!("{base}/stage"), back).await;
    assert!(status.is_success(), "{body}");
    server
        .send("POST", &format!("{base}/commit"), json!({}))
        .await;
    assert_eq!(goal(&server, "ses_file").await, Value::Null);

    let (status, wrong) = server
        .send("POST", "rpc/opencode.goal/set", json!({"input":{}}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(wrong["type"], "rpc.method_not_found");
}

#[tokio::test]
async fn a_goal_waits_for_commands_and_survives_a_summary() {
    let mut fixture = scripted_project().await;
    let settings = json!({"compaction":{"keep":{"tokens":0}},"permission":"allow"});
    std::fs::write(fixture.project.join("opencode.json"), settings.to_string()).unwrap();
    std::fs::write(fixture.project.join("a.txt"), "one\n").unwrap();
    let system = fixture.home.join("system");
    fixture.config["interactive"]["config"] = json!({"system":system});
    let server = Server::open(&fixture.home, &fixture.config);
    let order = async |text: &str| {
        let body = json!({"name":"goal","text":text});
        let path = "session/ses_goal/command";
        let (status, body) = server.send("POST", path, body).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    };
    let goal = async || {
        let body = json!({"input":{"sessionID":"ses_goal"}});
        let (_, mut reply) = server.send("POST", "rpc/opencode.goal/get", body).await;
        reply["output"].take()
    };
    let judged = |verdict: &str| {
        let said = json!({"verdict":verdict,"reason":verdict});
        ("say", json!(said.to_string()))
    };

    // While its command runs, the conversation rests. The end of the command wakes it.
    let go = fixture.project.join("go");
    let command = format!("until [ -e {} ]; do sleep 0.05; done", go.display());
    server.post("session", json!({"id":"ses_goal"})).await;
    fixture.run(vec![
        ("shell", json!({"command":command,"background":true})),
        ("say", json!("Building")),
        judged("wait"),
    ]);
    order("Build it").await;
    server.settle("ses_goal").await;
    assert_eq!(goal().await["status"], "active");
    {
        let log = fixture.log.lock().unwrap();
        let asked = log.last().unwrap()["messages"].to_string();
        assert!(asked.contains(&format!("- {command}")), "{asked}");
    }
    fixture.run(vec![("say", json!("Built")), judged("done")]);
    std::fs::write(go, "").unwrap();
    for _ in 0..500 {
        if goal().await["status"] == "complete" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(goal().await["status"], "complete");
    server.settle("ses_goal").await;

    // A summary leaves the objective out, but the message to go on names it.
    fixture.run(vec![
        ("read", json!({"path":"a.txt"})),
        ("say", json!("One")),
        ("refuse", json!("prompt is too long: 9 tokens > 8 maximum")),
        ("say", json!(SUMMARY)),
        judged("continue"),
        ("read", json!({"path":"a.txt"})),
        ("say", json!("Two")),
        judged("done"),
    ]);
    order("Count lines").await;
    let messages = server.settle("ses_goal").await;
    assert_eq!(goal().await["status"], "complete", "{messages}");
    let shown = |text: &str| {
        let log = fixture.log.lock().unwrap();
        let asked = log.last().unwrap()["messages"].to_string();
        asked.matches(text).count()
    };
    assert_eq!(shown("A goal is active for this session"), 0);

    // One made while it works is followed by a reminder.
    fixture.run(vec![
        ("shell", json!({"command":"sleep 0.4"})),
        ("say", json!(SUMMARY)),
        ("read", json!({"path":"a.txt"})),
        ("say", json!("Three")),
        judged("done"),
    ]);
    order("Count words").await;
    while fixture.script.lock().unwrap().len() > 4 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    server.post("session/ses_goal/compact", json!({})).await;
    let messages = server.settle("ses_goal").await;
    assert_eq!(goal().await["status"], "complete", "{messages}");
    assert_eq!(shown("A goal is active for this session"), 1, "{messages}");
    let told = messages.as_array().unwrap().iter();
    let told = told.filter(|item| item["metadata"]["reminder"] == true);
    assert_eq!(told.count(), 1);
}

/// Answers what a conversation asks of its browser, as the app would, and notes it.
async fn desk(base: String, answer: impl Fn(&Value) -> Option<Value>, log: Log) {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let events = http.get(format!(
        "{base}/event?types=rpc.experimental.browser.control"
    ));
    let events = events.basic_auth("opencode", Some(PASSWORD)).send();
    let mut events = events.await.unwrap();
    let mut text = String::new();
    while let Ok(Some(bytes)) = events.chunk().await {
        text.push_str(std::str::from_utf8(&bytes).unwrap());
        while let Some((frame, rest)) = text.split_once("\n\n") {
            let frame = frame.strip_prefix("data: ").unwrap_or("null").to_owned();
            text = rest.to_owned();
            let event = serde_json::from_str::<Value>(&frame).unwrap_or_default();
            let control = &event["data"];
            if control["type"] != "command" {
                log.lock().unwrap().push(json!({"told":control["type"]}));
                continue;
            }
            let call = async |method: &str, more: Value| {
                let mut input = json!({"sessionID":"ses_web","connectionID":control["connectionID"],"requestID":control["requestID"]});
                input
                    .as_object_mut()
                    .unwrap()
                    .extend(more.as_object().unwrap().clone());
                let path = format!("{base}/rpc/experimental.browser/{method}");
                let own = http.post(path).basic_auth("opencode", Some(PASSWORD));
                let own = own.json(&json!({"input":input})).send().await.unwrap();
                own.json::<Value>().await.unwrap()
            };
            let command = call("command", json!({})).await["output"].take();
            let outcome = answer(&command["action"]);
            log.lock().unwrap().push(command);
            if let Some(outcome) = outcome {
                assert_eq!(call("result", json!({"outcome":outcome})).await, json!({}));
            }
        }
    }
}

#[tokio::test]
async fn the_browser_of_the_app_is_driven_while_it_is_attached() {
    const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let mut fixture = scripted_project().await;
    fixture.config["interactive"]["permissions"] =
        json!([{"action":"browser","resource":"hover","effect":"deny"}]);
    std::fs::write(fixture.project.join("page.html"), "<p>").unwrap();
    let server = Server::open(&fixture.home, &fixture.config);
    let id = format!("tab_{}", "a".repeat(36));
    let tab = json!({"id":id,"url":"https://a.test/","title":"A","loading":false,"canGoBack":false,"canGoForward":false,"generation":7});
    let rpc = async |method: &str, input: Value| {
        let path = format!("rpc/experimental.browser/{method}");
        server.send("POST", &path, json!({"input":input})).await
    };
    let answer = |shown: Value| {
        move |action: &Value| {
            let value = match action["type"].as_str().unwrap() {
                "click" if action["ref"] == "e2" => {
                    return Some(json!({"type":"failure","code":"stale_ref","message":"Gone."}));
                }
                "evaluate" if action["script"] == "forever" => return None,
                "evaluate" => json!({"tab":shown,"value":action["script"]}),
                "preview" => {
                    json!({"path":action["path"],"tabID":shown["id"],"url":"oc-preview://a/","tab":shown})
                }
                "screenshot" => {
                    let file = json!({"id":format!("file_{}", "b".repeat(36)),"name":"../a.png","mime":"image/png","data":PIXEL});
                    return Some(
                        json!({"type":"success","result":{"value":{"tab":shown},"files":[file]}}),
                    );
                }
                _ => shown.clone(),
            };
            Some(json!({"type":"success","result":{"value":value,"files":[]}}))
        }
    };
    let log = Log::default();
    let app = tokio::spawn(desk(server.base.clone(), answer(tab.clone()), log.clone()));
    server.prompt("ses_web", "hello").await;
    server.settle("ses_web").await;
    let first = fixture.log.lock().unwrap()[0].to_string();
    assert!(!first.contains("In-app") && !first.contains("in-app browser"));

    // The attachment is a subscription held until replacement or explicit cancellation.
    // The ordinary request deadline would disconnect it halfway through a busy test run.
    let subscription = reqwest::Client::builder().no_proxy().build().unwrap();
    let attach = |name: &str| {
        let path = format!("{}/rpc/experimental.browser/attach", server.base);
        let own = subscription
            .post(path)
            .basic_auth("opencode", Some(PASSWORD));
        let input = json!({"sessionID":"ses_web","connectionID":name,"version":4});
        tokio::spawn(own.json(&json!({"input":input})).send())
    };
    let told = async |count: usize| {
        for _ in 0..500 {
            let log = log.lock().unwrap().clone();
            if log.iter().filter(|own| own["told"] == "attached").count() == count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never attached");
    };
    let before = attach("one");
    told(1).await;
    let line = attach("two");
    told(2).await;
    let replaced = before
        .await
        .unwrap()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(replaced, json!({"output":"replaced"}));
    let state = |name: &str| json!({"sessionID":"ses_web","connectionID":name,"state":{"tabs":[tab],"focusedTabID":id}});
    assert_eq!(rpc("state", state("one")).await.1["type"], "unavailable");
    assert_eq!(
        rpc("state", state("two")).await,
        (StatusCode::OK, json!({}))
    );

    let run = async |code: &str| {
        let code = format!("const tabID = '{id}'; const own = tools.browser; {code}");
        fixture.run(vec![("execute", json!({"code":code}))]);
        server.prompt("ses_web", "go").await;
    };
    let last = async || {
        let messages = server.settle("ses_web").await;
        let mut parts = messages.as_array().unwrap().iter().rev();
        let own = parts
            .find(|own| own["content"][0]["type"] == "tool")
            .unwrap();
        own["content"][0]["state"].clone()
    };
    run("await own.click({tabID, ref:'e1'}); await own.tabs.open({path:'page.html'}); return (await own.evaluate({tabID, script:'return 1'})).value").await;
    let done = last().await;
    assert_eq!(
        done["content"][0]["text"], "(async () => {\nreturn 1\n})()",
        "{done}"
    );
    let told = fixture.log.lock().unwrap().last().unwrap().to_string();
    assert!(
        told.contains("<id>browser</id>") || told.contains("&lt;id&gt;browser&lt;/id&gt;"),
        "{told}"
    );
    let commands = log.lock().unwrap().clone();
    let click = json!({"action":{"type":"click","tabID":id,"ref":"e1"},"files":[],"generation":7});
    assert!(commands.contains(&click), "{commands:?}");

    for (code, reason) in [
        ("own.click({tabID, ref:'e2'})", "[browser.stale_ref] Gone."),
        (
            "own.hover({tabID, ref:'e1'})",
            "[browser.denied] browser.hover is denied",
        ),
        (
            "own.click({tabID, ref:'e1', at:2})",
            "Valid parameters: tabID, ref, button, count, modifiers",
        ),
        (
            "own.tabs.open({url:'/etc/hosts'})",
            "is a local file, not a web address",
        ),
        (
            "own.tabs.open({path:'../a.html'})",
            "cannot show a file outside",
        ),
        (
            "own.back({tabID:'tab_'+'c'.repeat(36)})",
            "[browser.tab_unavailable]",
        ),
    ] {
        run(&format!("await {code}")).await;
        let done = last().await;
        let text = done["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(reason), "{code}: {text}");
    }

    // Saving what a page gives is a change like another.
    run("return (await own.screenshot({tabID})).files[0].path").await;
    for action in ["external_directory", "edit"] {
        let asked = server.answer("ses_web", json!({"decision":"once"})).await;
        assert_eq!(asked["action"], action, "{asked}");
    }
    let done = last().await;
    assert_eq!(done["content"][1]["mime"], "image/png", "{done}");
    let saved = Path::new(done["content"][0]["text"].as_str().unwrap()).to_owned();
    assert!(
        saved.starts_with(&fixture.home) && saved.ends_with("0/.._a.png"),
        "{saved:?}"
    );
    assert!(saved.exists());

    // The app is told to stop, and hanging up ends what the browser allowed.
    run("await own.evaluate({tabID, script:'forever'})").await;
    let waits = |name: &str| {
        let log = log.lock().unwrap();
        log.iter()
            .any(|own| own["told"] == name || own["action"]["script"] == name)
    };
    let until = async |name: &str| {
        for _ in 0..500 {
            if waits(name) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no {name}");
    };
    until("forever").await;
    server.post("session/ses_web/interrupt", json!({})).await;
    until("cancel").await;
    server.settle("ses_web").await;
    assert!(!line.is_finished(), "attachment closed before cancellation");
    line.abort();
    for _ in 0..500 {
        if rpc("state", state("two")).await.0 != StatusCode::OK {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    run("await own.back({tabID})").await;
    let done = last().await;
    let text = done["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Unknown tool"), "{text}");
    let gone = server.send("DELETE", "session/ses_web", json!({})).await;
    assert_eq!(gone.0, StatusCode::NO_CONTENT);
    assert!(!saved.exists());
    app.abort();
}

#[tokio::test]
async fn a_conversation_leaves_as_a_file_and_comes_back() {
    const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let fixture = scripted_project().await;
    std::fs::write(fixture.project.join("note.txt"), "a note").unwrap();
    let server = Server::open(&fixture.home, &fixture.config);
    let picture = json!({"uri":format!("data:image/png;base64,{PIXEL}"),"name":"dot.png"});
    fixture.run(vec![("read", json!({"path":"note.txt"}))]);
    server
        .post("session", json!({"id":"ses_web","title":"Mine"}))
        .await;
    let prompt = json!({"text":"private words","files":[picture]});
    server.post("session/ses_web/prompt", prompt).await;
    let before = server.settle("ses_web").await;
    let path = "experimental/session/ses_web/export";
    let whole = server.get(path).await;
    assert_eq!(whole["messages"], before);
    assert!(whole.to_string().contains(PIXEL));
    let bare = server
        .get(&format!("{path}?sanitize=true"))
        .await
        .to_string();
    for word in ["private words", "a note", "note.txt", "dot.png", PIXEL] {
        assert!(whole.to_string().contains(word), "{word}");
        assert!(!bare.contains(word), "{word}");
    }

    let import = async |body: &Value| {
        let path = "experimental/session/import";
        server.send("POST", path, body.clone()).await
    };
    assert_eq!(import(&whole).await.0, StatusCode::CONFLICT);
    let mut other = whole.clone();
    other["info"]["id"] = json!("ses_other");
    assert_eq!(import(&other).await.0, StatusCode::CONFLICT);
    let hash = format!(
        "{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(
            base64::Engine::decode(&base64::prelude::BASE64_STANDARD, PIXEL).unwrap()
        )
    );

    // A file that names what another conversation stored does not get to see it.
    let time = json!({"created":1});
    let called = json!({"type":"tool","id":"c","name":"read","time":time,"state":{"status":"completed","input":{},
        "content":[{"type":"file","uri":format!("media:{hash}"),"mime":"image/png"}]}});
    let reply = json!({"id":"msg_spy","type":"assistant","agent":"build","model":whole["info"]["model"],"finish":"stop",
        "time":{"created":1,"completed":2},"content":[called]});
    other["messages"] = json!([reply]);
    assert_eq!(import(&other).await.0, StatusCode::OK);
    let spied = server.get("session/ses_other/message").await;
    assert!(!spied.to_string().contains(PIXEL));
    assert!(spied.to_string().contains("no longer stored"), "{spied}");

    let gone = server.send("DELETE", "session/ses_web", json!({})).await;
    assert_eq!(gone.0, StatusCode::NO_CONTENT);
    let mut broken = whole.clone();
    broken["messages"][0]["files"][0]["data"] = json!("%");
    let (status, error) = import(&broken).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let reason = error["message"].as_str().unwrap();
    assert!(reason.ends_with("/messages/0/files/0/data"), "{reason}");
    assert_eq!(
        server.send("GET", "session/ses_web", json!({})).await.0,
        StatusCode::NOT_FOUND
    );

    assert_eq!(import(&whole).await.0, StatusCode::OK);
    assert_eq!(
        server.get("session/ses_web/message?order=asc").await,
        before
    );
    let info = server.get("session/ses_web").await;
    for name in ["title", "model", "cost", "tokens", "location", "projectID"] {
        assert_eq!(info[name], whole["info"][name], "{name}");
    }
    server.prompt("ses_web", "and now").await;
    server.settle("ses_web").await;
    let told = fixture.log.lock().unwrap().last().unwrap().to_string();
    assert!(
        told.contains("private words") && told.contains("a note"),
        "{told}"
    );
}

#[tokio::test]
async fn conversations_and_projects_write_to_each_other() {
    let mut fixture = scripted_project().await;
    let folders = ["one", "two"].map(|name| {
        let folder = fixture.project.join(name);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), name).unwrap();
        for arguments in [&["init", "-q"][..], &["add", "."], &["commit", "-qm", name]] {
            git(&folder, arguments);
        }
        folder
    });
    let settings = fixture.home.join("settings");
    std::fs::create_dir(&settings).unwrap();
    let options = json!({"snapshot":false,"permissions":[{"action":"shell","resource":"*","effect":"allow"}],
        "agents":{"build":{"permissions":[{"action":"execute","resource":"*","effect":"deny"}]}}});
    std::fs::write(settings.join("opencode.json"), options.to_string()).unwrap();
    fixture.config["interactive"]["config"] = json!({"directory":settings});
    fixture.config["interactive"]["open"] = json!(true);
    let server = Server::open(&fixture.home, &fixture.config);
    let open = async |sid: &str, folder: &Path| {
        let body = json!({"id":sid,"title":sid,"location":{"directory":folder}});
        assert!(server.post("session", body).await.status().is_success());
    };
    for (sid, folder) in [("ses_a", 0), ("ses_b", 0), ("ses_c", 0), ("ses_far", 1)] {
        open(sid, &folders[folder]).await;
    }
    let archived = json!({"archived":true});
    server
        .send("PATCH", "session/ses_c", archived.clone())
        .await;
    let ask = async |sid: &str, text: &str| {
        let reply = server
            .post(&format!("session/{sid}/prompt"), json!({"text":text}))
            .await;
        assert_eq!(reply.status(), StatusCode::OK);
    };
    let results = |messages: &Value| {
        let calls = messages.as_array().unwrap().iter();
        let calls = calls.filter(|message| message["type"] == "assistant");
        let calls = calls.flat_map(|message| message["content"].as_array().unwrap());
        let calls = calls.filter(|part| part["type"] == "tool");
        let states = calls.map(|part| {
            let state = &part["state"];
            let error = state["error"]["message"].as_str();
            error
                .or(state["content"][0]["text"].as_str())
                .unwrap()
                .to_owned()
        });
        states.collect::<Vec<_>>()
    };
    let from = |messages: &Value, kind: &str| {
        let own = messages.as_array().unwrap().iter();
        let own = own.filter(|message| message["metadata"]["projectMessage"]["kind"] == kind);
        own.cloned().collect::<Vec<_>>()
    };

    // No conversation is made for a message: the project needs one that receives them.
    let two = json!({"project":"two","text":"x"});
    fixture.run(vec![("opencode_project_message", two)]);
    ask("ses_a", "try the other project").await;
    let allowed = server.asked("ses_a").await;
    assert_eq!(allowed["action"], "project_message");
    server.decide("ses_a", "once").await;
    let told = results(&server.settle("ses_a").await);
    assert!(told[0].starts_with("two has no Messages conversation, and none is created."));
    let body = json!({"id":"ses_inbox","title":"Messages","location":{"directory":folders[1]},
        "metadata":{"projectInbox":true}});
    assert!(server.post("session", body).await.status().is_success());

    // The user approves the first message to a project. The answer comes back once.
    let letter = json!({"project":"TWO","text":" how is it? "});
    fixture.run(vec![
        ("opencode_project_list", json!({})),
        (
            "opencode_project_message",
            json!({"project":"none","text":"x"}),
        ),
        ("opencode_project_message", letter.clone()),
        // The recipient may answer before the sender retries.
        ("sender:opencode_project_message", letter.clone()),
    ]);
    ask("ses_a", "ask the other project").await;
    let request = server.asked("ses_a").await;
    assert_eq!(request["action"], "project_message");
    assert_eq!(request["resources"], json!([folders[1]]));
    assert_eq!(request["metadata"]["input"]["message"], "how is it?");
    fixture.run(vec![]);
    server.decide("ses_a", "always").await;
    let messages = server.settle("ses_a").await;
    let told = results(&messages).split_off(1);
    assert!(told[0].contains("\"name\":\"two\"") && !told[0].contains("\"name\":\"one\""));
    assert_eq!(
        told[1],
        "No other project is named \"none\". Check opencode.project.list."
    );
    let sent = serde_json::from_str::<Value>(&told[2]).unwrap();
    let duplicate = serde_json::from_str::<Value>(&told[3]).unwrap();
    assert_eq!(duplicate["duplicate"], true);
    assert_eq!(sent["messageID"], duplicate["messageID"]);
    assert!(matches!(
        sent["status"].as_str(),
        Some("queued" | "delivered")
    ));
    let inbox = sent["sessionID"].as_str().unwrap();
    let there = server.settle(inbox).await;
    let received = from(&there, "request");
    assert_eq!(received.len(), 1);
    assert_eq!(received[0]["text"], "[one] how is it?");
    let info = server.get(&format!("session/{inbox}")).await;
    assert_eq!(info["title"], "Messages");
    assert_eq!(info["metadata"], json!({"projectInbox":true}));
    let log = fixture.log.lock().unwrap().clone();
    let shown = |text: &str| {
        log.iter()
            .any(|body| body["messages"].to_string().contains(text))
    };
    assert!(shown(
        "[Message from project \\\"one\\\", sent by its agent."
    ));

    fixture.run(vec![
        (
            "opencode_project_message",
            json!({"project":"one","text":"x"}),
        ),
        ("opencode_project_reply", json!({"text":"fine"})),
    ]);
    ask(inbox, "answer it").await;
    server.settle(inbox).await;
    server.settle("ses_a").await;
    fixture.run(vec![("opencode_project_reply", json!({"text":"again"}))]);
    ask(inbox, "answer it again").await;
    let told = results(&server.settle(inbox).await);
    assert_eq!(
        told,
        [
            "This conversation only answers other projects. Use opencode.project.reply.",
            "{\"sent\":true}",
            "This message was already answered."
        ]
    );
    let messages = server.settle("ses_a").await;
    let answers = from(&messages, "reply");
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0]["text"], "[two] fine");

    // Not asked again, and it goes to the same conversation.
    fixture.run(vec![("opencode_project_message", letter)]);
    ask("ses_a", "once more").await;
    server.settle("ses_a").await;
    let there = server.settle(inbox).await;
    assert_eq!(from(&there, "request").len(), 2);

    // A conversation only reaches those in use in its folder.
    let write = |sid: &str| {
        (
            "opencode_session_prompt",
            json!({"sessionID":sid,"text":"hello"}),
        )
    };
    fixture.run(vec![
        write("ses_a"),
        write("ses_c"),
        write("ses_none"),
        ("opencode_session_create", json!({"directory":"/"})),
        ("opencode_session_create", json!({"agent":"explore"})),
        ("opencode_session_receipt", json!({"messageID":"msg_none"})),
        ("opencode_session_rename", json!({"title":" Told "})),
        (
            "opencode_session_rename",
            json!({"title":"x","sessionID":"ses_b"}),
        ),
        ("opencode_models", json!({"query":"claude"})),
        ("opencode_session_prompt", json!({"text":""})),
    ]);
    let before = server.settle("ses_a").await;
    let before = results(&before).len();
    ask("ses_a", "write").await;
    server.settle("ses_a").await;
    // They share the script, so what wakes another one comes last.
    fixture.run(vec![write("ses_b")]);
    ask("ses_a", "write there").await;
    server.settle("ses_a").await;
    server.settle("ses_b").await;
    fixture.run(vec![(
        "opencode_session_create",
        json!({"title":"Beside","prompt":"work"}),
    )]);
    ask("ses_a", "make one").await;
    let mut told = results(&server.settle("ses_a").await).split_off(before);
    let outside = "Choose another active session in this project folder.";
    let own = "This is the conversation the user is already in.";
    let archived = "This conversation is archived. Ask the user to restore it or choose another.";
    assert_eq!(told[..2], [own, archived]);
    told.insert(2, String::new());
    assert_eq!(told[3], "Unable to prompt session ses_none");
    let receipt = serde_json::from_str::<Value>(&told[11]).unwrap();
    assert_ne!(receipt["status"], "unconfirmed");
    assert_eq!(
        told[4],
        "Create a session in the current active project folder."
    );
    assert_eq!(told[5], "Agent explore can't run a session.");
    let made = serde_json::from_str::<Value>(&told[12]).unwrap();
    assert!(told[6].contains("\"unconfirmed\""));
    assert_eq!(server.get("session/ses_a").await["title"], "Told");
    assert_eq!(
        told[8],
        "Only the current session can be renamed by its agent."
    );
    assert!(
        told[9].contains("\"id\":\"anthropic/claude-test\""),
        "{}",
        told[9]
    );
    assert!(told[10].contains(
        "- sessionID: Missing key\n- text: Expected a value with a length of at least 1"
    ));
    let made = server.settle(made["sessionID"].as_str().unwrap()).await;
    assert_eq!(made[0]["text"], "work");
    assert_eq!(made[0]["metadata"]["sessionOrigin"]["sessionID"], "ses_a");
    assert!(made[0]["metadata"]["sessionOrigin"]["note"].is_null());
    let there = server.settle("ses_b").await;
    assert_eq!(there[0]["text"], "hello");
    assert_eq!(there[0]["metadata"]["sessionOrigin"]["note"], true);
    let log = fixture.log.lock().unwrap().clone();
    let last = log.last().unwrap().to_string();
    assert!(log.iter().any(|body| {
        body["messages"]
            .to_string()
            .contains("[Agent note from ses_a.")
    }));
    assert!(
        log.iter().any(|body| {
            let told = body["messages"].to_string();
            told.contains("Recent outgoing receipts: [{") && told.contains("\\\"delivered\\\"")
        }),
        "{last}"
    );

    // Stopping one stops its commands. The one that asks and those above it go on.
    fixture.run(vec![("shell", json!({"command":"sleep 30"}))]);
    ask("ses_b", "wait").await;
    while !server
        .get("experimental/job?sessionID=ses_b")
        .await
        .is_array()
        || server.get("session/active").await["ses_b"].is_null()
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    while !fixture.script.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    fixture.run(vec![
        ("opencode_session_team", json!({})),
        ("opencode_session_interrupt", json!({"sessionID":"ses_a"})),
        ("opencode_session_interrupt", json!({"sessionID":"ses_b"})),
        ("opencode_session_team", json!({})),
    ]);
    let before = results(&server.settle("ses_a").await).len();
    ask("ses_a", "stop it").await;
    let told = results(&server.settle("ses_a").await).split_off(before);
    assert!(told[0].contains("\"sessionID\":\"ses_b\""), "{told:?}");
    assert_eq!(told[1], outside);
    assert_eq!(told[2], "Interrupted session ses_b.");
    assert_eq!(told[3], "{\"next\":null,\"sessions\":[]}");
    let there = server.settle("ses_b").await;
    let last = there.as_array().unwrap().last().unwrap();
    assert_eq!(last["outcome"], "interrupted", "{there}");

    // One with fewer rights stays among those of its folder.
    let rules = json!({"permissions":[{"action":"shell","resource":"*","effect":"deny"}]});
    server.send("PATCH", "session/ses_b", rules.clone()).await;
    fixture.run(vec![
        (
            "opencode_project_message",
            json!({"project":"two","text":"x"}),
        ),
        ("opencode_session_create", json!({"title":"Less"})),
    ]);
    let before = results(&there).len();
    ask("ses_b", "try").await;
    let told = results(&server.settle("ses_b").await).split_off(before);
    assert_eq!(
        told[0],
        "A conversation with restricted permissions can't contact other projects."
    );
    let made = serde_json::from_str::<Value>(&told[1]).unwrap();
    let made = server
        .get(&format!("session/{}", made["sessionID"].as_str().unwrap()))
        .await;
    assert_eq!(made["permissions"], rules["permissions"]);
}

#[tokio::test]
async fn the_user_has_a_task_handed_to_a_conversation_of_another_project() {
    let mut fixture = scripted_project().await;
    let folders = ["one", "two"].map(|name| {
        let folder = fixture.project.join(name);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), name).unwrap();
        for arguments in [&["init", "-q"][..], &["add", "."], &["commit", "-qm", name]] {
            git(&folder, arguments);
        }
        folder
    });
    let settings = fixture.home.join("settings");
    std::fs::create_dir(&settings).unwrap();
    let options = json!({"snapshot":false,"permissions":[{"action":"shell","resource":"*","effect":"allow"}],
        "agents":{"build":{"permissions":[{"action":"execute","resource":"*","effect":"deny"}]}}});
    std::fs::write(settings.join("opencode.json"), options.to_string()).unwrap();
    fixture.config["interactive"]["config"] = json!({"directory":settings});
    fixture.config["interactive"]["open"] = json!(true);
    let server = Server::open(&fixture.home, &fixture.config);
    for (sid, title, folder) in [("ses_from", "Here", 0), ("ses_to", "Écran d’accueil", 1)] {
        let body = json!({"id":sid,"title":title,"location":{"directory":folders[folder]}});
        assert!(server.post("session", body).await.status().is_success());
    }
    let count = server.get("session").await.as_array().unwrap().len();
    let results = |messages: &Value| {
        let parts = messages.as_array().unwrap().iter();
        let parts = parts.filter(|own| own["type"] == "assistant");
        let parts = parts.flat_map(|own| own["content"].as_array().unwrap());
        let parts = parts.filter(|part| part["type"] == "tool");
        let parts = parts.map(|part| {
            let error = part["state"]["error"]["message"].as_str();
            let text = error.or(part["state"]["content"][0]["text"].as_str());
            text.unwrap().to_owned()
        });
        parts.collect::<Vec<_>>()
    };
    let write = || {
        (
            "opencode_session_prompt",
            json!({"sessionID":"ses_to","text":"fix the button","queue":false}),
        )
    };

    // It is busy with something else.
    fixture.run(vec![(
        "shell",
        json!({"command":"until [ -e go ]; do sleep 0.05; done"}),
    )]);
    server.prompt("ses_to", "wait").await;
    while !fixture.script.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    fixture.run(vec![
        ("opencode_session_find", json!({"query":"écran"})),
        write(),
        write(),
    ]);
    server.prompt("ses_from", "have the other one fix it").await;
    let request = server.asked("ses_from").await;
    assert_eq!(request["action"], "project_message");
    assert_eq!(request["resources"], json!([folders[1]]));
    assert_eq!(request["metadata"]["input"]["message"], "fix the button");
    server.decide("ses_from", "always").await;
    let told = results(&server.settle("ses_from").await);
    let read = |text: &str| serde_json::from_str::<Value>(text).unwrap();
    let found = read(&told[0]);
    assert_eq!(found["sessions"].as_array().unwrap().len(), 1, "{found}");
    assert_eq!(found["sessions"][0]["sessionID"], "ses_to");
    assert_eq!(found["sessions"][0]["project"], "two");
    assert_eq!(found["sessions"][0]["busy"], true);
    let (sent, again) = (read(&told[1]), read(&told[2]));
    assert_eq!(
        (&sent["status"], &sent["progress"]),
        (&json!("queued"), &json!("queued"))
    );
    assert_eq!(again["duplicate"], true);
    assert_eq!(again["messageID"], sent["messageID"]);

    // It takes the task once free, answers once, and nobody made a conversation.
    fixture.run(vec![
        ("say", json!("The first work is over.")),
        // What another agent wrote is no request of the user.
        ("opencode_session_find", json!({"query":"here"})),
        (
            "opencode_session_prompt",
            json!({"sessionID":"ses_from","text":"now you"}),
        ),
        ("opencode_project_reply", json!({"text":"fixed"})),
    ]);
    std::fs::write(folders[1].join("go"), "").unwrap();
    let there = server.settle("ses_to").await;
    server.settle("ses_from").await;
    let only = "Only the user can have this conversation reach another project.";
    assert_eq!(results(&there)[1..], [only, only, "{\"sent\":true}"]);
    let tasks = there.as_array().unwrap().iter();
    let tasks = tasks.filter(|own| own["metadata"]["projectMessage"]["kind"] == "task");
    let tasks = tasks.collect::<Vec<_>>();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["text"], "[one] fix the button");
    let log = fixture.log.lock().unwrap().clone();
    let shown = |text: &str| {
        log.iter()
            .any(|body| body["messages"].to_string().contains(text))
    };
    assert!(shown("[Task from project \\\"one\\\": its user had"));
    assert!(shown("[Reply from project \\\"two\\\"."));
    let now = server.get("session").await.as_array().unwrap().len();
    assert_eq!(now, count);

    let status = || {
        let id = sent["messageID"].clone();
        ("opencode_session_receipt", json!({"messageID":id}))
    };
    fixture.run(vec![status()]);
    server.prompt("ses_from", "how far is it?").await;
    let told = results(&server.settle("ses_from").await);
    let last = read(told.last().unwrap());
    assert_eq!(last["progress"], "finished", "{last}");
    assert_eq!(last["outcome"], "succeeded");
}

#[path = "../../../../../desktop/crates/opencode-kit/src/message_link.rs"]
mod message_link;

#[tokio::test]
async fn history_between_personal_chats_needs_approval_each_time() {
    let mut fixture = scripted_project().await;
    let settings = fixture.home.join("access");
    std::fs::create_dir(&settings).unwrap();
    fixture.config["foldersDir"] = json!(fixture.home);
    fixture.config["interactive"]["open"] = json!(true);
    fixture.config["interactive"]["control"] = json!({"folder":settings,"internal":true});
    let server = Server::open(&fixture.home, &fixture.config);
    let source = fixture
        .home
        .join("scratch/12345678-0000-4000-8000-000000000001");
    let reader = fixture
        .home
        .join("scratch-code/12345678-0000-4000-8000-000000000002");
    for (id, folder) in [("ses_source", &source), ("ses_reader", &reader)] {
        std::fs::create_dir_all(folder).unwrap();
        let body = json!({"id":id,"location":{"directory":folder}});
        assert!(server.post("session", body).await.status().is_success());
    }
    server.prompt("ses_source", "amber lighthouse").await;
    let before = server.settle("ses_source").await;
    drop(server);
    let server = Server::open(&fixture.home, &fixture.config);
    let code = format!(
        "return await tools.opencode.session.messages({{sessionID:'ses_source',project:{}}})",
        json!(source)
    );
    let mut previous = 0;
    for _ in 0..2 {
        fixture.run(vec![("execute", json!({"code":code}))]);
        server.prompt("ses_reader", "Read the selected chat").await;
        let approval = tokio::select! {
            request = server.answer("ses_reader", json!({"decision":"once"})) => request,
            log = server.settle("ses_reader") => panic!("expected a history permission: {log}"),
        };
        assert_eq!(approval["action"], "history_external");
        let log = server.settle("ses_reader").await;
        let messages = log.as_array().unwrap();
        assert!(
            messages[previous..]
                .iter()
                .any(|message| message.to_string().contains("amber lighthouse")),
            "{log}"
        );
        previous = messages.len();
    }
    let mid = before[0]["id"].as_str().unwrap();
    let code = format!(
        "return await tools.opencode.session.messages({{sessionID:'ses_source',messageID:'{mid}',neighbors:0}})"
    );
    fixture.run(vec![("execute", json!({"code":code}))]);
    server
        .prompt(
            "ses_reader",
            &format!("Read @session:ses_source?message={mid}"),
        )
        .await;
    let approval = tokio::select! {
        request = server.answer("ses_reader", json!({"decision":"once"})) => request,
        log = server.settle("ses_reader") => panic!("expected a history permission: {log}"),
    };
    assert_eq!(approval["action"], "history_external");
    let log = server.settle("ses_reader").await;
    assert!(
        log.as_array().unwrap()[previous..]
            .iter()
            .any(|message| message.to_string().contains("amber lighthouse"))
    );
    assert_eq!(server.settle("ses_source").await, before);
}

#[tokio::test]
async fn history_read_is_on_demand_and_never_activates_the_source() {
    let mut fixture = scripted_project().await;
    let folder = fixture.home.join("access");
    std::fs::create_dir_all(&folder).unwrap();
    fixture.config["interactive"]["control"] = json!({"folder":folder,"internal":true});
    fixture.config["interactive"]["permissions"] =
        json!([{"action":"session_history","resource":"*","effect":"allow"}]);
    let server = Server::open(&fixture.home, &fixture.config);
    server
        .prompt("ses_source", "Analyse du logiciel : studio de dessin")
        .await;
    let before = server.settle("ses_source").await;
    let metadata = server.get("session/ses_source").await;
    fixture.run(vec![("execute",json!({"code":r#"
        const api=tools.opencode.session;
        const list=await api.conversations({otherOnly:true});
        const found=await api.history({query:'autre logiciel étudié',otherOnly:true});
        const hit=found.matches[0];
        const page=await api.messages({sessionID:list.sessions[0].sessionID,messageID:hit.messageID,neighbors:0});
        return {source:hit.sessionID,body:page.matches[0].snippet,link:hit.link};
    "#}))]);
    server
        .prompt(
            "ses_lookup",
            "Retrieve the earlier study from the other chat",
        )
        .await;
    let log = server.settle("ses_lookup").await;
    let response = log
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|m| m["content"].as_array().into_iter().flatten())
        .find(|part| part["type"] == "tool")
        .unwrap();
    let state = &response["state"];
    assert_eq!(state["status"], "completed", "{state}");
    let answer: Value =
        serde_json::from_str(state["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(answer["source"], "ses_source");
    assert_eq!(answer["body"], "Analyse du logiciel : studio de dessin");
    assert!(
        answer["link"]
            .as_str()
            .unwrap()
            .contains("ses_source?message=msg")
    );
    assert_eq!(server.settle("ses_source").await, before);
    assert_eq!(server.get("session/ses_source").await, metadata);
}

#[tokio::test]
async fn history_link_tracks_the_matching_message_across_reload() {
    use message_link::{Destination, Landing, locate};
    let mut fixture = scripted_project().await;
    let folder = fixture.home.join("access");
    std::fs::create_dir_all(&folder).unwrap();
    fixture.config["interactive"]["control"] = json!({"folder":folder,"internal":true});
    fixture.config["interactive"]["permissions"] =
        json!([{"action":"session_history","resource":"*","effect":"ask"}]);
    let server = Server::open(&fixture.home, &fixture.config);
    for line in ["First message", "Distinct amber needle", "Last message"] {
        server.prompt("ses_source", line).await;
        server.settle("ses_source").await;
    }
    fixture.run(vec![(
        "execute",
        json!({"code":"return await tools.opencode.session.history({query:'amber needle'})"}),
    )]);
    server
        .prompt("ses_lookup", "Look up amber needle in the history")
        .await;
    let approval = tokio::select! {
        request = server.answer("ses_lookup", json!({"decision":"once"})) => request,
        log = server.settle("ses_lookup") => panic!("expected a history permission: {log}"),
    };
    assert_eq!(approval["action"], "session_history");
    let log = server.settle("ses_lookup").await;
    let result = log
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|m| m["content"].as_array().into_iter().flatten())
        .find(|part| part["type"] == "tool")
        .unwrap();
    assert_eq!(result["state"]["status"], "completed", "{result}");
    let found: Value =
        serde_json::from_str(result["state"]["content"][0]["text"].as_str().unwrap())
            .unwrap_or_else(|error| panic!("{error}: {result}"));
    assert_eq!(found["matches"].as_array().unwrap().len(), 1);
    let hit = &found["matches"][0];
    let url = hit["link"].as_str().unwrap();
    let schemes = ["soflution-opencode-live"];
    let dest = Destination::parse(url, &schemes).unwrap();
    assert_eq!(dest.session, "ses_source");
    let copied = message_link::address(&dest.session, dest.message.as_deref());
    assert_eq!(
        Destination::parse(&copied, message_link::SCHEMES).unwrap(),
        dest
    );
    assert_eq!(
        message_link::id_length("job_123-4.v2."),
        "job_123-4.v2".len()
    );
    let token = "@session:ses_a_b?message=msg_job_1.";
    let (session_end, end) = message_link::reference_ends(token, 9);
    assert_eq!(&token[9..session_end], "ses_a_b");
    assert_eq!(&token[session_end..end], "?message=msg_job_1");
    assert_eq!(dest.message.as_deref(), hit["messageID"].as_str());
    assert_eq!(
        dest,
        Destination::from_ids("ses_source", hit["messageID"].as_str().unwrap()).unwrap()
    );
    assert!(Destination::parse(&format!("{url}&message=msg_other"), &schemes).is_none());
    drop(server);
    let server = Server::open(&fixture.home, &fixture.config);
    let dest = Destination::parse(url, &schemes).unwrap();
    let messages = server
        .get(&format!("session/{}/message?order=asc", dest.session))
        .await;
    let rows = messages.as_array().unwrap();
    let target = dest.message.as_deref().unwrap();
    let ids = || rows.iter().map(|row| row["id"].as_str().unwrap());
    assert_eq!(
        locate(ids().rev().take(1), target, true),
        Landing::LoadOlder
    );
    let Landing::Row(index) = locate(ids(), target, false) else {
        panic!("the link missed its message")
    };
    assert!(index > 0 && index + 1 < rows.len());
    assert_eq!(rows[index]["text"], "Distinct amber needle");
    assert_eq!(
        locate(ids().filter(|id| *id != target), target, false),
        Landing::Missing
    );
}

#[tokio::test]
async fn decisions_of_the_user_are_told_to_the_other_conversations_of_the_folder() {
    let mut fixture = scripted_project().await;
    let folder = fixture.home.join("access");
    std::fs::create_dir_all(&folder).unwrap();
    fixture.config["interactive"]["control"] = json!({"folder":folder,"internal":true});
    let server = Server::open(&fixture.home, &fixture.config);
    let told = async |sid: &str, text: &str| {
        server.prompt(sid, text).await;
        server.settle(sid).await;
        let log = fixture.log.lock().unwrap();
        log.last().unwrap()["messages"].clone()
    };
    let decision = "Décision : garder SQLite pour le cache.";
    let first = told("ses_decides", decision).await;
    assert!(!first.to_string().contains("project context"), "{first}");
    let kept = server.settle("ses_decides").await;
    let mark = kept[0]["metadata"]["arcDecision"].as_str().unwrap();
    assert_eq!(mark.len(), 64);
    told("ses_decides", "Décision : on verra si le test passe.").await;

    // Told before the prompt, for this answer only.
    let other = told("ses_other", "Continue").await;
    let context = other[0]["content"][0]["text"].as_str().unwrap();
    assert!(context.starts_with("ArcCode project context (reference only)."));
    assert!(context.contains(decision) && !context.contains("on verra"));
    assert_eq!(other[1]["content"][0]["text"], "Continue");
    let kept = server.settle("ses_other").await;
    assert_eq!(kept[0]["text"], "Continue");
    let next = told("ses_other", "And now").await.to_string();
    assert_eq!(next.matches("project context").count(), 1);

    // A conversation at work is named, once, and does not change what was already said.
    fixture.run(vec![("shell", json!({"command":"sleep 30"}))]);
    server.prompt("ses_decides", "wait").await;
    server.asked("ses_decides").await;
    fixture.run(vec![("read", json!({"path":"missing"}))]);
    let beside = told("ses_third", "Go").await;
    assert!(beside.to_string().contains("ses_decides"), "{beside}");
    let log = fixture.log.lock().unwrap().clone();
    let [before, after] = &log[log.len() - 2..] else {
        unreachable!()
    };
    assert_eq!(before["system"], after["system"]);
    assert_eq!(
        before["messages"][0]["content"][0]["text"],
        after["messages"][0]["content"][0]["text"]
    );
    server
        .post("session/ses_decides/interrupt", json!({}))
        .await;
    server.settle("ses_decides").await;

    // The user can turn it off for a folder.
    let key =
        <sha2::Sha256 as sha2::Digest>::digest(fixture.project.as_os_str().as_encoded_bytes());
    let own = folder.join("folders").join(format!("{key:x}"));
    std::fs::create_dir_all(&own).unwrap();
    let off = json!({"items":[],"rules":[],"instructions":"","memory":false,"preferences":""});
    std::fs::write(own.join("settings.json"), off.to_string()).unwrap();
    let quiet = told("ses_fourth", decision).await.to_string();
    assert!(!quiet.contains("project context"), "{quiet}");
    let kept = server.settle("ses_fourth").await;
    assert!(kept[0]["metadata"].is_null());
}

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

/// OpenCode with models that cost nothing, one that does, and what they make.
async fn makers() -> (u16, Log, Arc<AtomicBool>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}/v1");
    let model = |id: &str, kind: &str, sdk: &str, price: u32| {
        json!({"id":id,"type":kind,"name":id,"release_date":"2026-09-15","modalities":{"input":["text"],"output":[kind]},
            "capabilities":{"tools":{"supported":false}},"limit":{"context":0,"output":0},
            "cost":{"text":{"input":{"price":0},"output":{"price":0}},"image":{"output":{"price":price}}},
            "api":{"main":{"base_url":base,"sdk":{"opencodeai":format!("@opencode/ai/providers/{sdk}")}}}})
    };
    let catalog = json!({"opencode":{"id":"opencode","name":"OpenCode","env":["OPENCODE_API_KEY"],"models":{
        "sorter":model("sorter","decision","opencode/decisions",0),
        "painter":model("painter","image","openai-compatible/images",0),
        "camera":model("camera","video","openrouter/videos",0)}},
        "other":{"id":"other","name":"Other","env":["OTHER_API_KEY"],"models":{
        "gold":model("gold","image","openai-compatible/images",9)}}});
    let log = Log::default();
    let ready = Arc::new(AtomicBool::new(false));
    let (seen, done) = (log.clone(), ready.clone());
    let answer = move |uri: Uri, headers: HeaderMap, body: String| {
        let (seen, done, catalog, base) =
            (seen.clone(), done.clone(), catalog.clone(), base.clone());
        async move {
            let path = uri.path().to_owned();
            if path.ends_with("api.json") {
                return Json(catalog).into_response();
            }
            let body = serde_json::from_str::<Value>(&body).unwrap_or_default();
            let key = headers
                .get("authorization")
                .map(|own| own.to_str().unwrap().to_owned());
            seen.lock()
                .unwrap()
                .push(json!({"path":path,"key":key,"body":body}));
            if body.to_string().contains("refuse") {
                let error = json!({"error":{"message":"public does not take this size"}});
                return (StatusCode::BAD_REQUEST, Json(error)).into_response();
            }
            if body.to_string().contains("forever") {
                std::future::pending::<()>().await;
            }
            match path.as_str() {
                "/v1/systemone" => Json(json!({"model":"sorter","answers":{"bug":{"type":"noul","noul":0.9}}})).into_response(),
                "/v1/images/generations" => Json(json!({"created":1,"data":[{"b64_json":PNG}]})).into_response(),
                "/v1/videos" => Json(json!({"id":"film-1","status":"pending"})).into_response(),
                "/v1/videos/film-1" if done.load(Ordering::SeqCst) => {
                    Json(json!({"id":"film-1","status":"completed","unsigned_urls":[format!("{base}/film.mp4")]})).into_response()
                }
                "/v1/videos/film-1" => Json(json!({"id":"film-1","status":"in_progress"})).into_response(),
                "/v1/film.mp4" => ([(header::CONTENT_TYPE, "video/mp4")], "the film").into_response(),
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    };
    let app = Router::new().fallback(answer);
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (port, log, ready, task)
}

#[tokio::test]
async fn images_and_videos_are_made_beside_the_conversation() {
    let mut fixture = scripted_project().await;
    let (port, log, ready, task) = makers().await;
    let settings = fixture.home.join("settings");
    std::fs::create_dir(&settings).unwrap();
    let options = |more: Value| {
        let options = json!({"snapshot":false,"permissions":[
            {"action":"*","resource":"*","effect":"allow"},{"action":"execute","resource":"*","effect":"deny"},
            {"action":"edit","resource":"secret/*","effect":"deny"}],"experimental":more});
        std::fs::write(settings.join("opencode.json"), options.to_string()).unwrap();
    };
    options(json!({}));
    fixture.config["catalog"] = json!({"port":port});
    fixture.config["interactive"]["config"] = json!({"directory":settings});
    let server = Server::open(&fixture.home, &fixture.config);
    // Nothing is offered without an account, not even what costs nothing.
    let types = "model?types=image&types=video&types=decision";
    let mut found = Value::Null;
    let path = "integration/opencode/connect/key";
    for _ in 0..500 {
        let known = server.get("integration").await.to_string();
        if known.contains("\"opencode\"") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(server.get(types).await, json!([]));
    let (status, said) = server.send("POST", path, json!({"key":"public"})).await;
    assert!(status.is_success(), "{said}");
    for _ in 0..500 {
        found = server.get(types).await;
        if found[0].is_object() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let names = |found: &Value| {
        let own = found.as_array().unwrap().iter();
        let mut own = own
            .map(|own| own["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        own.sort();
        own
    };
    assert_eq!(names(&found), ["camera", "painter", "sorter"]);
    let providers = server.get("provider").await.to_string();
    assert!(providers.contains("\"OpenCode\""), "{providers}");

    let question = json!({"type":"predicate","name":"bug","instructions":"It is a bug."});
    fixture.run(vec![
        (
            "classify",
            json!({"input":"It crashes","questions":[question]}),
        ),
        (
            "generate_image",
            json!({"prompt":"a cat","path":"art/cat.jpg","aspect":"1:1"}),
        ),
        (
            "generate_image",
            json!({"prompt":"a cat","path":"secret/cat.png"}),
        ),
        (
            "generate_image",
            json!({"prompt":"a cat","model":"other/gold"}),
        ),
        ("generate_video", json!({"prompt":"refuse"})),
        (
            "generate_video",
            json!({"prompt":"a film","path":"film.mp4"}),
        ),
        (
            "generate_image",
            json!({"prompt":"forever","path":"never.png"}),
        ),
    ]);
    server.prompt("ses_art", "make things").await;
    let told = async |server: &Server, text: &str| {
        for _ in 0..1500 {
            let messages = server.settle("ses_art").await;
            if messages.to_string().contains(text) {
                return messages;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{text}: {}", server.settle("ses_art").await);
    };
    let messages = told(&server, "Saved image").await;
    let calls = messages
        .as_array()
        .unwrap()
        .iter()
        .filter(|own| own["type"] == "assistant");
    let calls = calls.flat_map(|own| own["content"].as_array().unwrap());
    let calls = calls
        .filter(|part| part["type"] == "tool")
        .collect::<Vec<_>>();
    assert_eq!(calls[0]["state"]["content"][0]["text"], "bug: true 0.9");
    assert_eq!(calls[0]["state"]["metadata"]["model"], "opencode/sorter");
    let text = |at: usize| calls[at]["state"].to_string();
    assert!(text(1).contains("started in the background with opencode/painter"));
    assert_eq!(calls[2]["state"]["status"], "error", "{}", text(2));
    assert!(text(3).contains("is not an available image model"));
    // Why it was refused is told, without the key.
    assert!(
        text(4).contains("[key] does not take this size"),
        "{}",
        text(4)
    );
    assert!(text(5).contains("Video job"));
    let saved = std::fs::read(fixture.project.join("art/cat.png")).unwrap();
    assert!(saved.starts_with(b"\x89PNG"));
    assert!(!fixture.project.join("secret").exists());
    let jobs = async |server: &Server| {
        let jobs = server.get("experimental/job").await;
        let own = jobs.as_array().unwrap().iter();
        let mut own = own
            .map(|own| own["title"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        own.sort();
        own
    };
    assert_eq!(jobs(&server).await, ["a film", "forever"]);
    let sent = log.lock().unwrap().clone();
    assert!(sent.iter().all(|own| own["key"] == "Bearer public"));
    drop(server);

    // The next start still waits for the video. The image was lost with its request.
    ready.store(true, Ordering::SeqCst);
    let server = Server::open(&fixture.home, &fixture.config);
    let messages = told(&server, "Saved video").await.to_string();
    assert!(messages.contains("was cancelled because the server restarted"));
    let film = std::fs::read_to_string(fixture.project.join("film.mp4"));
    assert_eq!(film.unwrap(), "the film");
    assert!(jobs(&server).await.is_empty());
    let sent = log.lock().unwrap().clone();
    let films = sent.iter().filter(|own| own["body"]["prompt"] == "a film");
    assert_eq!(films.count(), 1);
    drop(server);

    // Nothing is told twice, and what is turned off is not offered.
    options(json!({"image_generate":false}));
    let server = Server::open(&fixture.home, &fixture.config);
    fixture.run(vec![("generate_image", json!({"prompt":"a cat"}))]);
    server.prompt("ses_off", "make an image").await;
    let messages = server.settle("ses_off").await;
    let state = &messages[1]["content"][0]["state"];
    assert_eq!(state["status"], "error", "{messages}");
    let messages = server.settle("ses_art").await.to_string();
    assert_eq!(messages.matches("Saved video").count(), 1);
    drop(server);
    task.abort();
}

#[tokio::test]
async fn calls_with_small_mistakes_run_and_the_others_say_what_was_expected() {
    let mut fixture = scripted_project().await;
    let settings = fixture.home.join("settings");
    std::fs::create_dir(&settings).unwrap();
    let options =
        json!({"snapshot":false,"permissions":[{"action":"*","resource":"*","effect":"allow"}]});
    std::fs::write(settings.join("opencode.json"), options.to_string()).unwrap();
    fixture.config["interactive"]["config"] = json!({"directory":settings});
    std::fs::create_dir(fixture.project.join("sub")).unwrap();
    std::fs::write(fixture.project.join("sub/a.txt"), "one\ntwo\nthree").unwrap();
    let server = Server::open(&fixture.home, &fixture.config);
    fixture.run(vec![
        (
            "bash",
            json!({"command":"pwd","cwd":"sub","timeout":"5000"}),
        ),
        ("read", json!("{\"path\":\"sub/a.txt\",\"limit\":\"1\"}")),
        ("read", json!({"limit":1})),
        ("opencode_models", json!({"limit":"500"})),
        ("opencode.models", json!({"type":"video"})),
        ("nothing", json!({})),
    ]);
    server.prompt("ses_slips", "go").await;
    let messages = server.settle("ses_slips").await;
    let calls = messages.as_array().unwrap().iter();
    let calls = calls.filter(|own| own["type"] == "assistant");
    let calls = calls.flat_map(|own| own["content"].as_array().unwrap());
    let calls = calls.filter(|part| part["type"] == "tool");
    let texts = calls.map(|part| {
        let content = part["state"]["content"].as_array().unwrap().iter();
        content
            .map(|own| own["text"].as_str().unwrap())
            .collect::<Vec<_>>()
            .join("\n")
    });
    let texts = texts.collect::<Vec<_>>();
    assert!(texts[0].contains("There is no \"bash\" tool, so this ran as \"shell\""));
    assert!(texts[0].contains("/sub\n"), "{}", texts[0]);
    assert!(
        texts[1].contains("1: one") && !texts[1].contains("two"),
        "{}",
        texts[1]
    );
    assert!(texts[2].starts_with("Invalid arguments for tool \"read\":\n- path: Missing key\n"));
    assert!(texts[3].contains("- limit: Expected a value between 1 and 100"));
    assert!(
        texts[3].contains("Expected input: { query?: string;"),
        "{}",
        texts[3]
    );
    assert!(
        texts[4].contains("as tools.opencode.models(input)"),
        "{}",
        texts[4]
    );
    assert!(texts[4].contains("\"total\":0"), "{}", texts[4]);
    assert!(texts[5].starts_with("No tool named \"nothing\""));
}

#[tokio::test]
async fn clients_can_look_beside_a_conversation_without_writing_in_it() {
    let fixture = scripted_project().await;
    let shell = |command: &str| ("shell", json!({"command":command}));
    let server = Server::open(&fixture.home, &fixture.config);
    fixture.run(vec![shell("printf %s \"$MARK\"")]);
    server.post("session", json!({"id":"ses_beside"})).await;

    // Commands get the variables of the terminal the client runs in, and no others.
    let own = json!({"variables":{"MARK":"mine","PATH":"/usr/bin:/bin"}});
    let (status, _) = server
        .send("PUT", "session/ses_beside/environment", own)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let wrong = json!({"variables":{"A=B":"x"}});
    let (status, _) = server
        .send("PUT", "session/ses_beside/environment", wrong)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = server
        .send(
            "PUT",
            "session/ses_none/environment",
            json!({"variables":{}}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    server.prompt("ses_beside", "go").await;
    server.decide("ses_beside", "once").await;
    let before = server.settle("ses_beside").await;
    assert_eq!(result(&before[1]), "mine");

    // A question beside it is answered from the conversation, and only its cost stays.
    let asked = fixture.log.lock().unwrap().len();
    let (status, body) = server
        .send(
            "POST",
            "session/ses_beside/generate",
            json!({"prompt":"what was printed?"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["data"]["text"].is_string() && body["data"]["tokens"]["input"].is_u64());
    let sent = fixture.log.lock().unwrap()[asked].clone();
    let text = sent.to_string();
    assert!(
        text.contains("what was printed?") && text.contains("printf"),
        "{text}"
    );
    assert!(!sent["tools"].as_array().unwrap().is_empty());
    assert_eq!(server.settle("ses_beside").await, before);
    let context = server.get("session/ses_beside/context").await;
    assert_eq!(context, before);

    // A notice is delivered once however often it is sent, and can wait for the next prompt.
    let notice =
        json!({"id":"msg_notice","text":"The build is green","description":"CI","resume":false});
    let first = server
        .send("POST", "session/ses_beside/synthetic", notice.clone())
        .await;
    assert_eq!(first.0, StatusCode::OK, "{}", first.1);
    assert_eq!(
        first,
        server
            .send("POST", "session/ses_beside/synthetic", notice.clone())
            .await
    );
    assert_eq!(server.reports_waiting("ses_beside").await, 1);
    server.post("session", json!({"id":"ses_else"})).await;
    let (status, _) = server
        .send("POST", "session/ses_else/synthetic", notice)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    server.prompt("ses_beside", "and now?").await;
    let after = server.settle("ses_beside").await;
    let told = after.as_array().unwrap().iter();
    assert_eq!(told.filter(|own| own["type"] == "synthetic").count(), 1);

    // All of it is counted.
    let stats = server
        .get("experimental/session/stats?tools=detail&timezone=Europe/Paris")
        .await;
    assert_eq!(
        (&stats["sessions"], &stats["prompts"]),
        (&json!(1), &json!(2)),
        "{stats}"
    );
    assert_eq!(stats["tools"]["usage"][0]["name"], "shell");
    assert_eq!(stats["tools"]["totals"]["succeeded"], 1);
    assert_eq!(
        (&stats["activeDays"], &stats["streak"]),
        (&json!(1), &json!(1))
    );
    let steps = stats["steps"].as_u64().unwrap();
    assert!(
        steps >= 3 && stats["models"][0]["steps"] == steps,
        "{stats}"
    );
    let spent = server.get("experimental/spent?days=1").await;
    assert_eq!(
        (&spent["hours"], &spent["total"]["conversations"]),
        (&json!(true), &json!(1)),
        "{spent}"
    );
    assert_eq!(spent["total"]["tokens"], stats["tokens"]);
    assert_eq!(spent["conversations"][0]["id"], "ses_beside");
    let hours = spent["buckets"].as_array().unwrap();
    assert_eq!(hours.len(), 24);
    let now = hours[22..]
        .iter()
        .filter_map(|own| own["makers"].as_object()?.values().next());
    let now = now.filter_map(|own| own["all"].as_u64()).sum::<u64>();
    assert_eq!(spent["total"]["all"], now);
    let own = &spent["projects"][0];
    assert_eq!(
        (&own["conversations"], &own["all"]),
        (&json!(1), &json!(now))
    );
    let week = server.get("experimental/spent?days=7&project=other").await;
    assert_eq!(
        (
            week["buckets"].as_array().unwrap().len(),
            &week["total"]["all"]
        ),
        (7, &json!(0))
    );
    assert_eq!(week["projects"][0]["id"], own["id"]);
    for wrong in ["timezone=Nowhere", "from=5&to=5", "tools=all"] {
        let path = format!("experimental/session/stats?{wrong}");
        let (status, _) = server.send("GET", &path, Value::Null).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong}");
    }
}

#[tokio::test]
async fn one_change_of_a_file_is_undone_brought_back_or_kept_for_the_next_commit() {
    let set = scripted_project().await;
    let (project, server) = (&set.project, Server::open(&set.home, &set.config));
    let write = |name: &str, text: &[u8]| std::fs::write(project.join(name), text).unwrap();
    let read = |name: &str| std::fs::read(project.join(name)).unwrap();
    git(project, &["init", "-q", "-b", "main"]);
    write("a.txt", b"one\ntwo\nthree\nfour\nfive\n");
    write("gone.txt", b"last\xff");
    git(project, &["add", "-A"]);
    git(project, &["commit", "-qm", "first"]);
    let edited = b"zero\none\n2\nthree\nfour\nsix";
    write("a.txt", edited);
    write("new.txt", b"new\n");
    std::fs::remove_file(project.join("gone.txt")).unwrap();

    let route = "experimental/vcs/change";
    let order = |action: &str, file: &str, block: Value| {
        server.send(
            "POST",
            route,
            json!({"action":action,"file":file,"block":block}),
        )
    };
    let kept = async || {
        let rows = server.get("vcs/diff?mode=working").await;
        let rows = rows.as_array().unwrap().clone().into_iter();
        rows.filter(|row| !row["kept"].is_null())
            .map(|row| json!([row["file"], row["kept"]]))
            .collect::<Vec<_>>()
    };
    assert_eq!(kept().await, Vec::<Value>::new());
    // The last change first, so that the others move its place.
    for block in [
        json!([5, 1, 6, 1]),
        json!([1, 0, 1, 1]),
        json!([2, 1, 3, 1]),
    ] {
        let (status, told) = order("keep", "a.txt", block).await;
        assert_eq!(status, StatusCode::OK, "{told}");
    }
    let all = json!(["a.txt", [[1, 0, 1, 1], [2, 1, 3, 1], [5, 1, 6, 1]]]);
    assert_eq!(kept().await, [all]);
    assert_eq!(read("a.txt"), edited);
    order("release", "a.txt", json!([1, 0, 1, 1])).await;
    let two = json!(["a.txt", [[2, 1, 3, 1], [5, 1, 6, 1]]]);
    assert_eq!(kept().await, std::slice::from_ref(&two));

    // Undone in the file and in the next commit, then brought back in both.
    let (status, told) = order("undo", "a.txt", json!([2, 1, 3, 1])).await;
    assert_eq!(status, StatusCode::OK, "{told}");
    assert_eq!(read("a.txt"), b"zero\none\ntwo\nthree\nfour\nsix");
    assert_eq!(kept().await, [json!(["a.txt", [[5, 1, 6, 1]]])]);
    let told = &told["data"];
    let again = json!({"action":"restore","file":"a.txt","patch":told["patch"],"state":told["state"],"kept":told["kept"]});
    let (status, _) = server.send("POST", route, again.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(read("a.txt"), edited);
    assert_eq!(kept().await, [two]);
    // Neither twice, nor for lines that are no longer there.
    let (status, _) = server.send("POST", route, again).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = order("undo", "a.txt", json!([2, 1, 2, 1])).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(read("a.txt"), edited);

    // Whole files, to the last byte.
    for (file, block) in [("gone.txt", [1, 1, 1, 0]), ("new.txt", [1, 0, 1, 1])] {
        let before = std::fs::read(project.join(file)).ok();
        let (status, told) = order("undo", file, json!(block)).await;
        assert_eq!(status, StatusCode::OK, "{file} {told}");
        let after = std::fs::read(project.join(file)).ok();
        let expected = (file == "gone.txt").then(|| b"last\xff".to_vec());
        assert_eq!(after, expected, "{file}");
        let told = &told["data"];
        let again = json!({"action":"restore","file":file,"patch":told["patch"],"state":told["state"],"kept":false});
        let (status, told) = server.send("POST", route, again).await;
        assert_eq!(status, StatusCode::OK, "{file} {told}");
        assert_eq!(std::fs::read(project.join(file)).ok(), before, "{file}");
        let (status, _) = order("keep", file, json!(block)).await;
        assert_eq!(status, StatusCode::OK, "{file}");
    }
    assert_eq!(kept().await.len(), 3);
    let (status, _) = order("undo", "../other", json!([1, 1, 1, 1])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_review_leaves_remarks_on_changed_lines_and_the_conversation_fixes_them() {
    let set = scripted_project().await;
    let (project, server) = (&set.project, Server::open(&set.home, &set.config));
    let route = "experimental/session/ses_main/review";
    git(project, &["init", "-q", "-b", "main"]);
    std::fs::write(project.join("a.txt"), "one\ntwo\n").unwrap();
    git(project, &["add", "-A"]);
    git(project, &["commit", "-qm", "first"]);
    server.prompt("ses_main", "please count").await;
    server.settle("ses_main").await;
    let state = async || server.send("GET", route, json!({})).await.1["data"].clone();
    assert!(state().await.is_null());
    let (status, _) = server.send("POST", route, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);

    std::fs::write(project.join("a.txt"), "one\n2\nthree\n").unwrap();
    let remark = |file: &str, line: u32| {
        let input = json!({"file":file,"line":line,"kind":"bug","text":format!("Wrong {line}")});
        ("remark", input)
    };
    set.log.lock().unwrap().clear();
    set.run(vec![
        remark("a.txt", 2),
        remark("b.txt", 1),
        remark("a.txt", 3),
    ]);
    let (status, started) = server.send("POST", route, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{started}");
    let child = started["data"]["session"].as_str().unwrap().to_owned();
    let messages = server.settle(&child).await;
    let given = messages[0]["text"].as_str().unwrap();
    assert!(given.contains("please count"), "{given}");
    assert!(
        given.contains("    1   one\n      - two\n    2 + 2\n    3 + three"),
        "{given}"
    );
    assert_eq!(result(&messages[1]), "Noted.");
    let refused = messages[2]["content"][0]["state"].to_string();
    assert!(refused.contains("b.txt is not a changed file"), "{refused}");
    // It has what it needs to look, and nothing to change files with.
    let offered = set.log.lock().unwrap()[0]["tools"].clone();
    let offered = offered.as_array().unwrap().iter();
    let mut names = offered
        .map(|own| own["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(names, ["glob", "grep", "read", "remark"]);

    let found = state().await;
    assert_eq!(
        (&found["running"], &found["outcome"]),
        (&json!(false), &json!("succeeded"))
    );
    let lines = found["remarks"].as_array().unwrap().iter();
    assert_eq!(
        lines.map(|own| own["line"].clone()).collect::<Vec<_>>(),
        [2, 3]
    );
    // The conversation was not told, and does not see the tool.
    let before = server.settle("ses_main").await;
    assert_eq!(before.as_array().unwrap().len(), 3);

    // A remark follows its line.
    std::fs::write(project.join("a.txt"), "zero\none\n2\nthree\n").unwrap();
    let moved = state().await["remarks"].clone();
    let moved = moved.as_array().unwrap().iter();
    assert_eq!(
        moved.map(|own| own["line"].clone()).collect::<Vec<_>>(),
        [3, 4]
    );

    let wish = json!({"id":found["remarks"][0]["id"]});
    let (status, _) = server
        .send("POST", &format!("{route}/fix"), wish.clone())
        .await;
    assert_eq!(status, StatusCode::OK);
    let messages = server.settle("ses_main").await;
    assert!(
        messages[3]["text"]
            .as_str()
            .unwrap()
            .ends_with("- `a.txt`, line 3 (bug): Wrong 2")
    );
    assert_eq!(
        messages[3]["metadata"]["comments"][0]["selection"]["startLine"],
        3
    );
    let sent = set.log.lock().unwrap().last().unwrap()["tools"].to_string();
    assert!(!sent.contains("remark"));
    let (status, _) = server.send("POST", &format!("{route}/fix"), wish).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let left = state().await["remarks"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, _) = server
        .send("DELETE", &format!("{route}/{left}"), json!({}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(state().await["remarks"], json!([]));
    server.send("DELETE", route, json!({})).await;
    assert!(state().await.is_null());
}

#[tokio::test]
async fn an_automation_asks_the_model_only_when_there_is_something_to_do() {
    let set = scripted_project().await;
    let (project, programs) = (&set.project, set.home.join(".local/bin"));
    std::fs::create_dir_all(&programs).unwrap();
    let program = programs.join("gh");
    std::fs::write(&program, "#!/bin/sh\ncat \"$0.json\"\n").unwrap();
    std::fs::set_permissions(
        &program,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let publish = |all: Value| std::fs::write(programs.join("gh.json"), all.to_string()).unwrap();
    git(project, &["init", "-q", "-b", "main"]);
    git(
        project,
        &["remote", "add", "origin", "https://github.com/me/it.git"],
    );
    let server = Server::open(&set.home, &set.config);
    server.prompt("ses_when", "hello").await;
    server.settle("ses_when").await;
    let open = json!({"permissions":[{"action":"*","resource":"*","effect":"allow"}]});
    server.send("PATCH", "session/ses_when", open).await;
    let base = "experimental/automation";
    let make = async |when: Value| {
        let action = json!({"type":"prompt","prompt":"Look at it.","when":when});
        let body = json!({"sessionID":"ses_when","name":"x","action":action,
            "trigger":{"type":"cron","cron":"0 9 * * mon"}});
        server.send("POST", base, body).await
    };
    let run = async |made: &Value| {
        let path = format!("{base}/{}/run", made["data"]["id"].as_str().unwrap());
        let (status, own) = server.send("POST", &path, json!(null)).await;
        assert!(status.is_success(), "{own}");
        own["data"].clone()
    };
    let sent = async || {
        let messages = server.settle("ses_when").await;
        let all = messages.as_array().unwrap().iter();
        let all = all.filter_map(|own| own["text"].as_str());
        let all = all.filter(|text| text.starts_with("Look at it."));
        all.map(str::to_owned).collect::<Vec<_>>()
    };

    // The exit code of a command tells.
    let (_, made) = make(json!({"command":"cat todo 2>/dev/null"})).await;
    let own = run(&made).await;
    assert_eq!(own["lastOutcome"], "skipped", "{own}");
    assert_eq!(
        (&own["lastOutput"], &own["runCount"]),
        (&json!("Nothing to do"), &json!(0))
    );
    assert!(sent().await.is_empty());
    std::fs::write(project.join("todo"), "two bugs\n").unwrap();
    let own = run(&made).await;
    assert_eq!(
        (&own["lastOutcome"], &own["runCount"]),
        (&json!("fired"), &json!(1))
    );
    let told = sent().await;
    assert_eq!(told.len(), 1);
    assert!(
        told[0].contains("What the check found:\n\ntwo bugs"),
        "{told:?}"
    );
    let (_, made) = make(json!({"command":"exit 3"})).await;
    let own = run(&made).await;
    assert_eq!(own["lastOutcome"], "failed");
    assert!(own["lastOutput"].as_str().unwrap().contains("Exit code: 3"));

    // What cannot be read is told before anything is kept.
    let (status, error) = make(json!({"pullRequest":["opened"]})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        error["message"].as_str().unwrap().contains("signed in"),
        "{error}"
    );
    let (status, _) = make(json!({"pullRequest":[]})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Only what happens from then on counts, and once.
    let (past, later) = ("2020-01-01T00:00:00Z", "2999-01-01T00:00:00Z");
    let pull = |number: u32, made: &str, commit: &str, failed: Option<&str>| {
        let ended = failed.map_or("SUCCESS", |_| "FAILURE");
        json!({"number":number,"url":format!("https://github.com/me/it/pull/{number}"),"createdAt":made,"headRefOid":commit,
            "statusCheckRollup":[{"name":"test\nnow","status":"COMPLETED","conclusion":ended,"startedAt":past,"completedAt":failed.unwrap_or(past)}]})
    };
    let old = pull(1, past, "a", Some(past));
    publish(json!([old]));
    let (status, made) = make(json!({"pullRequest":["opened","failed"]})).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert_eq!(run(&made).await["lastOutcome"], "skipped");
    publish(json!([pull(2, later, "b", None), old]));
    assert_eq!(run(&made).await["lastOutcome"], "fired");
    let told = sent().await;
    assert!(
        told[1].ends_with("- Pull request #2 was opened: https://github.com/me/it/pull/2"),
        "{told:?}"
    );
    assert_eq!(run(&made).await["lastOutcome"], "skipped");
    publish(json!([pull(2, later, "c", Some(later)), old]));
    assert_eq!(run(&made).await["lastOutcome"], "fired");
    let told = sent().await;
    assert!(
        told[2].ends_with(
            "- Checks failed on pull request #2 (test now): https://github.com/me/it/pull/2"
        ),
        "{told:?}"
    );
    assert_eq!(run(&made).await["lastOutcome"], "skipped");
    // The same check of another commit is news.
    publish(json!([pull(2, later, "d", Some(later)), old]));
    assert_eq!(run(&made).await["lastOutcome"], "fired");
    assert_eq!(sent().await.len(), 4);
    std::fs::remove_file(programs.join("gh.json")).unwrap();
    assert_eq!(run(&made).await["lastOutcome"], "failed");
}

#[tokio::test]
async fn the_pull_request_of_a_branch_is_followed_and_dealt_with() {
    let set = scripted_project().await;
    let (project, programs) = (&set.project, set.home.join(".local/bin"));
    std::fs::create_dir_all(&programs).unwrap();
    let check = |name: &str, ended: &str, at: &str, job: u32| {
        json!({"name":name,"workflowName":"ci","status":"COMPLETED","conclusion":ended,"startedAt":at,
            "detailsUrl":format!("https://github.com/me/it/actions/runs/1/job/{job}")})
    };
    let pull = json!({"number":7,"title":"Better","url":"https://github.com/me/it/pull/7","state":"OPEN",
        "isDraft":false,"mergeable":"MERGEABLE","reviewDecision":"CHANGES_REQUESTED","headRefOid":"x","baseRefName":"main",
        "statusCheckRollup":[check("lint","SUCCESS","1",1),check("test","SUCCESS","1",2),check("test","FAILURE","2",3),
            {"context":"deploy","state":"PENDING","targetUrl":""}]});
    let said = json!({"nodes":[{"author":{"login":"ann"},"body":"Why two?"}]});
    let thread = |done: bool| json!({"isResolved":done,"isOutdated":false,"path":"a.txt","line":2,"comments":said});
    let threads = json!({"data":{"repository":{"pullRequest":{"reviewThreads":{"nodes":[thread(true),thread(false)]}}}}});
    let script = format!(
        "#!/bin/sh\ncase \"$1 $2\" in\n'pr view') echo '{pull}';;\n'api graphql') echo '{threads}';;\n'run view') [ \"$4\" = 3 ] && printf 'test\\tRun\\tit broke\\n';;\nesac\n"
    );
    let program = programs.join("gh");
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(
        &program,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    git(project, &["init", "-q", "-b", "main"]);
    git(project, &["commit", "-qm", "first", "--allow-empty"]);
    let server = Server::open(&set.home, &set.config);
    let state = async || server.get("experimental/vcs/pull").await;
    git(project, &["switch", "-qc", "better"]);
    assert!(state().await.is_null(), "nothing is asked without a remote");
    git(
        project,
        &["remote", "add", "origin", "https://github.com/me/it.git"],
    );
    let found = state().await;
    assert_eq!(
        (&found["state"], &found["review"]),
        (&json!("open"), &json!("changes"))
    );
    let checks = found["checks"].as_array().unwrap().iter();
    let checks = checks.map(|own| format!("{}={}", own["name"], own["state"]).replace('"', ""));
    assert_eq!(
        checks.collect::<Vec<_>>(),
        ["ci / test=failed", "deploy=running", "ci / lint=passed"]
    );
    assert_eq!(found["remarks"].as_array().unwrap().len(), 1);

    server.prompt("ses_main", "go").await;
    server.settle("ses_main").await;
    let route = "session/ses_main/pull/fix";
    let fix = async |what: &str| {
        server
            .send(
                "POST",
                &format!("experimental/{route}"),
                json!({"what":what}),
            )
            .await
            .0
    };
    assert_eq!(fix("conflict").await, StatusCode::CONFLICT);
    assert_eq!(fix("checks").await, StatusCode::OK);
    let messages = server.settle("ses_main").await.to_string();
    assert!(
        messages.contains("ci / test") && messages.contains("<log>\\nit broke\\n</log>"),
        "{messages}"
    );
    assert_eq!(fix("remarks").await, StatusCode::OK);
    let messages = server.settle("ses_main").await.to_string();
    assert!(messages.contains("ann: Why two?"), "{messages}");
}

#[tokio::test]
async fn the_pull_requests_a_conversation_opened_are_followed_until_it_is_put_away() {
    let mut set = scripted_project().await;
    set.config["interactive"]["permissions"] =
        json!([{"action":"*","resource":"*","effect":"allow"}]);
    let programs = set.home.join(".local/bin");
    std::fs::create_dir_all(&programs).unwrap();
    let program = programs.join("gh");
    // Answers with the file named after the number of the pull request.
    std::fs::write(&program, "#!/bin/sh\ncat \"$0.${3##*/}\"\n").unwrap();
    std::fs::set_permissions(
        &program,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let publish = |number: u32, state: &str, ended: &str| {
        let own = json!({"number":number,"state":state,"isDraft":false,"reviewDecision":"REVIEW_REQUIRED",
            "statusCheckRollup":[{"name":"test","status":"COMPLETED","conclusion":"SUCCESS"},{"name":"lint","status":ended}]});
        std::fs::write(programs.join(format!("gh.{number}")), own.to_string()).unwrap();
    };
    let server = Server::open(&set.home, &set.config);
    let route = "experimental/session/pulls";
    let make = |number: u32| {
        let line = format!(
            "echo gh pr create; echo https://github.com/me/other/pull/1; echo https://github.com/me/it/pull/{number}"
        );
        ("shell", json!({"command":line}))
    };
    server.prompt("ses_plain", "go").await;
    server.settle("ses_plain").await;
    assert_eq!(server.get(route).await, json!([]));
    set.run(vec![make(7)]);
    server.prompt("ses_pull", "go").await;
    server.settle("ses_pull").await;
    assert_eq!(
        server.get(route).await,
        json!([]),
        "one that cannot be read"
    );
    publish(7, "OPEN", "IN_PROGRESS");
    let found = server.get(route).await;
    let own = &found[0];
    assert_eq!(found.as_array().unwrap().len(), 1, "{found}");
    assert_eq!(
        (&own["sessionID"], &own["rest"], &own["settled"]),
        (&json!("ses_pull"), &json!(false), &json!(false))
    );
    let pull = &own["pulls"][0];
    assert_eq!(
        (&pull["url"], &pull["state"], &pull["review"]),
        (
            &json!("https://github.com/me/it/pull/7"),
            &json!("open"),
            &json!("required")
        )
    );
    assert_eq!(pull["checks"][0]["state"], "running");

    // Read and merged, it can be put away, once.
    let (_, session) = server.send("GET", "session/ses_pull", json!({})).await;
    let seen = json!({"idle":session["data"]["time"]["idle"]});
    server.send("POST", "session/ses_pull/view", seen).await;
    publish(7, "MERGED", "COMPLETED");
    let found = server.get(route).await;
    assert_eq!(
        (&found[0]["rest"], &found[0]["pulls"][0]["state"]),
        (&json!(true), &json!("merged"))
    );
    let settle = "experimental/session/ses_pull/pulls/settled";
    let (status, _) = server.send("POST", settle, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(server.get(route).await[0]["settled"], true);

    // Another pull request counts again.
    set.run(vec![make(8)]);
    publish(8, "OPEN", "COMPLETED");
    server.prompt("ses_pull", "more").await;
    server.settle("ses_pull").await;
    let found = server.get(route).await;
    assert_eq!(found[0]["pulls"].as_array().unwrap().len(), 2, "{found}");
    assert_eq!(found[0]["settled"], false);
    let away = json!({"archived":true});
    server.send("PATCH", "session/ses_pull", away).await;
    assert_eq!(server.get(route).await, json!([]));
}

#[tokio::test]
async fn work_of_another_checkout_comes_to_the_project_and_goes_back() {
    let mut set = scripted_project().await;
    set.config["interactive"]["open"] = json!(true);
    let settings = set.home.join("settings");
    std::fs::create_dir(&settings).unwrap();
    set.config["interactive"]["config"] = json!({"directory":settings});
    let (main, copy) = (&set.project, set.home.join("copy"));
    git(main, &["init", "-q", "-b", "main"]);
    std::fs::write(main.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(main.join(".gitignore"), "skip\n").unwrap();
    git(main, &["add", "-A"]);
    git(main, &["commit", "-qm", "first"]);
    git(
        main,
        &["worktree", "add", "-q", "--detach", copy.to_str().unwrap()],
    );
    let server = Server::open(&set.home, &set.config);
    let route = format!(
        "experimental/vcs/bring?location%5Bdirectory%5D={}",
        copy.display()
    );
    let state = async || server.get(&route).await;
    assert!(server.get("experimental/vcs/bring").await.is_null());
    assert!(state().await.is_null());

    // A commit, a change not committed, a new file that is not text, and one Git ignores.
    std::fs::write(copy.join("a.txt"), "ONE\ntwo\nthree\n").unwrap();
    git(&copy, &["commit", "-qam", "second"]);
    std::fs::write(copy.join("a.txt"), "ONE\ntwo\nTHREE\n").unwrap();
    std::fs::write(copy.join("new.bin"), [0, 1, 255, 0]).unwrap();
    std::fs::write(copy.join("skip"), "x").unwrap();
    // The project went on elsewhere.
    std::fs::write(main.join("b.txt"), "mine\n").unwrap();
    let found = state().await;
    assert_eq!(
        (&found["state"], &found["files"]),
        (&json!("ready"), &json!(["a.txt", "new.bin"]))
    );

    let (status, told) = server.send("POST", &route, json!({"action":"bring"})).await;
    assert_eq!(status, StatusCode::OK, "{told}");
    let read = |name: &str| std::fs::read(main.join(name)).ok();
    assert_eq!(read("a.txt").unwrap(), b"ONE\ntwo\nTHREE\n");
    assert_eq!(read("new.bin").unwrap(), [0, 1, 255, 0]);
    assert!(read("skip").is_none() && read("b.txt").is_some());
    assert_eq!(state().await["state"], "there");

    let back = json!({"action":"return","base":told["data"]["base"],"tree":told["data"]["tree"]});
    let (status, _) = server.send("POST", &route, back.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(read("a.txt").unwrap(), b"one\ntwo\nthree\n");
    assert!(read("new.bin").is_none() && read("b.txt").is_some());

    std::fs::write(main.join("a.txt"), "other\ntwo\nthree\n").unwrap();
    assert_eq!(state().await["state"], "conflict");
    for order in [json!({"action":"bring"}), back] {
        let (status, _) = server.send("POST", &route, order).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    assert_eq!(read("a.txt").unwrap(), b"other\ntwo\nthree\n");
    assert!(read("new.bin").is_none());
}

#[tokio::test]
async fn only_conversations_nobody_needs_are_named_as_finished() {
    let set = scripted_project().await;
    let server = Server::open(&set.home, &set.config);
    for sid in ["ses_read", "ses_unread", "ses_planned", "ses_archived"] {
        server.prompt(sid, "go").await;
        server.settle(sid).await;
    }
    for sid in ["ses_read", "ses_planned", "ses_archived"] {
        let (_, session) = server
            .send("GET", &format!("session/{sid}"), json!({}))
            .await;
        let seen = json!({"idle":session["data"]["time"]["idle"]});
        let (status, _) = server
            .send("POST", &format!("session/{sid}/view"), seen)
            .await;
        assert!(status.is_success(), "{status}");
    }
    server
        .send(
            "POST",
            "session/ses_planned/prompt",
            json!({"text":"wait","resume":false}),
        )
        .await;
    server
        .send("PATCH", "session/ses_archived", json!({"archived":true}))
        .await;
    let late = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 60_000;
    let named = async |before: u128| {
        server
            .get(&format!("experimental/session/finished?before={before}"))
            .await
    };
    assert_eq!(named(late).await, json!(["ses_read"]));
    assert_eq!(named(late - 3_600_000).await, json!([]));
    let route = "experimental/session/previews?sessions=ses_read,ses_none,ses_unread";
    let found = server.get(route).await;
    assert_eq!(found.as_object().unwrap().len(), 2, "{found}");
    assert!(!found["ses_read"]["text"].as_str().unwrap().is_empty());
    assert!(found["ses_read"]["error"].is_null());
}

#[tokio::test]
async fn pinned_skills_and_entries_stay_with_the_model() {
    let mut set = scripted_project().await;
    set.config["interactive"]["config"] = json!({"system":set.home.join("system")});
    let skill = set.project.join(".opencode/skills/tidy/SKILL.md");
    std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
    std::fs::write(
        &skill,
        "---\nname: Tidy\ndescription: Use when untidy\n---\nSweep first.",
    )
    .unwrap();
    let server = Server::open(&set.home, &set.config);
    let sid = "ses_pin";
    let asked = async |text: &str| {
        server.prompt(sid, text).await;
        server.settle(sid).await;
        set.log.lock().unwrap().last().unwrap().to_string()
    };
    assert!(!asked("one").await.contains("Sweep first."));
    let own = format!("experimental/session/{sid}/skills");
    let entry = |key: &str| format!("experimental/session/{sid}/instructions/entries/{key}");
    let (status, _) = server
        .send("PUT", &own, json!({"skills":["tidy","tidy"]}))
        .await;
    assert_eq!(status, 204);
    let (status, _) = server
        .send("PUT", &own, json!({"skills":["tidy","none"]}))
        .await;
    assert_eq!(status, 404);
    let given = json!({"value":{"team":"blue"}});
    let (status, _) = server.send("PUT", &entry("team.note"), given.clone()).await;
    assert_eq!(status, 204);
    for wrong in ["Team", "arccode%2Fskills"] {
        let (status, _) = server.send("PUT", &entry(wrong), given.clone()).await;
        assert_eq!(status, 400, "{wrong}");
    }
    let large = json!({"value":"x".repeat(256 * 1024)});
    let (status, _) = server.send("PUT", &entry("large"), large).await;
    assert_eq!(status, 413);
    let told = asked("two").await;
    assert!(told.contains("Sweep first."), "{told}");
    assert!(told.contains("team.note"), "{told}");
    assert_eq!(
        server.get(&own).await,
        json!([{"id":"tidy","name":"Tidy","missing":false}])
    );
    assert_eq!(
        server
            .get(&format!("experimental/session/{sid}/instructions/entries"))
            .await,
        json!([{"key":"team.note","value":{"team":"blue"}}])
    );
    // A copy keeps them, and the model is told once they go.
    let (_, copy) = server
        .send("POST", &format!("session/{sid}/fork"), json!({}))
        .await;
    let copy = copy["data"]["id"].as_str().unwrap();
    let copied = server
        .get(&format!("experimental/session/{copy}/skills"))
        .await;
    assert_eq!(copied[0]["id"], "tidy");
    server.send("PUT", &own, json!({"skills":[]})).await;
    let (status, _) = server.send("DELETE", &entry("team.note"), json!({})).await;
    assert_eq!(status, 204);
    let told = asked("three").await;
    assert!(told.contains("The pinned skills no longer apply"), "{told}");
    assert!(told.contains("Disregard it."), "{told}");
    assert_eq!(server.get(&own).await, json!([]));
}

#[tokio::test]
async fn a_plan_is_written_changed_and_started() {
    let mut fixture = scripted_project().await;
    fixture.config["interactive"]["permissions"] =
        json!([{"action":"*","resource":"*","effect":"allow"}]);
    let server = Server::open(&fixture.home, &fixture.config);
    let last = || fixture.log.lock().unwrap().last().unwrap().clone();
    let tools = |sent: &Value| {
        let tools = sent["tools"].as_array().unwrap().iter();
        tools.filter(|tool| tool["name"] == "plan").count()
    };
    let path = "experimental/session/ses_plan/plan";
    fixture.run(vec![]);
    server.prompt("ses_plan", "hello").await;
    server.settle("ses_plan").await;
    assert_eq!(tools(&last()), 0);
    assert!(server.get(path).await.is_null());
    let given = json!({"text":"x","version":0});
    let (status, _) = server.send("PUT", path, given).await;
    assert_eq!(status, StatusCode::CONFLICT);

    server
        .post("session/ses_plan/agent", json!({"agent":"plan"}))
        .await;
    // What every agent is allowed does not let this one change files.
    fixture.run(vec![
        ("write", json!({"path":"a.txt","content":"x"})),
        ("plan", json!({"plan":"# Paint it\n1. Red"})),
    ]);
    server.prompt("ses_plan", "plan it").await;
    server.settle("ses_plan").await;
    assert_eq!(tools(&last()), 1);
    assert!(!fixture.project.join("a.txt").exists());
    assert!(!last().to_string().contains("The user changed the plan"));
    let plan = server.get(path).await;
    assert_eq!(
        (&plan["text"], &plan["version"], &plan["edited"]),
        (&json!("# Paint it\n1. Red"), &json!(1), &json!(false))
    );

    // Two changes from the same version do not undo each other.
    let given = json!({"text":"# Paint it\n1. Blue","version":1});
    let (status, _) = server.send("PUT", path, given.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = server.send("PUT", path, given).await;
    assert_eq!(status, StatusCode::CONFLICT);
    fixture.run(vec![]);
    server.prompt("ses_plan", "better?").await;
    server.settle("ses_plan").await;
    let sent = last().to_string();
    assert!(sent.contains("The user changed the plan") && sent.contains("1. Blue"));

    let start = format!("{path}/start");
    let (status, _) = server.send("POST", &start, json!({"version":1})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    fixture.run(vec![]);
    let (status, _) = server.send("POST", &start, json!({"version":2})).await;
    assert_eq!(status, StatusCode::OK);
    let messages = server.settle("ses_plan").await;
    let said = messages.as_array().unwrap().iter().rev();
    let said = said.into_iter().find(|own| own["type"] == "user").unwrap();
    assert_eq!(said["metadata"]["displayText"], "Carry out the plan.");
    assert_eq!(said["metadata"]["comments"][0]["label"], "Paint it");
    assert_eq!(tools(&last()), 0);
    assert!(last().to_string().contains("NO LONGER in Plan mode"));
    assert_eq!(server.get("session/ses_plan").await["agent"], "build");
    assert!(server.get(path).await["started"].is_i64());

    let (status, _) = server.send("DELETE", path, json!({})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(server.get(path).await.is_null());
}

#[tokio::test]
async fn the_coordinator_shares_the_work_and_keeps_the_list() {
    let mut fixture = scripted_project().await;
    fixture.config["interactive"]["permissions"] =
        json!([{"action":"*","resource":"*","effect":"allow"}]);
    let server = Server::open(&fixture.home, &fixture.config);
    let last = || fixture.log.lock().unwrap().last().unwrap().clone();
    let path = "experimental/session/ses_lead/tasks";
    fixture.run(vec![]);
    server.prompt("ses_lead", "hello").await;
    server.settle("ses_lead").await;
    assert_eq!(server.get(path).await, json!([]));
    server
        .post("session/ses_lead/agent", json!({"agent":"coordinator"}))
        .await;

    // It cannot change files, and three of the four subagents start.
    let work =
        |name: &str| json!(["subagent", {"agent":"general","description":name,"prompt":"stay"}]);
    let held = || {
        (
            "child:shell",
            json!({"command":"until [ -e go ]; do sleep 0.05; done"}),
        )
    };
    fixture.run(vec![
        ("write", json!({"path":"a.txt","content":"x"})),
        ("together", json!([work("one"), work("two"), work("three")])),
        held(),
        held(),
        held(),
        (
            "subagent",
            json!({"agent":"general","description":"four","prompt":"stay"}),
        ),
        (
            "tasks",
            json!({"tasks":[{"title":"One","status":"doing","sessionID":"ses_other"}]}),
        ),
    ]);
    server.prompt("ses_lead", "share it").await;
    let messages = server.settle("ses_lead").await;
    let sent = messages.to_string();
    assert!(!fixture.project.join("a.txt").exists());
    assert!(sent.contains("3 subagents are already at work"), "{sent}");
    assert!(sent.contains("ses_other is not a subagent of this conversation"));

    let children = server.get("session?parentID=ses_lead").await;
    let child = children[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(children.as_array().unwrap().len(), 3);
    let tasks = json!({"tasks":[
        {"title":"One","status":"doing","sessionID":child,"files":["a.txt"]},
        {"title":"Four","status":"todo"}]});
    fixture.run(vec![("tasks", tasks)]);
    server.prompt("ses_lead", "note it").await;
    server.settle("ses_lead").await;
    assert!(last().to_string().contains("You are the coordinator"));
    let list = server.get(path).await;
    assert_eq!(
        (&list[0]["running"], &list[1]["running"]),
        (&json!(true), &json!(false))
    );

    std::fs::write(fixture.project.join("go"), "").unwrap();
    server.settle(&child).await;
    server.settle("ses_lead").await;
    assert_eq!(server.get(path).await[0]["running"], false);
    let (status, _) = server.send("DELETE", path, json!({})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(server.get(path).await, json!([]));
}

#[tokio::test]
async fn a_reply_stays_to_read_when_the_work_goes_on() {
    let fixture = scripted_project().await;
    let server = Server::open(&fixture.home, &fixture.config);
    fixture.run(vec![("late", json!(null))]);
    server.prompt("ses_one", "first").await;
    let queued = json!({"text":"second","delivery":"queue"});
    server.post("session/ses_one/prompt", queued).await;
    fixture.run(vec![("say", json!("First reply")), ("late", json!(null))]);
    let time = async || server.get("session/ses_one").await["time"].clone();
    let time = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let now = time().await;
            if now["idle"].is_i64() && now["busy"].is_i64() {
                return now;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    // It works on the second message, and still says when it answered the first.
    let time = time.await.unwrap();
    assert!(time["busy"].as_i64() >= time["idle"].as_i64() && time["viewed"].is_null());
    let seen = json!({"idle":time["idle"]});
    server.post("session/ses_one/view", seen).await;
    let now = server.get("session/ses_one").await["time"].clone();
    assert_eq!(now["viewed"], time["idle"]);
    fixture.run(vec![("say", json!("Second reply"))]);
    server.settle("ses_one").await;
    // The message that waited comes after the reply before it, by its time too.
    let listed = server.get("session/ses_one/message?order=asc").await;
    let shown = listed.as_array().unwrap().iter();
    let shown = shown.filter(|own| matches!(own["type"].as_str(), Some("user" | "assistant")));
    let shown: Vec<_> = shown
        .map(|own| (own["time"]["created"].as_i64(), own["type"].as_str()))
        .collect();
    assert!(shown.is_sorted_by_key(|own| own.0), "{shown:?}");
    assert_eq!(shown.len(), 4);
    let now = server.get("session/ses_one").await["time"].clone();
    assert!(now["idle"].as_i64() > now["viewed"].as_i64() && now["busy"].is_null());
}

#[tokio::test]
async fn what_takes_the_room_is_told_by_kind() {
    let mut fixture = scripted_project().await;
    fixture.config["interactive"]["permissions"] =
        json!([{"action":"*","resource":"*","effect":"allow"}]);
    std::fs::write(fixture.project.join("AGENTS.md"), "Be kind.").unwrap();
    std::fs::write(fixture.project.join("long.txt"), "word ".repeat(400)).unwrap();
    let server = Server::open(&fixture.home, &fixture.config);
    let path = "experimental/session/ses_one/context/usage";
    let (status, _) = server.send("GET", path, json!(null)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // One that has not begun shows what it would be told.
    server.post("session", json!({"id":"ses_one"})).await;
    let usage = server.get(path).await;
    let of = |usage: &Value, id: &str| {
        let mut buckets = usage["buckets"].as_array().unwrap().iter();
        buckets.find(|own| own["id"] == id).cloned()
    };
    assert_eq!(usage["prompt"]["source"], "live");
    assert!(of(&usage, "baseline").is_some() && of(&usage, "cm_catalog").is_some());
    let rules = of(&usage, "agents_local").unwrap();
    assert!(
        rules["items"][0]["label"]
            .as_str()
            .unwrap()
            .ends_with("AGENTS.md")
    );
    assert_eq!(usage["window"]["measured"], 0);

    fixture.run(vec![("read", json!({"path":"long.txt"}))]);
    let image = format!("data:image/png;base64,{PIXEL}");
    let asked = json!({"text":"Look at this","files":[{"uri":image,"name":"pasted.png","mime":"image/png"}]});
    server.post("session/ses_one/prompt", asked).await;
    let said = server.settle("ses_one").await;
    assert_eq!(
        said.as_array()
            .unwrap()
            .iter()
            .filter(|own| own["type"] == "assistant")
            .count(),
        2
    );
    let usage = server.get(path).await;
    assert_eq!(usage["steps"].as_array().unwrap().len(), 2);
    assert_eq!(usage["window"]["measured"], 1);
    assert_eq!(usage["media"]["count"], 1);
    assert_eq!(
        of(&usage, "media").unwrap()["items"][0]["label"],
        "pasted.png"
    );
    let files = of(&usage, "files").unwrap();
    assert_eq!(files["items"][0]["label"], "long.txt");
    assert!(files["tokens"].as_u64().unwrap() > 500);
    assert_eq!(
        of(&usage, "chat").unwrap()["items"][0]["label"],
        "Look at this"
    );
    let sum = usage["buckets"].as_array().unwrap().iter();
    let sum = sum.map(|own| own["tokens"].as_u64().unwrap()).sum::<u64>();
    assert_eq!(usage["estimatedTotal"], sum);
    assert!(usage["prompt"]["tools"][0]["text"].is_null());
    let whole = server.get(&format!("{path}?includeText=true")).await;
    assert!(whole["prompt"]["tools"][0]["text"].is_string());
    for top in ["0", "51"] {
        let (status, _) = server
            .send("GET", &format!("{path}?topItems={top}"), json!(null))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    let raw = server
        .get("experimental/session/ses_one/context/raw?includePrompt=true")
        .await;
    let parts = raw["parts"].as_array().unwrap();
    assert!(parts[0]["slot"] == "system" && parts[0]["text"].is_string());
    let titles = parts.iter().filter(|own| own["slot"] == "messages");
    let titles = titles
        .map(|own| own["title"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        titles,
        ["Look at this", "pasted.png", "long.txt", "long.txt", "done"]
    );

    // Once it is summed up, only the summary and what follows count.
    fixture.run(vec![("say", json!(SUMMARY))]);
    server.post("session/ses_one/compact", json!({})).await;
    server.settle("ses_one").await;
    let usage = server.get(path).await;
    assert_eq!(
        (&usage["compacted"], &usage["compactionCount"]),
        (&json!(true), &json!(1))
    );
    assert!(of(&usage, "compaction").is_some() && of(&usage, "media").is_none());
}

#[tokio::test]
async fn the_next_message_follows_each_background_reply_without_reusing_an_old_plan() {
    let fixture = scripted_project().await;
    let server = Server::open(&fixture.home, &fixture.config);
    for (sid, answer) in [
        (
            "ses_first",
            "Je recommande de refaire la maquette des fournisseurs.",
        ),
        (
            "ses_second",
            "La prochaine maquette devrait présenter le sélecteur d’espace et la gestion des clients.",
        ),
        (
            "ses_first",
            "Rétablir l’accès au dépôt privé. Le déploiement reste bloqué. Priorité à la mise en ligne. Ton feu vert est acquis.",
        ),
    ] {
        fixture.run(vec![("say", json!(answer))]);
        server.prompt(sid, "Et ensuite ?").await;
        server.settle(sid).await;
    }
    let before = fixture.log.lock().unwrap().len();
    for (sid, expected) in [
        (
            "ses_second",
            "Montre-moi la maquette avec le sélecteur de client.",
        ),
        (
            "ses_first",
            "Qu’est-ce qui bloque encore l’accès au dépôt privé ?",
        ),
    ] {
        let path = format!("experimental/session/{sid}/suggestion");
        let (status, said) = server.send("GET", &path, json!(null)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(said["data"], expected);
    }
    assert_eq!(fixture.log.lock().unwrap().len(), before);
}

#[tokio::test]
async fn the_next_message_is_offered_only_when_asked() {
    let fixture = scripted_project().await;
    let server = Server::open(&fixture.home, &fixture.config);
    let path = "experimental/session/ses_next/suggestion";
    fixture.run(vec![("say", json!("Shall I run the tests?"))]);
    server.prompt("ses_next", "fix the parser").await;
    server.settle("ses_next").await;
    let count = || fixture.log.lock().unwrap().len();
    let before = count();
    let held = server.get("session/ses_next/message?order=asc").await;
    for method in ["POST", "GET"] {
        let (status, said) = server.send(method, path, json!(null)).await;
        assert_eq!(
            (status, &said["data"]),
            (StatusCode::OK, &json!("Yes, run them"))
        );
        assert_eq!(count(), before, "no extra provider or tool call");
    }
    // The conversation does not hold any of it.
    let messages = server.get("session/ses_next/message?order=asc").await;
    assert_eq!(messages, held);
}

#[tokio::test]
async fn the_next_message_only_acts_on_a_proposal_in_the_final_reply() {
    let fixture = scripted_project().await;
    let server = Server::open(&fixture.home, &fixture.config);
    let point = json!({"question":"Add the dark theme?","context":"I recommend it.","options":["Yes, add it","No"]});
    fixture.run(vec![
        ("to_decide", json!({"add":[point]})),
        (
            "say",
            json!("I propose adding the dark theme. I will wait for your approval."),
        ),
    ]);
    server.prompt("ses_next", "build it").await;
    server.settle("ses_next").await;
    let path = "experimental/session/ses_next/suggestion";
    let calls = || fixture.log.lock().unwrap().len();
    let before = calls();
    let (_, said) = server.send("POST", path, json!({})).await;
    assert_eq!(said["data"], "Go ahead with adding the dark theme.");
    assert_eq!(calls(), before);
    let points = server.get("session/ses_next/message?order=asc").await;
    assert!(
        points
            .to_string()
            .contains("I propose adding the dark theme.")
    );
    assert!(
        !said.to_string().contains("I recommend it.") && !said.to_string().contains("Yes, add it")
    );

    fixture.run(vec![(
        "say",
        json!("The sign-in fix is ready. It is not installed yet."),
    )]);
    server.prompt("ses_next", "fix sign-in").await;
    let messages = server.settle("ses_next").await;
    assert!(messages.to_string().contains("The sign-in fix is ready."));
    let before = calls();
    let (status, said) = server.send("POST", path, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(said["data"].is_null());
    assert!(!said.to_string().contains("dark theme") && !said.to_string().contains("<waiting>"));
    assert_eq!(calls(), before);
}

#[tokio::test]
async fn the_next_message_is_offered_as_soon_as_a_reply_ends() {
    let fixture = scripted_project().await;
    let server = Server::open(&fixture.home, &fixture.config);
    fixture.run(vec![("say", json!("Shall I run the tests?"))]);
    server.prompt("ses_next", "fix the parser").await;
    // Clients ask at the event that ends the reply, a little before the run is over.
    let path = "experimental/session/ses_next/suggestion";
    let (status, said) = server.send("POST", path, json!({})).await;
    assert_eq!(
        (status, &said["data"]),
        (StatusCode::OK, &json!("Yes, run them"))
    );
}

#[tokio::test]
async fn the_model_writes_the_next_message_and_clients_never_see_the_line() {
    let fixture = scripted_project().await;
    let server = Server::open(&fixture.home, &fixture.config);
    let path = "experimental/session/ses_next/suggestion?locale=fr";
    let cases = [
        (
            "Deux maquettes sont prêtes.\n\n<next_message>Je valide la maquette Fournisseurs.</next_message>",
            json!("Je valide la maquette Fournisseurs."),
        ),
        // Nothing of its own, then the words of the reply are looked at.
        ("Veux-tu que je continue ?", json!("Oui, vas-y.")),
        (
            "Veux-tu que je continue ?\n<next_message>Supprime les comptes.</next_message>",
            json!(null),
        ),
    ];
    for (reply, expected) in cases {
        fixture.run(vec![("say", json!(reply))]);
        server.prompt("ses_next", "et ensuite ?").await;
        let messages = server.settle("ses_next").await.to_string();
        assert!(!messages.contains("next_message"), "{messages}");
        let (status, said) = server.send("GET", path, json!(null)).await;
        assert_eq!((status, &said["data"]), (StatusCode::OK, &expected));
    }
    let sent = fixture.log.lock().unwrap()[0].to_string();
    assert_eq!(sent.matches("would most likely send back").count(), 1);

    // One that is cut off while it writes the line.
    fixture.run(vec![("begun", json!("Half.\n\n<next_message>Oui, v"))]);
    server.prompt("ses_next", "encore").await;
    while !server
        .get("session/ses_next/message?order=asc")
        .await
        .to_string()
        .contains("Half.")
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    server.post("session/ses_next/interrupt", json!({})).await;
    let messages = server.settle("ses_next").await.to_string();
    assert!(messages.contains("\"Half.\"") && !messages.contains("next_message"));
}

#[tokio::test]
async fn a_steered_message_is_read_at_once_and_the_work_goes_on() {
    let fixture = scripted_project().await;
    let server = Server::open(&fixture.home, &fixture.config);
    let asked = || fixture.log.lock().unwrap().len();
    let answering = async |count: usize| {
        while asked() < count {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    // It was writing, then it had said nothing yet: neither is waited for.
    fixture.run(vec![
        ("begun", json!("First half")),
        ("hang", json!({})),
        ("say", json!("Fixed. And the second half.")),
    ]);
    server.prompt("ses_now", "write it").await;
    answering(1).await;
    let began = std::time::Instant::now();
    let now = json!({"id":"msg_now","text":"fix this first","delivery":"steer"});
    server.post("session/ses_now/prompt", now).await;
    answering(2).await;
    let later = json!({"id":"msg_also","text":"and this","delivery":"queue"});
    server.post("session/ses_now/prompt", later).await;
    let steer = json!({"delivery":"steer"});
    let path = "session/ses_now/inbox/msg_also";
    let (status, _) = server.send("PATCH", path, steer).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let messages = server.settle("ses_now").await;
    assert!(began.elapsed() < Duration::from_secs(10));
    assert_eq!(asked(), 3, "{messages}");
    let last = fixture.log.lock().unwrap().last().unwrap().clone();
    let read = last["messages"].to_string();
    let places = [
        "write it",
        "First half",
        "came while you were working",
        "fix this first",
        "and this",
    ];
    let places = places.map(|text| read.find(text).unwrap_or_else(|| panic!("{text}: {read}")));
    assert!(places.is_sorted(), "{read}");
    // One run did it all, and nothing failed.
    let ends = messages.as_array().unwrap().iter();
    let ends = ends.filter(|own| own["outcome"].is_string());
    let ends = ends.map(|own| own["outcome"].clone()).collect::<Vec<_>>();
    assert_eq!(ends, ["succeeded"], "{messages}");
    let mut left = messages.as_array().unwrap().iter();
    let left = left.find(|own| own["finish"] == "steered").unwrap();
    assert_eq!(left["content"][0]["text"], "First half");
    assert!(left["error"].is_null(), "{left}");
}

#[tokio::test]
async fn a_queued_message_runs_with_the_model_it_was_sent_with() {
    let mut set = scripted_project().await;
    let mut other = set.config["localModels"][0].clone();
    other["id"] = json!("claude-two");
    set.config["localModels"]
        .as_array_mut()
        .unwrap()
        .push(other);
    let server = Server::open(&set.home, &set.config);
    let asked = || {
        let log = set.log.lock().unwrap();
        let names = log
            .iter()
            .map(|body| body["model"].as_str().unwrap().to_owned());
        names.collect::<Vec<_>>()
    };
    let until = async |count: usize| {
        while asked().len() < count {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let route = "session/ses_pick/prompt";
    let with = |id: &str, model: &str, delivery: &str| {
        let model = json!({"providerID":"anthropic","modelID":model});
        json!({"id":id,"text":id,"delivery":delivery,"metadata":{"model":model}})
    };
    set.run(vec![("late", json!({}))]);
    server.prompt("ses_pick", "work").await;
    until(1).await;
    // A model nobody has is still refused, and so is a message for now that skipped the switch.
    for refused in [
        with("msg_none", "nobody", "queue"),
        with("msg_steer", "claude-two", "steer"),
    ] {
        let (status, _) = server.send("POST", route, refused).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    let queued = with("msg_two", "claude-two", "queue");
    let (status, _) = server.send("POST", route, queued.clone()).await;
    assert_eq!(status, StatusCode::OK);
    // Sending it again adds nothing.
    let (status, _) = server.send("POST", route, queued).await;
    assert_eq!(status, StatusCode::OK);
    // The work it waits behind keeps its model.
    let info = server.get("session/ses_pick").await;
    assert_eq!(info["model"]["id"], "claude-test");
    set.run(vec![("say", json!("first"))]);
    until(2).await;
    let messages = server.settle("ses_pick").await;
    assert_eq!(asked(), ["claude-test", "claude-two"], "{messages}");
    let info = server.get("session/ses_pick").await;
    assert_eq!(info["model"]["id"], "claude-two");
    let sent = messages.as_array().unwrap().iter();
    assert_eq!(sent.filter(|own| own["id"] == "msg_two").count(), 1);

    // One that is moved ahead switches the session too, from the next run on.
    set.run(vec![("late", json!({}))]);
    server.prompt("ses_pick", "more").await;
    until(3).await;
    let queued = with("msg_back", "claude-test", "queue");
    server.post(route, queued).await;
    let steer = json!({"delivery":"steer"});
    let path = "session/ses_pick/inbox/msg_back";
    let (status, _) = server.send("PATCH", path, steer).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let info = server.get("session/ses_pick").await;
    assert_eq!(info["model"]["id"], "claude-test");
    set.run(vec![("say", json!("second")), ("say", json!("third"))]);
    until(4).await;
    server.settle("ses_pick").await;
    // As for a message sent to be read now, the run under way ends with its model.
    server.prompt("ses_pick", "after").await;
    server.settle("ses_pick").await;
    assert_eq!(asked().last().unwrap(), "claude-test");
}

#[tokio::test]
async fn what_waits_stays_when_a_reply_fails_or_the_service_restarts() {
    let fixture = scripted_project().await;
    let server = Server::open(&fixture.home, &fixture.config);
    let waiting = async |server: &Server, sid: &str| {
        let items = server.get(&format!("session/{sid}/inbox")).await;
        let items = items.as_array().unwrap().iter();
        let items = items.map(|own| (own["id"].clone(), own["delivery"].clone()));
        items.collect::<Vec<_>>()
    };
    let queue = |id: &str| (json!(id), json!("queue"));
    let send = async |server: &Server, sid: &str, id: &str, delivery: &str| {
        let body = json!({"id":id,"text":id,"delivery":delivery});
        let path = format!("session/{sid}/prompt");
        assert_eq!(server.send("POST", &path, body).await.0, StatusCode::OK);
    };

    // The reply fails while three messages wait.
    fixture.run(vec![("late", json!(null))]);
    server.prompt("ses_cut", "start").await;
    send(&server, "ses_cut", "msg_a", "queue").await;
    send(&server, "ses_cut", "msg_b", "queue").await;
    // This one does not ask to be read now, which would end the reply before it fails.
    let calm = json!({"id":"msg_c","text":"msg_c","delivery":"steer","resume":false});
    server.post("session/ses_cut/prompt", calm).await;
    fixture.run(vec![("refuse", json!("no"))]);
    server.settle("ses_cut").await;
    let held = [queue("msg_a"), queue("msg_b"), queue("msg_c")];
    assert_eq!(waiting(&server, "ses_cut").await, held);

    // They also wait after a restart when the reply had failed. One that was under way goes on by
    // itself, before what followed it.
    let asked = || fixture.log.lock().unwrap().len();
    let before = asked();
    fixture.run(vec![("hang", json!({}))]);
    server.prompt("ses_off", "start").await;
    send(&server, "ses_off", "msg_d", "queue").await;
    while asked() == before {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    drop(server);
    fixture.run(vec![("say", json!("Gone on"))]);
    let server = Server::open(&fixture.home, &fixture.config);
    let messages = server.settle("ses_off").await;
    assert_eq!(waiting(&server, "ses_cut").await, held);
    assert_eq!(waiting(&server, "ses_off").await, []);
    let resumed = messages.as_array().unwrap().iter();
    let resumed = resumed.filter(|own| own["metadata"]["notice"] == "restart");
    assert_eq!(resumed.count(), 1, "{messages}");

    // Sending one lets the others follow.
    let path = "session/ses_cut/inbox/msg_b";
    let steer = json!({"delivery":"steer"});
    let (status, _) = server.send("PATCH", path, steer).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let messages = server.settle("ses_cut").await;
    assert_eq!(waiting(&server, "ses_cut").await, []);
    let said = messages.as_array().unwrap().iter();
    let said = said.filter(|own| own["type"] == "user");
    let said = said.map(|own| own["text"].as_str().unwrap());
    assert_eq!(
        said.collect::<Vec<_>>(),
        ["start", "msg_b", "msg_a", "msg_c"]
    );

    // Writing another one adds it after those that wait.
    send(&server, "ses_off", "msg_e", "steer").await;
    let messages = server.settle("ses_off").await;
    assert_eq!(waiting(&server, "ses_off").await, []);
    let said = messages.as_array().unwrap().iter();
    let said = said.filter(|own| own["type"] == "user");
    let said = said.map(|own| own["text"].as_str().unwrap());
    assert_eq!(said.collect::<Vec<_>>(), ["start", "msg_d", "msg_e"]);

    // After a failure, the one sent now leaves first and alone, before what already waited.
    fixture.run(vec![("late", json!(null))]);
    server.prompt("ses_new", "start").await;
    send(&server, "ses_new", "msg_f", "queue").await;
    fixture.run(vec![("refuse", json!("no"))]);
    server.settle("ses_new").await;
    assert_eq!(waiting(&server, "ses_new").await, [queue("msg_f")]);
    send(&server, "ses_new", "msg_g", "steer").await;
    let messages = server.settle("ses_new").await;
    assert_eq!(waiting(&server, "ses_new").await, []);
    let said = messages.as_array().unwrap().iter();
    let said = said.filter(|own| own["type"] == "user" || own["outcome"].is_string());
    let said = said.map(|own| own["text"].as_str().unwrap_or("end"));
    let said = said.collect::<Vec<_>>();
    assert_eq!(said, ["start", "end", "msg_g", "end", "msg_f", "end"]);
}

#[tokio::test]
async fn several_models_answer_and_the_chosen_answer_goes_on() {
    let mut set = scripted_project().await;
    let mut models = set.config["localModels"].clone();
    for name in ["claude-two", "claude-three"] {
        let mut own = models[0].clone();
        own["id"] = json!(name);
        models.as_array_mut().unwrap().push(own);
    }
    set.config["localModels"] = models;
    let server = Server::open(&set.home, &set.config);
    let route = "experimental/session/ses_main/compare";
    let state = async || server.send("GET", route, json!({})).await.1["data"].clone();
    server.prompt("ses_main", "remember the blue key").await;
    server.settle("ses_main").await;
    assert!(state().await.is_null());
    for models in [
        json!(["anthropic/claude-two"]),
        json!(["anthropic/claude-two", "anthropic/claude-two"]),
        json!(["anthropic/claude-two", "anthropic/nobody"]),
    ] {
        let wish = json!({"text":"Which key?","models":models});
        let (status, _) = server.send("POST", route, wish).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    assert!(state().await.is_null());

    set.log.lock().unwrap().clear();
    set.run(vec![
        ("write", json!({"path":"made.txt","content":"x"})),
        ("say", json!("The blue one")),
        ("say", json!("The blue one")),
    ]);
    let shown = json!({"displayText":"Which key, really?","comments":[],"source":"nobody"});
    let wish = json!({"text":"Which key?","models":["anthropic/claude-two","anthropic/claude-three"],"metadata":shown});
    let (status, started) = server.send("POST", route, wish).await;
    assert_eq!(status, StatusCode::OK, "{started}");
    let rivals = started["data"]["rivals"].as_array().unwrap().clone();
    assert_eq!(rivals.len(), 2);
    assert_eq!(rivals[0]["model"]["id"], "claude-two");
    assert_eq!(started["data"]["text"], "Which key, really?");
    for rival in &rivals {
        server.settle(rival["session"].as_str().unwrap()).await;
    }
    let found = state().await;
    assert_eq!(found["running"], false, "{found}");
    for rival in found["rivals"].as_array().unwrap() {
        assert_eq!(rival["text"], "The blue one", "{found}");
        assert_eq!(rival["outcome"], "succeeded");
    }
    // Each knows the conversation, has nothing to change files with, and tells it nothing.
    let asked = set.log.lock().unwrap().clone();
    let mut names = asked
        .iter()
        .map(|body| body["model"].as_str().unwrap())
        .collect::<Vec<_>>();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names, ["claude-three", "claude-two"]);
    for body in &asked {
        assert!(body["messages"].to_string().contains("the blue key"));
        let tools = body["tools"].as_array().unwrap().iter();
        let mut tools = tools.map(|own| own["name"].as_str().unwrap());
        assert!(!tools.any(|own| matches!(own, "write" | "edit" | "shell" | "question")));
    }
    assert!(!set.project.join("made.txt").exists());
    let before = server.settle("ses_main").await;
    assert!(!before.to_string().contains("Which key?"), "{before}");

    // The answer is that of the conversation, without asking the model again.
    let calls = asked.len();
    let kept = &rivals[0];
    let (status, item) = server
        .send(
            "POST",
            &format!("{route}/keep"),
            json!({"session":kept["session"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{item}");
    let messages = server.settle("ses_main").await;
    let asked = set.log.lock().unwrap().len();
    assert_eq!(asked, calls);
    let list = messages.as_array().unwrap();
    let place = list.iter().position(|own| own["text"] == "Which key?");
    let metadata = &list[place.unwrap()]["metadata"];
    assert_eq!(metadata["displayText"], "Which key, really?");
    assert!(metadata["source"].is_null());
    let reply = list[place.unwrap()..].iter();
    let mut reply = reply.filter(|own| own["type"] == "assistant");
    let reply = reply.next().unwrap();
    assert_eq!(reply["content"][0]["text"], "The blue one", "{messages}");
    assert_eq!(reply["model"]["id"], kept["model"]["id"]);
    assert!(state().await.is_null());
    // The model reads it as its own words afterwards.
    server.prompt("ses_main", "and then").await;
    server.settle("ses_main").await;
    let last = set.log.lock().unwrap().last().unwrap().clone();
    assert_eq!(last["model"], kept["model"]["id"]);
    assert!(last["messages"].to_string().contains("The blue one"));

    // A conversation that starts, and one that is cleared.
    server.post("session", json!({"id":"ses_new"})).await;
    let route = "experimental/session/ses_new/compare";
    set.run(vec![("hang", json!({})), ("hang", json!({}))]);
    let wish = json!({"text":"Hi","models":["anthropic/claude-two","anthropic/claude-three"]});
    let (status, started) = server.send("POST", route, wish).await;
    assert_eq!(status, StatusCode::OK, "{started}");
    let child = started["data"]["rivals"][0]["session"].clone();
    let early = json!({"session":child});
    let (status, _) = server.send("POST", &format!("{route}/keep"), early).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = server.send("DELETE", route, json!({})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let messages = server.settle(child.as_str().unwrap()).await;
    assert_eq!(messages[0]["text"], "Hi");
    assert_eq!(server.reports_waiting("ses_new").await, 0);
}

#[tokio::test]
async fn work_goes_on_by_itself_after_the_service_stopped() {
    let mut fixture = scripted_project().await;
    let options = json!({"permission":"allow"});
    std::fs::write(fixture.project.join("opencode.json"), options.to_string()).unwrap();
    fixture.config["interactive"]["config"] = json!({"system":fixture.home.join("system")});
    let asked = || fixture.log.lock().unwrap().len();
    let reached = async |count: usize| {
        while asked() < count {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let crash = |mut server: Server| {
        server.process.kill().unwrap();
        server.process.wait().unwrap();
    };
    let notices = |messages: &Value, of: &str| {
        let own = messages.as_array().unwrap().iter();
        let own =
            own.filter(|own| own["metadata"]["notice"] == of || own["metadata"]["source"] == of);
        own.cloned().collect::<Vec<_>>()
    };
    // Those the user stopped and those at rest stay as they are.
    let server = Server::open(&fixture.home, &fixture.config);
    fixture.run(vec![("say", json!("Rested"))]);
    server.prompt("ses_rest", "rest").await;
    server.settle("ses_rest").await;
    fixture.run(vec![("hang", json!({}))]);
    server.prompt("ses_stop", "start").await;
    reached(2).await;
    server.post("session/ses_stop/interrupt", json!({})).await;
    server.settle("ses_stop").await;

    // A command runs in the background when everything is cut off.
    let command = json!({"command":"echo began; sleep 60","background":true});
    fixture.run(vec![("shell", command.clone()), ("say", json!("Building"))]);
    server.prompt("ses_build", "build").await;
    server.settle("ses_build").await;
    let count = asked();
    fixture.run(vec![("hang", json!({}))]);
    server.prompt("ses_work", "work").await;
    reached(count + 1).await;
    crash(server);
    fixture.run(vec![("say", json!("Back")), ("say", json!("Back"))]);
    let server = Server::open(&fixture.home, &fixture.config);
    let build = server.settle("ses_build").await;
    assert_eq!(notices(&build, "restart").len(), 1, "{build}");
    let told = notices(&build, "shell");
    assert_eq!(told.len(), 1, "{build}");
    let text = told[0]["text"].as_str().unwrap();
    assert!(text.contains("(PID "), "{text}");
    let file = text.split(" is in ").nth(1).unwrap();
    let file = file.split(". Start it again").next().unwrap();
    assert_eq!(std::fs::read_to_string(file).unwrap(), "began\n");
    let pid = text.split("(PID ").nth(1).unwrap();
    let pid = pid.split(')').next().unwrap();
    let group = format!("-{pid}");
    let ended = Command::new("/bin/kill").args(["--", &group]).status();
    assert!(ended.unwrap().success());
    let work = server.settle("ses_work").await;
    let told = notices(&work, "restart");
    assert_eq!(told.len(), 1, "{work}");
    assert!(!told[0].to_string().contains("were under way"), "{work}");
    for sid in ["ses_rest", "ses_stop"] {
        let messages = server.settle(sid).await;
        assert_eq!(notices(&messages, "restart").len(), 0, "{messages}");
    }

    // The service is asked to stop: the command stops with it.
    fixture.run(vec![("shell", command), ("say", json!("Building"))]);
    server.prompt("ses_build", "again").await;
    server.settle("ses_build").await;
    drop(server);
    fixture.run(vec![("say", json!("Back"))]);
    let server = Server::open(&fixture.home, &fixture.config);
    let build = server.settle("ses_build").await;
    assert_eq!(notices(&build, "restart").len(), 2, "{build}");
    let told = notices(&build, "shell");
    assert_eq!(told.len(), 2, "{build}");
    let text = told[1]["text"].as_str().unwrap();
    assert!(text.contains("The command was stopped too."), "{text}");

    // The model is told what it was doing, which is not in the conversation yet.
    fixture.run(vec![(
        "shell",
        json!({"command":"echo half > half.txt; until [ -e stop ]; do sleep 0.05; done"}),
    )]);
    server.prompt("ses_act", "act").await;
    while !fixture.project.join("half.txt").exists() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    crash(server);
    fixture.run(vec![("say", json!("Back"))]);
    let server = Server::open(&fixture.home, &fixture.config);
    let act = server.settle("ses_act").await;
    let told = notices(&act, "restart");
    let text = told[0]["text"].as_str().unwrap();
    assert!(
        text.contains("- shell {") && text.contains("echo half"),
        "{text}"
    );
    std::fs::write(fixture.project.join("stop"), "").unwrap();

    // Work that ends the service each time is left to the user.
    let mut server = server;
    let count = asked();
    fixture.run(vec![("hang", json!({}))]);
    server.prompt("ses_work", "crash").await;
    for tries in 1..=4 {
        reached(count + tries).await;
        crash(server);
        fixture.run(vec![("hang", json!({}))]);
        server = Server::open(&fixture.home, &fixture.config);
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(asked(), count + 4);
    let messages = server.settle("ses_work").await;
    assert_eq!(notices(&messages, "restart").len(), 4, "{messages}");
}
