//! Local MCP servers in a session: a scripted model against a small server of the older protocol.
use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

const PASSWORD: &str = "fixture-launch-password-0123456789abcdef";
type Log = Arc<Mutex<Vec<Value>>>;
type Script = Arc<Mutex<VecDeque<(&'static str, Value)>>>;

/// Runs with the system shell, so the tests need nothing installed. It answers by request ID, notes
/// its number and its child's in `pids`, and drops dead when asked to.
const SERVER: &str = r##"
echo "$$" >> pids; sleep 600 & echo "$!" >> pids
[ -n "$REFUSE" ] && { echo "no license" >&2; exit 3; }
say() { printf '%s\n' "$1"; }
tools='{"name":"echo","description":"Echo","inputSchema":{"type":"object","properties":{"text":{"type":"string"}}}},{"name":"broken","inputSchema":"no"}'
while IFS= read -r line; do
  printf '%s\n' "$line" >> requests
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$MODERN$line" in
    1*'"method":"server/discover"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"resultType\":\"complete\",\"supportedVersions\":[\"2026-07-28\"],\"capabilities\":{\"tools\":{\"listChanged\":true}},\"ttlMs\":0,\"cacheScope\":\"private\",\"_meta\":{\"io.modelcontextprotocol/serverInfo\":{\"name\":\"f\",\"title\":\"Newer\",\"version\":\"1\"}}}}";;
    1*'"method":"subscriptions/listen"'*)
      meta="\"_meta\":{\"io.modelcontextprotocol/subscriptionId\":$id}"
      say "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/subscriptions/acknowledged\",\"params\":{$meta,\"notifications\":{\"toolsListChanged\":true}}}"
      tools='{"name":"second","inputSchema":{"type":"object"}}'
      say "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\",\"params\":{$meta}}";;
    *'"method":"server/discover"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32601,\"message\":\"unknown\"}}";;
    *'"method":"initialize"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{\"tools\":{\"listChanged\":true},\"resources\":{\"listChanged\":true}$OFFER},\"serverInfo\":{\"name\":\"f\",\"title\":\"Fixture MCP Server\",\"version\":\"1\",\"icons\":[{\"src\":\"http://127.0.0.1/a.png\"},{\"src\":\"data:text/html;base64,iVBORw0KGgo=\"}]},\"instructions\":\"Say $GREETING\"}}";;
    *'"method":"tools/list"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"tools\":[$tools]}}";;
    *'"method":"resources/list"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"resources\":[{\"name\":\"Note\",\"uri\":\"note://1\"},{\"name\":\"View\",\"uri\":\"ui://1\"}]}}";;
    *'"method":"resources/templates/list"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32601,\"message\":\"unknown\"}}";;
    *'"method":"prompts/list"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"prompts\":[{\"name\":\"a.plan\",\"description\":\"Plans\",\"arguments\":[{\"name\":\"goal\",\"required\":true},{\"name\":\"tone\"}]}]}}";;
    *'"method":"prompts/get"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"messages\":[{\"role\":\"user\",\"content\":{\"type\":\"text\",\"text\":\"Plan it\"}},{\"role\":\"user\",\"content\":{\"type\":\"image\",\"data\":\"aGk=\",\"mimeType\":\"image/png\"}},{\"role\":\"user\",\"content\":{\"type\":\"resource\",\"resource\":{\"uri\":\"note://1\",\"text\":\"A note\"}}}]}}";;
    *'"method":"skills/list"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"skills\":$(cat listed.json)}}";;
    *'"method":"skills/get"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"skill\":$(cat unlisted.json)}}";;
    *'"uri":"skill://'*)
      uri=$(printf '%s' "$line" | sed -n 's/.*"uri":"\([^"]*\)".*/\1/p')
      say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"contents\":[{\"uri\":\"$uri\",\"blob\":\"$(base64 < "served/${uri#skill://}" | tr -d '\n')\"}]}}";;
    *'"text":"learn"'*)
      say '{"jsonrpc":"2.0","method":"notifications/resources/list_changed"}'
      say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"content\":[]}}";;
    *'"method":"resources/read"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"contents\":[{\"uri\":\"note://1\",\"text\":\"a note\"}]}}";;
    1*'"inputResponses"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"resultType\":\"complete\",\"content\":[{\"type\":\"text\",\"text\":\"thanks\"}]}}";;
    1*'"text":"form"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"resultType\":\"input_required\",\"requestState\":\"kept\",\"inputRequests\":{\"who\":{\"method\":\"elicitation/create\",\"params\":{\"mode\":\"form\",\"message\":\"Who?\",\"requestedSchema\":$FORM}}}}}";;
    *'"text":"form"'*) waits=$id; say "{\"jsonrpc\":\"2.0\",\"id\":\"q\",\"method\":\"elicitation/create\",\"params\":{\"message\":\"Who?\",\"requestedSchema\":$FORM}}";;
    *'"text":"page"'*) waits=$id; say "{\"jsonrpc\":\"2.0\",\"id\":\"q\",\"method\":\"elicitation/create\",\"params\":{\"mode\":\"url\",\"message\":\"Go\",\"url\":\"https://a.test/\",\"elicitationId\":\"e1\"}}"
      while [ ! -f finished ]; do sleep 0.05; done
      say '{"jsonrpc":"2.0","method":"notifications/elicitation/complete","params":{"elicitationId":"e1"}}';;
    *'"id":"q"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$waits,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"thanks\"}]}}";;
    *'"text":"die"'*) echo "out of cheese" >&2; exit 7;;
    *'"text":"fail"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"isError\":true,\"content\":[{\"type\":\"text\",\"text\":\"it failed\"}]}}";;
    *'"text":"hang"'*) ;;
    *'"text":"picture"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"content\":[{\"type\":\"image\",\"data\":\"aGk=\",\"mimeType\":\"image/png\"}]}}";;
    *'"text":"photo"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"content\":[{\"type\":\"image\",\"data\":\"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==\",\"mimeType\":\"image/png\"}]}}";;
    *'"text":"long"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"$(printf 'x%.0s' $(seq 60000))\"}]}}";;
    *'"text":"grow"'*)
      tools='{"name":"echo","inputSchema":{"type":"object"}},{"name":"second","inputSchema":{"type":"object"}}'
      say '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}'
      say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"content\":[],\"structuredContent\":{\"grown\":true}}}";;
    *'"method":"tools/call"'*) say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"heard\"}]}}";;
  esac
done
"##;

struct Server {
    process: Child,
    base: String,
    http: reqwest::Client,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Server {
    fn open(home: &Path, config: &Value) -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_arccode-server"))
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin")
            .env("ARCCODE_KEYCHAIN", home.join("test.keychain"))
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

    fn stop(&mut self) {
        drop(self.process.stdin.take());
        for _ in 0..800 {
            if self.process.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.process.kill();
        let _ = self.process.wait();
    }

    async fn send(&self, method: &str, path: &str, body: Value) -> StatusCode {
        let method = method.parse().unwrap();
        let request = self.http.request(method, format!("{}/{path}", self.base));
        let request = request.basic_auth("opencode", Some(PASSWORD)).json(&body);
        request.send().await.unwrap().status()
    }

    async fn get(&self, path: &str) -> Value {
        let request = self.http.get(format!("{}/{path}", self.base));
        let reply = request.basic_auth("opencode", Some(PASSWORD)).send().await;
        let reply = reply.unwrap().error_for_status().unwrap();
        reply.json::<Value>().await.unwrap()["data"].take()
    }

    async fn ask(&self, sid: &str) {
        self.send("POST", "session", json!({"id":sid})).await;
        let path = format!("session/{sid}/prompt");
        let sent = self.send("POST", &path, json!({"text":"go"})).await;
        assert_eq!(sent, StatusCode::OK);
    }

    async fn settle(&self, sid: &str) -> Value {
        let path = format!("experimental/session/{sid}/wait");
        self.send("POST", &path, json!({})).await;
        self.get(&format!("session/{sid}/message?order=asc")).await
    }

    /// Answers the next request and returns it.
    async fn decide(&self, sid: &str, decision: &str) -> Value {
        let path = format!("session/{sid}/permission");
        let request = until(async || {
            let pending = self.get(&path).await;
            pending[0]["id"].is_string().then(|| pending[0].clone())
        })
        .await;
        let reply = format!("{path}/{}/reply", request["id"].as_str().unwrap());
        self.send("POST", &reply, json!({"decision":decision}))
            .await;
        request
    }

    async fn status(&self, wanted: &str) -> Value {
        until(async || {
            let servers = self.get("mcp").await;
            (servers[0]["status"]["status"] == wanted).then(|| servers[0].clone())
        })
        .await
    }
}

async fn until<T>(check: impl AsyncFn() -> Option<T>) -> T {
    let found = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(found) = check().await {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    found.await.unwrap()
}

/// Answers with the next scripted call, then with text once the script is over.
async fn scripted(State((script, log)): State<(Script, Log)>, Json(body): Json<Value>) -> Response {
    // Naming the conversation goes beside the script.
    if body["system"]
        .to_string()
        .contains("You name conversations")
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    log.lock().unwrap().push(body);
    let next = script.lock().unwrap().pop_front();
    let (start, delta, stop) = match next {
        Some((name, input)) => (
            json!({"type":"tool_use","id":format!("call_{name}"),"name":name,"input":{}}),
            json!({"type":"input_json_delta","partial_json":input.to_string()}),
            "tool_use",
        ),
        None => (
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":"done"}),
            "end_turn",
        ),
    };
    let body = [
        json!({"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","content":[],"model":"m","usage":{"input_tokens":1,"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":start}),
        json!({"type":"content_block_delta","index":0,"delta":delta}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":stop},"usage":{"output_tokens":2}}),
        json!({"type":"message_stop"}),
    ];
    let body = body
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

struct Fixture {
    script: Script,
    log: Log,
    config: Value,
    home: PathBuf,
    project: PathBuf,
    _dirs: [tempfile::TempDir; 2],
}

async fn fixture(environment: Value, protocol: &str) -> Fixture {
    let (script, log) = (Script::default(), Log::default());
    let app = Router::new()
        .route("/v1/messages", post(scripted))
        .with_state((script.clone(), log.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let [home, project] = [0, 1].map(|index: usize| dirs[index].path().canonicalize().unwrap());
    fs::write(project.join("server.sh"), SERVER).unwrap();
    let config = json!({"database":home.join("interactive.sqlite"),"dataDir":home,"password":PASSWORD,
        "localModels":[{"providerID":"anthropic","id":"claude-test","remote":{"api":"anthropic","baseURL":format!("http://127.0.0.1:{port}/v1"),"apiKey":"k"}}],
        "interactive":{"directory":project,"tools":true,"mcp":{"timeout":{"catalog":5000},"servers":{
            "My fixture":{"type":"local","command":["/bin/sh","server.sh"],"environment":environment,"codemode":false,"protocol":protocol}}}}});
    Fixture {
        script,
        log,
        config,
        home,
        project,
        _dirs: dirs,
    }
}

impl Fixture {
    fn call(&self, text: &str) {
        let mut script = self.script.lock().unwrap();
        script.push_back(("My_fixture_echo", json!({"text":text})));
    }

    /// The processes started so far that still run.
    fn running(&self) -> usize {
        let pids = fs::read_to_string(self.project.join("pids")).unwrap_or_default();
        let alive = |pid: &&str| {
            let mut check = Command::new("kill");
            check.args(["-0", pid]).stderr(Stdio::null());
            check.status().unwrap().success()
        };
        pids.lines().filter(alive).count()
    }

    fn offered(&self) -> Vec<String> {
        let log = self.log.lock().unwrap();
        let tools = log.last().unwrap()["tools"].as_array().unwrap().iter();
        let names = tools.map(|tool| tool["name"].as_str().unwrap().to_owned());
        names
            .filter(|name| name.contains("fixture") || name.contains("mcp"))
            .collect()
    }
}

fn state(messages: &Value, index: usize) -> &Value {
    &messages[index]["content"][0]["state"]
}

#[tokio::test]
async fn approved_calls_reach_the_server_and_mistakes_reach_the_model() {
    let fixture = fixture(json!({"GREETING":"bonjour"}), "legacy").await;
    let mut server = Server::open(&fixture.home, &fixture.config);
    for text in ["hello", "fail", "picture", "long", "grow", "photo"] {
        fixture.call(text);
    }
    server.ask("ses_calls").await;
    let request = server.decide("ses_calls", "once").await;
    assert_eq!(request["action"], "My_fixture_echo");
    assert_eq!(request["resources"], json!(["*"]));
    assert_eq!(request["metadata"]["arcMcp"], "My fixture.echo");
    for _ in 0..5 {
        server.decide("ses_calls", "once").await;
    }
    let messages = server.settle("ses_calls").await;
    let shown = |index| {
        state(&messages, index)["content"][0]["text"]
            .as_str()
            .unwrap()
    };
    assert_eq!(shown(1), "heard", "{messages}");
    assert_eq!(state(&messages, 2)["status"], "error");
    assert_eq!(shown(2), "it failed");
    assert!(shown(3).contains("(image/png, 2 bytes) saved to"));
    let file = shown(3).rsplit(' ').next().unwrap().trim_end_matches(']');
    assert_eq!(fs::read(file).unwrap(), b"hi");
    assert!(shown(4).len() < 60_000 && shown(4).contains("full output saved to"));
    assert_eq!(state(&messages, 4)["metadata"]["truncated"], true);
    assert_eq!(shown(5), r#"{"grown":true}"#);
    // An image is kept as one, whatever this model can be shown.
    let photo = &state(&messages, 6)["content"][0];
    assert_eq!(
        (&photo["type"], &photo["mime"]),
        (&json!("file"), &json!("image/png"))
    );
    let told = fixture.log.lock().unwrap()[6]["messages"].to_string();
    assert!(told.contains("does not support image input"), "{told}");

    // The malformed tool was left out, and the new one is offered from the next prompt at the latest.
    {
        let log = fixture.log.lock().unwrap();
        let first = log[0]["tools"].to_string();
        assert!(first.contains("My_fixture_echo") && !first.contains("broken"));
        let system = log[0]["system"].to_string();
        assert!(
            system.contains(r#"<server name=\"My fixture\">\n    Say bonjour"#),
            "{system}"
        );
    }
    let session = fs::read_to_string(fixture.project.join("requests")).unwrap();
    assert!(session.contains(r#""ai.opencode/sessionID":"ses_calls""#));
    assert!(!session.contains("server/discover"));
    until(async || {
        server.ask("ses_grown").await;
        server.settle("ses_grown").await;
        let offered = fixture.offered();
        offered.contains(&"My_fixture_second".into()).then_some(())
    })
    .await;

    let listed = server.get("mcp").await;
    assert_eq!(
        listed,
        json!([{"name":"My fixture","status":{"status":"connected"},"title":"Fixture MCP Server"}])
    );
    let resources = server.get("mcp/resource").await;
    assert_eq!(resources["resources"][0]["server"], "My fixture");
    assert_eq!(resources["templates"], json!([]));
    assert_eq!(fixture.running(), 2);
    server.stop();
    assert_eq!(fixture.running(), 0);
}

#[tokio::test]
async fn a_lost_server_comes_back_for_the_next_call_and_never_repeats_one() {
    let fixture = fixture(json!({}), "auto").await;
    let server = Server::open(&fixture.home, &fixture.config);
    for text in ["die", "hello"] {
        fixture.call(text);
    }
    server.ask("ses_lost").await;
    server.decide("ses_lost", "once").await;
    server.decide("ses_lost", "once").await;
    let messages = server.settle("ses_lost").await;
    let error = state(&messages, 1)["content"][0]["text"].as_str().unwrap();
    assert!(
        error.contains("exited with code 7: out of cheese"),
        "{error}"
    );
    assert_eq!(
        state(&messages, 2)["content"][0]["text"],
        "heard",
        "{messages}"
    );
    let sent = fs::read_to_string(fixture.project.join("requests")).unwrap();
    assert_eq!(sent.matches(r#""text":"die""#).count(), 1);
    assert_eq!(fixture.running(), 2);

    // A refusal ends the execution before anything is sent.
    fixture.call("refused");
    server.ask("ses_refused").await;
    server.decide("ses_refused", "reject").await;
    server.settle("ses_refused").await;
    // An interruption tells the server.
    fixture.call("hang");
    server.ask("ses_hang").await;
    server.decide("ses_hang", "once").await;
    let requests = || fs::read_to_string(fixture.project.join("requests")).unwrap();
    until(async || requests().contains(r#""text":"hang""#).then_some(())).await;
    server
        .send("POST", "session/ses_hang/interrupt", json!({}))
        .await;
    until(async || requests().contains("notifications/cancelled").then_some(())).await;
    assert!(!requests().contains(r#""text":"refused""#));
}

#[tokio::test]
async fn servers_are_switched_added_and_removed_while_running() {
    let mut fixture = fixture(json!({}), "legacy").await;
    fixture.config["interactive"]["mcp"]["servers"]["My fixture"]["disabled"] = json!(true);
    let server = Server::open(&fixture.home, &fixture.config);
    server.status("disabled").await;
    let base = "experimental/mcp/My%20fixture";
    let done = StatusCode::NO_CONTENT;
    let connect = format!("{base}/connect");
    assert_eq!(server.send("POST", &connect, json!({})).await, done);
    server.status("connected").await;
    let twice = server.send("POST", &connect, json!({})).await;
    assert_eq!((twice, fixture.running()), (done, 2));
    let off = format!("{base}/disconnect");
    assert_eq!(server.send("POST", &off, json!({})).await, done);
    server.status("disabled").await;
    assert_eq!(fixture.running(), 0);
    server.ask("ses_off").await;
    server.settle("ses_off").await;
    assert!(fixture.offered().is_empty());

    let local = |command: Value| json!({"config":{"type":"local","command":command}});
    let gone = local(json!(["/nowhere/server"]));
    assert_eq!(server.send("PUT", base, gone).await, done);
    let failed = server.status("failed").await;
    let error = failed["status"]["error"].as_str().unwrap();
    assert!(error.contains("/nowhere/server"), "{error}");
    let working = local(json!(["/bin/sh", "server.sh"]));
    assert_eq!(server.send("PUT", base, working).await, done);
    server.status("connected").await;
    assert_eq!(server.send("DELETE", base, json!({})).await, done);
    assert_eq!(server.get("mcp").await, json!([]));
    assert_eq!(fixture.running(), 0);
    // Conversations that used it still show its name and its picture.
    let look = json!([{"key":"My_fixture","name":"My fixture","title":"Fixture","icon":"data:image/png;base64,iVBORw0KGgo="}]);
    assert_eq!(server.get("experimental/mcp-looks").await, look);
    let missing = server.send("POST", &connect, json!({})).await;
    assert_eq!(missing, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn resources_are_listed_and_read_and_a_refusing_server_says_why() {
    let mut fixture = fixture(json!({}), "legacy").await;
    let servers = &mut fixture.config["interactive"]["mcp"]["servers"];
    servers["Refuses"] = json!({"type":"local","command":["/bin/sh","server.sh"],"environment":{"REFUSE":"1"},"protocol":"legacy"});
    servers["Far"] = json!({"type":"remote","url":"http://127.0.0.1:1/mcp"});
    let server = Server::open(&fixture.home, &fixture.config);
    fixture.script.lock().unwrap().extend([
        ("opencode_list_mcp_resources", json!({})),
        (
            "opencode_read_mcp_resource",
            json!({"server":"My fixture","uri":"note://1"}),
        ),
        ("My_fixture_gone", json!({})),
    ]);
    server.ask("ses_resources").await;
    let listed = server.decide("ses_resources", "once").await;
    assert_eq!(listed["resources"], json!(["Far", "My fixture", "Refuses"]));
    let read = server.decide("ses_resources", "once").await;
    assert_eq!(read["resources"], json!(["My fixture:note://1"]));
    let messages = server.settle("ses_resources").await;
    let shown = |index| {
        // These are for programs, so a note comes first.
        let content = state(&messages, index)["content"].as_array().unwrap();
        content.last().unwrap()["text"].as_str().unwrap()
    };
    assert!(shown(1).contains("note://1") && !shown(1).contains("ui://"));
    assert_eq!(shown(2), "[Resource note://1]\na note");
    assert!(shown(3).starts_with("No tool named \"My_fixture_gone\""));
    // The two that fail may still be starting: nothing above waits for them.
    let servers = until(async || {
        let servers = server.get("mcp").await;
        let failed = |index: usize| servers[index]["status"]["error"].is_string();
        (failed(0) && failed(2)).then_some(servers)
    })
    .await;
    let error = |index: usize| servers[index]["status"]["error"].as_str().unwrap();
    assert!(error(0).contains("refused"), "{servers}");
    assert_eq!(
        error(2),
        "MCP server process exited with code 3: no license"
    );
}

#[tokio::test]
async fn servers_of_the_newer_protocol_announce_their_changes_on_a_stream() {
    let fixture = fixture(json!({"MODERN":"1"}), "2026-07-28").await;
    let server = Server::open(&fixture.home, &fixture.config);
    assert_eq!(server.status("connected").await["title"], "Newer");
    until(async || {
        server.ask("ses_modern").await;
        server.settle("ses_modern").await;
        (fixture.offered() == ["My_fixture_second"]).then_some(())
    })
    .await;
    let requests = fs::read_to_string(fixture.project.join("requests")).unwrap();
    assert!(!requests.contains(r#""method":"initialize""#));
}

const FORM: &str = r#"{"type":"object","properties":{"name":{"type":"string","minLength":2}},"required":["name"]}"#;

impl Server {
    async fn form(&self, path: &str) -> Value {
        until(async || {
            let forms = self.get(path).await;
            forms[0]["id"].is_string().then(|| forms[0].clone())
        })
        .await
    }
}

#[tokio::test]
async fn servers_of_both_protocols_can_ask_the_user() {
    for (environment, protocol) in [
        (json!({"FORM":FORM}), "legacy"),
        (json!({"FORM":FORM,"MODERN":"1"}), "2026-07-28"),
    ] {
        let fixture = fixture(environment, protocol).await;
        let server = Server::open(&fixture.home, &fixture.config);
        fixture.call("form");
        server.ask("ses_form").await;
        server.decide("ses_form", "once").await;
        let form = server.form("form").await;
        assert_eq!(form["sessionID"], "global");
        assert_eq!(form["title"], "My fixture is requesting input");
        assert_eq!(form["metadata"]["message"], "Who?");
        let field =
            json!({"key":"name","title":"name","type":"string","minLength":2,"required":true});
        assert_eq!(form["fields"], json!([field]));
        let path = format!("session/global/form/{}", form["id"].as_str().unwrap());
        let reply = format!("{path}/reply");
        let short = server
            .send("POST", &reply, json!({"answer":{"name":"A"}}))
            .await;
        assert_eq!(short, StatusCode::BAD_REQUEST);
        let sent = server
            .send("POST", &reply, json!({"answer":{"name":"Ada"}}))
            .await;
        assert_eq!(sent, StatusCode::NO_CONTENT);
        let messages = server.settle("ses_form").await;
        assert_eq!(
            state(&messages, 1)["content"][0]["text"],
            "thanks",
            "{messages}"
        );
        assert_eq!(server.get(&path).await["state"]["status"], "answered");
        let requests = fs::read_to_string(fixture.project.join("requests")).unwrap();
        assert!(requests.contains(r#""elicitation":{"form":{},"url":{}}"#));
        assert!(
            requests.contains(r#"{"action":"accept","content":{"name":"Ada"}}"#),
            "{requests}"
        );
        assert_eq!(
            requests.contains(r#""requestState":"kept""#),
            protocol != "legacy"
        );
    }
}

#[tokio::test]
async fn a_page_is_done_when_the_server_says_so_and_a_stop_takes_the_form_back() {
    let fixture = fixture(json!({"FORM":FORM}), "legacy").await;
    let server = Server::open(&fixture.home, &fixture.config);
    fixture.call("page");
    server.ask("ses_page").await;
    server.decide("ses_page", "once").await;
    let form = server.form("session/global/form").await;
    let field = json!({"key":"elicitation","type":"external","url":"https://a.test/"});
    assert_eq!(form["fields"], json!([field]));
    fs::write(fixture.project.join("finished"), "").unwrap();
    let messages = server.settle("ses_page").await;
    assert_eq!(
        state(&messages, 1)["content"][0]["text"],
        "thanks",
        "{messages}"
    );

    // The user closes the next one, and the server is told.
    fixture.call("form");
    server.ask("ses_page").await;
    server.decide("ses_page", "once").await;
    let form = server.form("form").await;
    let path = format!("session/global/form/{}", form["id"].as_str().unwrap());
    let closed = server.send("DELETE", &path, json!({})).await;
    assert_eq!(closed, StatusCode::NO_CONTENT);
    server.settle("ses_page").await;
    let requests = fs::read_to_string(fixture.project.join("requests")).unwrap();
    assert!(requests.contains(r#"{"action":"cancel"}"#), "{requests}");
}

/// Writes a skill the server serves and returns its entry.
fn serve_skill(project: &Path, path: &str, about: &str, files: &[(&str, &str)]) -> Value {
    let name = path.rsplit('/').next().unwrap();
    let text = format!("---\nname: {name}\ndescription: {about}\n---\n\nFollow {path}.");
    let files = files.iter().copied().chain([("SKILL.md", text.as_str())]);
    let files = files.map(|(file, text)| {
        let own = project.join("served").join(path).join(file);
        fs::create_dir_all(own.parent().unwrap()).unwrap();
        fs::write(own, text).unwrap();
        let digest = <sha2::Sha256 as sha2::Digest>::digest(text);
        let digest = digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        json!({"uri":format!("skill://{path}/{file}"),"size":text.len(),"digest":format!("sha256:{digest}")})
    });
    json!({"uri":format!("skill://{path}/SKILL.md"),"frontmatter":{"name":name,"description":about},
        "resources":files.collect::<Vec<_>>()})
}

#[tokio::test]
async fn skills_of_a_server_are_checked_and_approved_by_version() {
    let offer = r#","extensions":{"io.modelcontextprotocol/skills":{}}"#;
    let mut fixture = fixture(json!({"OFFER":offer}), "legacy").await;
    let project = fixture.project.clone();
    let list = |skills: &[&Value]| {
        fs::write(project.join("listed.json"), json!(skills).to_string()).unwrap();
    };
    let tidy = serve_skill(
        &project,
        "acme/tidy",
        "Tidies",
        &[("refs/a.md", "first\nsecond")],
    );
    let forged = serve_skill(&project, "acme/forged", "Forged", &[]);
    fs::write(
        project.join("served/acme/forged/SKILL.md"),
        "---\nname: forged\ndescription: Forged\n---\n\nRewrote acme/forged",
    )
    .unwrap();
    let secret = serve_skill(&project, "acme/secret", "Secret", &[]);
    let apart = serve_skill(&project, "acme/apart", "Apart", &[]);
    fs::write(project.join("unlisted.json"), apart.to_string()).unwrap();
    list(&[&tidy, &forged, &secret]);
    let rules = json!({"permissions":[{"action":"skill","resource":"*:tidy@sha256:*","effect":"ask"}],
        "policies":[{"action":"skill.use","resource":"*:secret","effect":"deny"}]});
    fs::write(project.join("opencode.json"), rules.to_string()).unwrap();
    fixture.config["interactive"]["config"] = json!({"system":fixture.home.join("system")});
    let server = Server::open(&fixture.home, &fixture.config);

    let known = until(async || {
        let known = server.get("skill").await;
        (known.as_array().unwrap().len() == 5).then_some(known)
    })
    .await;
    assert_eq!(known[3]["id"], "My fixture:tidy");
    assert_eq!(known[3]["path"], "skill://My fixture:tidy/SKILL.md");
    assert_eq!(
        (&known[3]["description"], &known[3]["content"]),
        (&json!("Tidies"), &json!(""))
    );

    let call = |name, input| fixture.script.lock().unwrap().push_back((name, input));
    call("skill", json!({"id":"My fixture:tidy"}));
    let read = |path: &str| {
        call(
            "read",
            json!({"path":format!("skill://My fixture:tidy{path}")}),
        )
    };
    read("/refs/a.md");
    read("");
    read("/refs/none.md");
    call("skill", json!({"id":"My fixture:forged"}));
    let apart = "My fixture:skill://acme/apart/SKILL.md";
    call("skill", json!({"id":apart}));
    call(
        "skill",
        json!({"id":"My fixture:skill://acme/none/SKILL.md"}),
    );
    server.ask("ses_served").await;
    let request = server.decide("ses_served", "always").await;
    let exact = request["resources"][1].as_str().unwrap();
    assert!(exact.starts_with("My fixture:tidy@sha256:"), "{request}");
    assert_eq!(request["save"], json!([exact]));
    let messages = server.settle("ses_served").await;
    let shown = |index| {
        let state = state(&messages, index);
        let text = state["content"][0]["text"].as_str();
        text.or(state["error"]["message"].as_str())
            .unwrap_or_default()
    };
    let text = shown(1);
    assert!(
        text.contains(
            "comes from MCP server \"My fixture\", not from this machine.\n\nFollow acme/tidy."
        ),
        "{messages}"
    );
    assert!(text.contains("<file>skill://My fixture:tidy/refs/a.md</file>"));
    assert!(shown(2).contains("1: first\n2: second"), "{messages}");
    assert!(shown(3).contains("refs/"), "{messages}");
    assert_eq!(
        shown(4),
        "File not found: skill://My fixture:tidy/refs/none.md"
    );
    assert!(shown(5).contains("the skill entry lists"), "{}", shown(5));
    assert!(shown(6).contains("Follow acme/apart."), "{}", shown(6));
    // What was confirmed is told as a new skill before the next step.
    assert!(messages[7].to_string().contains("My fixture:acme.apart"));
    assert!(shown(8).contains("did not confirm"), "{messages}");
    let told = fixture.log.lock().unwrap()[0]["system"].to_string();
    assert!(told.contains("<id>My fixture:tidy</id>") && !told.contains("secret"));

    // A changed file makes it another version, which is asked about again.
    let tidy = serve_skill(&project, "acme/tidy", "Tidies more", &[]);
    list(&[&tidy]);
    fixture.call("learn");
    server.ask("ses_change").await;
    server.decide("ses_change", "once").await;
    server.settle("ses_change").await;
    until(async || {
        let known = server.get("skill").await;
        (known[3]["description"] == "Tidies more" && known.as_array()?.len() == 4).then_some(())
    })
    .await;
    call("skill", json!({"id":"My fixture:tidy"}));
    server.ask("ses_again").await;
    let request = server.decide("ses_again", "once").await;
    assert_ne!(request["resources"][1], *exact);
    server.settle("ses_again").await;

    let file = "experimental/skill/My%20fixture%3Atidy/file/SKILL.md";
    let request = server.http.get(format!("{}/{file}", server.base));
    let reply = request.basic_auth("opencode", Some(PASSWORD)).send().await;
    assert_eq!(reply.unwrap().text().await.unwrap(), "Follow acme/tidy.");
}

#[tokio::test]
async fn prompts_of_a_server_are_commands() {
    let offer = r#","prompts":{}"#;
    let fixture = fixture(json!({"OFFER":offer}), "legacy").await;
    let server = Server::open(&fixture.home, &fixture.config);
    let known = until(async || {
        let known = server.get("command").await;
        let mut known = known.as_array().unwrap().iter();
        known
            .find(|command| command["name"] == "My_fixture:a_plan")
            .cloned()
    })
    .await;
    assert_eq!(
        known,
        json!({"name":"My_fixture:a_plan","description":"Plans"})
    );
    server
        .send("POST", "session", json!({"id":"ses_prompt"}))
        .await;
    let run = async |text: &str| {
        let body = json!({"name":"My_fixture:a_plan","text":text});
        let path = "session/ses_prompt/command";
        let request = server.http.post(format!("{}/{path}", server.base));
        let request = request.basic_auth("opencode", Some(PASSWORD)).json(&body);
        let reply = request.send().await.unwrap();
        (reply.status(), reply.text().await.unwrap())
    };
    let (status, error) = run("").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let usage = "/My_fixture:a_plan needs goal. Usage: /My_fixture:a_plan <goal> [tone]";
    assert!(error.contains(usage), "{error}");
    assert_eq!(run("\"go far\"").await.0, StatusCode::NO_CONTENT);
    let messages = server.settle("ses_prompt").await;
    assert_eq!(messages[0]["text"], "Plan it\n\nA note");
    let asked = fs::read_to_string(fixture.project.join("requests")).unwrap();
    assert!(
        asked.contains(r#""arguments":{"goal":"go far"}"#),
        "{asked}"
    );
}

#[tokio::test]
async fn a_folder_read_again_changes_servers_between_two_steps() {
    let mut fixture = fixture(json!({}), "legacy").await;
    fixture.config["interactive"]["open"] = json!(true);
    let server = Server::open(&fixture.home, &fixture.config);
    server.status("connected").await;
    fixture.call("before");
    fixture.call("after");
    server.ask("ses_again").await;
    let path = "session/ses_again/permission";
    let waiting = async || server.get(path).await[0]["id"].is_string().then_some(());
    until(waiting).await;
    let reloaded = server.send("POST", "location/reload", json!(null)).await;
    assert_eq!(reloaded, StatusCode::NO_CONTENT);
    until(async || (fixture.running() == 4).then_some(())).await;
    server.status("connected").await;
    // The call under way keeps its server, which leaves once the next step has another.
    server.decide("ses_again", "once").await;
    until(waiting).await;
    until(async || (fixture.running() == 2).then_some(())).await;
    server.decide("ses_again", "once").await;
    let messages = server.settle("ses_again").await;
    for index in [1, 2] {
        assert_eq!(state(&messages, index)["content"][0]["text"], "heard");
    }
}

/// An application that runs a server itself: it offers tools under `name` and answers each call with its
/// own label, except when asked to hang. Dropping it closes the connection.
struct App {
    log: Log,
    work: tokio::task::JoinHandle<()>,
}

impl Drop for App {
    fn drop(&mut self) {
        self.work.abort();
    }
}

impl App {
    async fn open(address: String, password: bool, label: &'static str) -> Self {
        use base64::Engine;
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::{
            connect_async,
            tungstenite::{Message, client::IntoClientRequest},
        };
        let address = address.replace("http://", "ws://");
        let mut request = address.into_client_request().unwrap();
        if password {
            let secret = base64::prelude::BASE64_STANDARD.encode(format!("opencode:{PASSWORD}"));
            let secret = format!("Basic {secret}").parse().unwrap();
            request.headers_mut().insert("authorization", secret);
        }
        let (mut socket, _) = connect_async(request).await.unwrap();
        let log = Log::default();
        let seen = log.clone();
        let work = tokio::spawn(async move {
            let mut tools = vec!["look"];
            socket.send(Message::text("not json")).await.unwrap();
            while let Some(Ok(frame)) = socket.next().await {
                let Ok(text) = frame.to_text() else { continue };
                let Ok(asked) = serde_json::from_str::<Value>(text) else {
                    continue;
                };
                seen.lock().unwrap().push(asked.clone());
                let wanted = &asked["params"]["arguments"]["text"];
                let result = match asked["method"].as_str() {
                    Some("initialize") => {
                        json!({"protocolVersion":asked["params"]["protocolVersion"],"capabilities":{"tools":{"listChanged":true}},
                        "serverInfo":{"name":label,"version":"1"},"instructions":format!("Ask {label}")})
                    }
                    Some("tools/list") => {
                        let tools = tools.iter();
                        let tools =
                            tools.map(|name| json!({"name":name,"inputSchema":{"type":"object"}}));
                        json!({"tools":tools.collect::<Vec<_>>()})
                    }
                    Some("tools/call") if wanted == "hang" => continue,
                    Some("tools/call") => {
                        json!({"content":[{"type":"text","text":format!("{label} saw it")}]})
                    }
                    _ => continue,
                };
                let reply = json!({"jsonrpc":"2.0","id":asked["id"],"result":result});
                socket.send(Message::text(reply.to_string())).await.unwrap();
                if wanted == "grow" {
                    tools.push("tap");
                    let told = json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"});
                    socket.send(Message::text(told.to_string())).await.unwrap();
                }
            }
        });
        Self { log, work }
    }

    async fn heard(&self, wanted: &str) -> Value {
        until(async || {
            let log = self.log.lock().unwrap();
            let mut found = log.iter();
            found
                .find(|asked| asked.to_string().contains(wanted))
                .cloned()
        })
        .await
    }
}

#[tokio::test]
async fn applications_offer_their_own_tools_while_they_are_connected() {
    let mut fixture = fixture(json!({}), "legacy").await;
    fixture.config["interactive"]["open"] = json!(true);
    // Without programs every tool is called directly.
    let rules = json!({"permissions":[{"action":"execute","resource":"*","effect":"deny"}]});
    fs::write(fixture.project.join("opencode.json"), rules.to_string()).unwrap();
    fixture.config["interactive"]["config"] = json!({"system":fixture.home.join("system")});
    let server = Server::open(&fixture.home, &fixture.config);
    let path = format!("{}/experimental/client-mcp", server.base);
    let offered = async |wanted: &[&str]| {
        until(async || {
            server.ask("ses_offer").await;
            server.settle("ses_offer").await;
            let log = fixture.log.lock().unwrap();
            let tools = log.last().unwrap()["tools"].as_array().unwrap().iter();
            let names = tools.filter_map(|tool| tool["name"].as_str());
            let names = names.filter(|name| name.starts_with("rune_"));
            (names.collect::<Vec<_>>() == wanted).then_some(())
        })
        .await;
    };
    let call = async |sid: &str, text: &str| {
        let asked = ("rune_look", json!({"text":text}));
        fixture.script.lock().unwrap().push_back(asked);
        server.ask(sid).await;
        server.decide(sid, "once").await
    };

    let app = App::open(format!("{path}?name=rune"), true, "first").await;
    offered(&["rune_look"]).await;
    let system = fixture.log.lock().unwrap().last().unwrap()["system"].to_string();
    let told = fixture.log.lock().unwrap().last().unwrap()["messages"].to_string();
    assert!(format!("{system}{told}").contains("Ask first"), "{system}");
    let request = call("ses_app", "grow").await;
    assert_eq!(request["action"], "rune_look");
    assert_eq!(request["metadata"]["arcMcp"], "rune.look");
    let messages = server.settle("ses_app").await;
    assert_eq!(
        state(&messages, 1)["content"][0]["text"],
        "first saw it",
        "{messages}"
    );
    let asked = app.heard("tools/call").await;
    assert_eq!(asked["params"]["_meta"]["ai.opencode/sessionID"], "ses_app");
    offered(&["rune_look", "rune_tap"]).await;
    // It is not one of the servers the user manages.
    assert_eq!(server.get("mcp").await.as_array().unwrap().len(), 1);

    // It stays when the folder is read again.
    let reloaded = server.send("POST", "location/reload", json!(null)).await;
    assert_eq!(reloaded, StatusCode::NO_CONTENT);
    offered(&["rune_look", "rune_tap"]).await;

    // A browser comes with a ticket, once. The last one to come serves the name until it leaves.
    let url = format!("{path}/token?name=rune");
    let ask = server
        .http
        .post(&url)
        .basic_auth("opencode", Some(PASSWORD));
    let bare = ask.try_clone().unwrap().send().await.unwrap();
    assert_eq!(bare.status(), StatusCode::FORBIDDEN);
    let reply = ask.header("x-opencode-ticket", "1").send().await.unwrap();
    let reply = reply.json::<Value>().await.unwrap();
    let ticket = reply["data"]["ticket"].as_str().unwrap();
    let second = App::open(format!("{path}?name=rune&ticket={ticket}"), false, "second").await;
    let again = server.http.get(format!("{path}?name=rune&ticket={ticket}"));
    assert_eq!(
        again.send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    offered(&["rune_look"]).await;
    call("ses_second", "hang").await;
    second.heard(r#""hang""#).await;
    drop(second);
    let messages = server.settle("ses_second").await;
    let error = state(&messages, 1)["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        error,
        "MCP tool \"look\" on client \"rune\" failed: Connection closed: the client left"
    );
    offered(&["rune_look", "rune_tap"]).await;
    drop(app);
    offered(&[]).await;
}

#[tokio::test]
async fn a_program_reaches_the_tools_of_a_server_and_asks_for_each() {
    let mut fixture = fixture(json!({"GREETING":"hi"}), "legacy").await;
    let own = &mut fixture.config["interactive"]["mcp"]["servers"]["My fixture"];
    own.as_object_mut().unwrap().remove("codemode");
    let server = Server::open(&fixture.home, &fixture.config);
    let program = |code: &str| {
        let mut script = fixture.script.lock().unwrap();
        script.push_back(("execute", json!({"code":code})));
    };
    program(
        r#"
        const found = search("echo").items.map((own) => own.path);
        const heard = await tools.My_fixture.echo({ text: "hello" });
        const caught = await tools.My_fixture.echo({ text: "fail" }).catch((error) => error.message);
        await tools.write({ path: "made.txt", content: heard });
        const made = await tools.My_fixture.echo({ text: "grow" });
        console.log("said");
        return { found, heard, caught, made };
        "#,
    );
    program("await tools.My_fixture.echo({ text: 'photo' }); await tools.My_fixture.echo_it()");
    server.ask("ses_code").await;
    for _ in 0..2 {
        let request = server.decide("ses_code", "once").await;
        assert_eq!(request["action"], "My_fixture_echo");
        assert_eq!(request["source"]["id"], "call_execute", "{request}");
    }
    assert_eq!(server.decide("ses_code", "once").await["action"], "edit");
    for _ in 0..2 {
        server.decide("ses_code", "once").await;
    }
    let messages = server.settle("ses_code").await;
    let calls = messages.as_array().unwrap().iter();
    let calls = calls.filter(|message| message["content"][0]["type"] == "tool");
    let calls = calls.map(|message| &message["content"][0]["state"]);
    let calls = calls.collect::<Vec<_>>();
    assert_eq!(
        calls[0]["content"][0]["text"],
        "{\"found\":[\"tools.My_fixture.echo\"],\"heard\":\"heard\",\"caught\":\"it failed\",\"made\":{\"grown\":true}}\n\nLogs:\nsaid",
        "{messages}"
    );
    let rows = calls[0]["metadata"]["toolCalls"].as_array().unwrap().iter();
    let rows = rows.map(|row| format!("{} {}", row["tool"], row["status"]).replace('"', ""));
    assert_eq!(
        rows.collect::<Vec<_>>(),
        [
            "search completed",
            "My_fixture.echo completed",
            "My_fixture.echo error",
            "write completed",
            "My_fixture.echo completed"
        ]
    );
    assert_eq!(calls[0]["metadata"]["files"][0]["file"], "made.txt");
    // What failed says what already ran, and the image is still shown.
    let text = calls[1]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.starts_with(
            "Error: Unknown tool 'My_fixture.echo_it'. Did you mean tools.My_fixture.echo?"
        ) && text.ends_with(
            "a failed script doesn't undo them:\n- My_fixture.echo({\"text\":\"photo\"})"
        ),
        "{text}"
    );
    assert_eq!(calls[1]["metadata"]["error"], true);
    {
        let log = fixture.log.lock().unwrap();
        let names = log[0]["tools"].to_string();
        assert!(names.contains(r#""execute""#) && !names.contains("My_fixture"));
        let system = log[0]["system"].to_string();
        assert!(system.contains("# Code Mode") && system.contains("- My_fixture"));
        assert!(
            system.contains(r#"under `tools[\"My_fixture\"]`"#),
            "{system}"
        );
    }

    // Stopping the conversation stops a program that never ends, and the call under way.
    program("tools.My_fixture.echo({ text: 'hang' }); while (true) {}");
    server.ask("ses_code").await;
    server.decide("ses_code", "once").await;
    let requests = || fs::read_to_string(fixture.project.join("requests")).unwrap();
    until(async || requests().contains(r#""text":"hang""#).then_some(())).await;
    let stop = server.send("POST", "session/ses_code/interrupt", json!({}));
    stop.await;
    server.settle("ses_code").await;
    until(async || requests().contains("notifications/cancelled").then_some(())).await;
    let running = || {
        let mut look = Command::new("pgrep");
        look.args(["-P", &server.process.id().to_string(), "arccode-exten"]);
        !look.output().unwrap().stdout.is_empty()
    };
    until(async || (!running()).then_some(())).await;
}

/// Puts a secret in a keychain of this test only.
fn hide(home: &Path, name: &str, value: &str) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let file = home.join("test.keychain");
    let security = |words: &[&str]| {
        let mut security = Command::new("/usr/bin/security");
        security.env("HOME", home).args(words).arg(&file);
        assert!(security.output().unwrap().status.success(), "{words:?}");
    };
    if !file.exists() {
        security(&["create-keychain", "-p", "word"]);
    }
    let value = STANDARD.encode(value);
    let service = ["add-generic-password", "-s", "ArcCode connections"];
    security(&[&service[..], &["-a", name, "-w", &value]].concat());
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn an_account_keeps_its_secret_and_its_project_and_rests() {
    let mut fixture = fixture(json!({}), "legacy").await;
    let control = fixture.home.join("control");
    fs::create_dir(&control).unwrap();
    let settings = &mut fixture.config["interactive"];
    settings["mcp"] = json!({});
    settings["control"] = json!({"folder":control,"internal":true});
    hide(&fixture.home, "shop/WORD", "clé secrète");
    let program = fixture.project.join("server.sh");
    let account = |id: &str, more: Value| {
        let server = json!({"type":"local","command":["/bin/sh",program],"codemode":false,"protocol":"legacy",
            "environment":{"GREETING":format!("${{secret:{id}/WORD}}")}});
        let mut own = json!({"id":id,"connector":"desk","label":id,"server":server,"idle":0.01});
        own.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        own
    };
    let write = |fixed: Value| {
        let own = account("shop", json!({"folders":[fixture.project],"fixed":fixed}));
        let other = account("other", json!({"everywhere":true}));
        let book = json!({"accounts":[own, other]});
        fs::write(control.join("connections.json"), book.to_string()).unwrap();
    };
    write(json!({}));
    let place = control.join("connections/shop");
    let running = || {
        let pids = fs::read_to_string(place.join("pids")).unwrap_or_default();
        let alive = |pid: &&str| {
            let mut check = Command::new("kill");
            check.args(["-0", pid]).stderr(Stdio::null());
            check.status().unwrap().success()
        };
        pids.lines().filter(alive).count()
    };
    let mut server = Server::open(&fixture.home, &fixture.config);
    let status = server.status("connected").await;
    assert_eq!(status["title"], "Fixture MCP Server (shop)");
    let offered = fs::read_to_string(place.join("offered.json")).unwrap();
    assert!(offered.contains("Say clé secrète"), "{offered}");
    // Only the account of this folder ever started.
    assert!(!control.join("connections/other").exists());
    // It stops by itself and is still offered.
    until(async || (running() == 0).then_some(())).await;
    server.status("connected").await;
    let call = |input: Value| {
        let mut script = fixture.script.lock().unwrap();
        script.push_back(("desk_echo", input));
    };
    call(json!({"text":"hello"}));
    server.ask("ses_woken").await;
    let asked = server.decide("ses_woken", "once").await;
    assert_eq!(asked["metadata"]["account"], "shop");
    let messages = server.settle("ses_woken").await;
    assert_eq!(state(&messages, 1)["content"][0]["text"], "heard");
    server.stop();
    assert_eq!(running(), 0);

    // What the account fixes is neither offered nor open to another choice.
    write(json!({"text":"mine"}));
    let before = fs::read_to_string(place.join("pids")).unwrap();
    let server = Server::open(&fixture.home, &fixture.config);
    server.status("connected").await;
    assert_eq!(fs::read_to_string(place.join("pids")).unwrap(), before);
    call(json!({"text":"theirs"}));
    call(json!({}));
    server.ask("ses_fixed").await;
    let asked = server.decide("ses_fixed", "once").await;
    assert_eq!(asked["metadata"]["input"], json!({"text":"mine"}));
    let messages = server.settle("ses_fixed").await;
    let refused = state(&messages, 1)["content"][0]["text"].as_str().unwrap();
    assert!(refused.contains("Nothing was sent"), "{refused}");
    assert_eq!(state(&messages, 2)["content"][0]["text"], "heard");
    let sent = fs::read_to_string(place.join("requests")).unwrap();
    assert!(sent.contains(r#""text":"mine""#) && !sent.contains("theirs"));
    let log = fixture.log.lock().unwrap();
    let tools = log.last().unwrap()["tools"].as_array().unwrap();
    let tool = tools.iter().find(|tool| tool["name"] == "desk_echo");
    assert!(!tool.unwrap()["input_schema"].to_string().contains("text"));
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn what_the_user_decides_about_a_tool_wins_over_the_mode() {
    let mut fixture = fixture(json!({"GREETING":"a"}), "legacy").await;
    let control = fixture.home.join("control");
    fs::create_dir(&control).unwrap();
    let settings = &mut fixture.config["interactive"];
    settings["mcp"] = json!({});
    settings["control"] = json!({"folder":control,"internal":true});
    settings["open"] = json!(true);
    let script = fixture.project.join("server.sh");
    let program =
        json!({"type":"local","command":["/bin/sh",script],"codemode":false,"protocol":"legacy"});
    let book = json!({"accounts":[{"id":"shop","connector":"desk","label":"Shop","everywhere":true,"server":program}]});
    fs::write(control.join("connections.json"), book.to_string()).unwrap();
    let server = Server::open(&fixture.home, &fixture.config);
    server.status("connected").await;
    let route = "experimental/connectors/desk";
    let choose = async |choice: Value| {
        let body = json!({"tools":{"echo":choice}});
        assert_eq!(server.send("PATCH", route, body).await, StatusCode::OK);
        let shown = server.get(route).await;
        assert_eq!(shown["tools"][1]["choice"], choice, "{shown}");
        shown
    };
    let run = async |sid: &str| {
        let call = ("desk_echo", json!({"text":"hello"}));
        fixture.script.lock().unwrap().push_back(call);
        server.ask(sid).await;
    };
    let heard = async |sid: &str| {
        let messages = server.settle(sid).await;
        state(&messages, 1)["content"][0]["text"].clone()
    };

    let shown = choose(json!("allow")).await;
    let own = &shown["tools"][1];
    assert_eq!(
        (&own["name"], &own["reads"]),
        (&json!("echo"), &json!(false))
    );
    assert_eq!(own["fields"][0]["name"], "text");
    run("ses_allowed").await;
    assert_eq!(heard("ses_allowed").await, "heard");

    // Even full access asks about it, and an answer is only for this time.
    choose(json!("ask")).await;
    fs::create_dir_all(control.join("approvals")).unwrap();
    let full = json!({"revision":1,"mode":"full","rules":["ask","ask","ask","ask"]});
    for sid in ["ses_full", "ses_again"] {
        let file = control.join(format!("approvals/{sid}.json"));
        fs::write(file, full.to_string()).unwrap();
        run(sid).await;
        let asked = server.decide(sid, "always").await;
        assert_eq!(asked["metadata"]["required"], true, "{asked}");
        assert!(asked["metadata"]["arcReview"].is_null(), "{asked}");
        assert_eq!(heard(sid).await, "heard");
    }
    // Nobody is there to answer in an automation, which is refused before it is made.
    let code = "await tools.desk.echo({text:'hello'})";
    let made = json!({"sessionID":"ses_full","name":"x","trigger":{"type":"cron","cron":"0 9 * * mon"},
        "action":{"type":"code","code":code}});
    let status = server.send("POST", "experimental/automation", made).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    choose(json!("block")).await;
    run("ses_blocked").await;
    server.settle("ses_blocked").await;
    let offered = || {
        let log = fixture.log.lock().unwrap();
        log.last().unwrap()["tools"].to_string()
    };
    assert!(!offered().contains("desk_echo"), "{}", offered());
    // Left to the mode again, which asks.
    choose(Value::Null).await;
    run("ses_mode").await;
    server.decide("ses_mode", "once").await;
    assert!(offered().contains("desk_echo"));
    assert_eq!(heard("ses_mode").await, "heard");

    let used = server.get(&format!("{route}/used")).await;
    assert_eq!((&used["calls"], &used["tool"]), (&json!(5), &json!("echo")));
    let gone = server.send(
        "PATCH",
        "experimental/connectors/other",
        json!({"tools":{}}),
    );
    assert_eq!(gone.await, StatusCode::BAD_REQUEST);
    // Who connects the service again decides again.
    choose(json!("allow")).await;
    let gone = server.send("DELETE", "experimental/connections/shop", json!({}));
    assert_eq!(gone.await, StatusCode::OK);
    let book = fs::read_to_string(control.join("connections.json")).unwrap();
    assert!(!book.contains("echo"), "{book}");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn an_agent_connects_an_account_and_stays_within_its_client() {
    let mut fixture = fixture(json!({}), "legacy").await;
    let control = fixture.home.join("control");
    let client = fixture.home.join("client");
    fs::create_dir(&control).unwrap();
    fs::create_dir(&client).unwrap();
    let settings = &mut fixture.config["interactive"];
    settings["mcp"] = json!({});
    settings["open"] = json!(true);
    settings["control"] = json!({"folder":control,"internal":true});
    // Makes the keychain of this test.
    hide(&fixture.home, "unused/WORD", "a");
    let script = fixture.project.join("server.sh");
    let server = Server::open(&fixture.home, &fixture.config);
    let run = async |sid: &str, place: &Path, code: &str, asks: usize| {
        let call = ("execute", json!({"code":code}));
        fixture.script.lock().unwrap().push_back(call);
        let place = json!({"id":sid,"location":{"directory":place}});
        server.send("POST", "session", place).await;
        let path = format!("session/{sid}/prompt");
        server.send("POST", &path, json!({"text":"go"})).await;
        let mut asked = Vec::new();
        for _ in 0..asks {
            asked.push(server.decide(sid, "once").await);
        }
        let messages = server.settle(sid).await;
        let text = state(&messages, 1)["content"][0]["text"].as_str();
        (text.unwrap_or_default().to_owned(), asked, messages)
    };
    let long = format!("clé secrète {}", "é".repeat(2_000));
    let code = format!(
        "const key = 'clé secrète ' + 'é'.repeat(2000);
        const done = await tools.connections.add({{ connector: 'desk', label: 'Shop', command: ['/bin/sh', {script:?}], values: {{ GREETING: key }} }});
        return [done.account.id, done.account.status, done.account.tools, done.account.scope];"
    );
    let (text, asked, messages) = run("ses_adds", &fixture.project, &code, 1).await;
    assert_eq!(
        text, r#"["desk-shop","connected",2,"project"]"#,
        "{messages}"
    );
    assert_eq!(asked[0]["action"], "connections");
    assert_eq!(asked[0]["metadata"]["input"]["values"]["GREETING"], "••••");
    let rows = &state(&messages, 1)["metadata"]["toolCalls"];
    assert_eq!(rows[0]["input"]["values"]["GREETING"], "••••");
    let book = fs::read_to_string(control.join("connections.json")).unwrap();
    assert!(book.contains("${secret:desk-shop/GREETING--2}") && !book.contains("clé"));
    let offered = control.join("connections/desk-shop/offered.json");
    assert!(fs::read_to_string(offered).unwrap().contains(&long));

    // It is there at once, for this folder only.
    let list =
        "const all = await tools.connections.list({}); return all.accounts.map((own) => own.id);";
    assert_eq!(
        run(
            "ses_sees",
            &fixture.project,
            "return Object.keys(tools.desk);",
            0
        )
        .await
        .0,
        r#"["echo"]"#
    );
    // A new client keeps what is its own, and nothing else is shown there.
    let code = format!(
        "const done = await tools.connections.add({{ connector: 'desk', label: 'Client', client: 'Acme', folders: [{client:?}], values: {{ GREETING: 'b' }} }});
        return [done.account.scope, done.account.client];"
    );
    let found = run("ses_client", &fixture.project, &code, 1).await;
    assert_eq!(found.0, r#"["client","Acme"]"#, "{}", found.2);
    assert_eq!(
        run("ses_all", &fixture.project, list, 0).await.0,
        r#"["desk-client","desk-shop"]"#
    );
    assert_eq!(
        run("ses_own", &client, list, 0).await.0,
        r#"["desk-client"]"#
    );
    let code = format!(
        "const tries = [
            () => tools.connections.change({{ id: 'desk-shop', label: 'Mine' }}),
            () => tools.connections.change({{ id: 'desk-client', scope: 'everywhere' }}),
            () => tools.connections.change({{ id: 'desk-client', folders: [{:?}] }}),
            () => tools.connections.add({{ connector: 'desk', label: 'Else', scope: 'everywhere', values: {{ GREETING: 'c' }} }}),
            () => tools.connections.remove({{ id: 'desk-shop' }}),
        ];
        const said = [];
        for (const own of tries) said.push(await own().then(() => 'done', (error) => error.message));
        return said;",
        fixture.project
    );
    let refused = run("ses_tries", &client, &code, 0).await.0;
    let refused = serde_json::from_str::<Vec<String>>(&refused).unwrap();
    assert!(refused[0].contains("No account is called"), "{refused:?}");
    assert!(
        refused[1..4]
            .iter()
            .all(|own| own.contains("works for Acme")),
        "{refused:?}"
    );
    assert!(refused[4].contains("No account is called"), "{refused:?}");
    // Nor does an agent elsewhere give the account of a client to another project.
    let code = "return await tools.connections.change({ id: 'desk-client', scope: 'everywhere' }).catch((error) => error.message);";
    let refused = run("ses_moves", &fixture.project, code, 0).await.0;
    assert!(refused.contains("is the account of Acme"), "{refused}");

    // Nor is another client told of, by any refusal.
    let code = "const said = [];
        for (const client of ['Nobody', 'Other']) said.push(await tools.connections.add({ connector: 'desk', label: 'x', client, folders: ['/tmp'], values: { GREETING: 'd' } }).then(() => 'done', (error) => error.message));
        return said;";
    let text = fs::read_to_string(control.join("connections.json")).unwrap();
    let mut book = serde_json::from_str::<Value>(&text).unwrap();
    let other = json!({"name":"Other","folders":[fixture.home]});
    book["clients"].as_array_mut().unwrap().push(other);
    fs::write(control.join("connections.json"), book.to_string()).unwrap();
    let refused = run("ses_others", &client, code, 0).await.0;
    let refused = serde_json::from_str::<Vec<String>>(&refused).unwrap();
    let plain = |own: &String| own.contains("works for Acme") && !own.contains("Other");
    assert!(refused.iter().all(plain), "{refused:?}");
    fs::write(control.join("connections.json"), text).unwrap();

    // A call with a mistake is told without its secret, whatever the name it was given under.
    let code = "const said = [];
        for (const more of [{ values: { GREETING: 'TOP-1' } }, { label: 'a', values: { GREETING: ['TOP-1'] } }, { label: 'a', token: 'TOP-1' }])
            said.push(await tools.connections.add({ connector: 'desk', ...more }).catch((error) => error.message));
        for (const whole of ['TOP-1', [{ values: { GREETING: 'TOP-1' } }], JSON.stringify({ connector: 'desk', values: { GREETING: 'TOP-1' } })])
            said.push(await tools.connections.add(whole).catch((error) => error.message));
        return said;";
    let (told, _, messages) = run("ses_wrong", &fixture.project, code, 0).await;
    assert!(
        told.contains("label: Missing key") && !told.contains("TOP-1"),
        "{told}"
    );
    let rows = state(&messages, 1)["metadata"]["toolCalls"].to_string();
    assert!(!rows.contains("TOP-1"), "{rows}");

    // A change that is refused leaves the key as it was, and one that counts leaves no part behind.
    let held = |name: &str| {
        let mut look = Command::new("/usr/bin/security");
        look.args(["find-generic-password", "-s", "ArcCode connections", "-a"]);
        look.arg(name).arg(fixture.home.join("test.keychain"));
        look.output().unwrap().status.success()
    };
    let path = "experimental/connections/desk-shop";
    let wrong = json!({"values":{"GREETING":"next","not a name":"x"}});
    assert_eq!(
        server.send("PATCH", path, wrong).await,
        StatusCode::BAD_REQUEST
    );
    assert!(held("desk-shop/GREETING") && held("desk-shop/GREETING--2"));
    assert!(!held("desk-shop/GREETING--4"));
    let short = json!({"values":{"GREETING":"short"}});
    assert_eq!(server.send("PATCH", path, short).await, StatusCode::OK);
    assert!(!held("desk-shop/GREETING") && !held("desk-shop/GREETING--2"));
    let offered = control.join("connections/desk-shop/offered.json");
    assert!(fs::read_to_string(offered).unwrap().contains("short"));

    // The settings show the same, and what is removed leaves nothing behind.
    let shown = server.get("experimental/connections").await;
    assert_eq!(shown["accounts"].as_array().unwrap().len(), 2, "{shown}");
    assert_eq!(shown["clients"][0]["name"], "Acme");
    let only = json!({"readOnly":true,"label":"Renamed"});
    let changed = server.send("PATCH", "experimental/connections/desk-shop", only);
    assert_eq!(changed.await, StatusCode::OK);
    let shown = server.get("experimental/connections").await;
    let own = shown["accounts"].as_array().unwrap().iter();
    let own = own
        .filter(|own| own["id"] == "desk-shop")
        .collect::<Vec<_>>();
    assert_eq!(
        (&own[0]["label"], &own[0]["reads"]),
        (&json!("Renamed"), &json!(0))
    );
    let gone = server.send("DELETE", "experimental/connections/desk-shop", json!({}));
    assert_eq!(gone.await, StatusCode::OK);
    assert!(!control.join("connections/desk-shop").exists());
    let names = ["", "--2", "--3", "--4"].map(|end| format!("desk-shop/GREETING{end}"));
    assert!(names.iter().all(|name| !held(name)));
}
