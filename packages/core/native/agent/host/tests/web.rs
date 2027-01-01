//! Remote MCP servers against a local stand-in that is both the server and the one that signs in.
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

const PASSWORD: &str = "fixture-launch-password-0123456789abcdef";

/// What the stand-in does, and what it was asked.
#[derive(Default)]
struct Behavior {
    /// Whether it wants a token.
    closed: bool,
    /// The only token it accepts now.
    token: String,
    /// Answers the next requests with this instead.
    fail: Vec<u16>,
    refuse: bool,
    lifetime: Option<i64>,
    session: usize,
    grants: Vec<HashMap<String, String>>,
    registered: Vec<Value>,
    seen: Vec<(String, HeaderMap, Value)>,
}
type Remote = Arc<Mutex<Behavior>>;

async fn remote(
    State((remote, port)): State<(Remote, u16)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut state = remote.lock().unwrap();
    let base = format!("http://127.0.0.1:{port}");
    match uri.path() {
        "/.well-known/oauth-protected-resource/mcp" => {
            return Json(json!({"resource":format!("{base}/mcp"),"authorization_servers":[format!("{base}/login")],"scopes_supported":["read"]})).into_response();
        }
        "/.well-known/oauth-authorization-server/login" => {
            return Json(json!({"issuer":format!("{base}/login"),"authorization_endpoint":format!("{base}/authorize"),
                "token_endpoint":format!("{base}/token"),"registration_endpoint":format!("{base}/register"),"scopes_supported":["read","offline_access"],
                "response_types_supported":["code"],"code_challenge_methods_supported":["S256"],"authorization_response_iss_parameter_supported":true})).into_response();
        }
        "/register" => {
            let mut client: Value = serde_json::from_slice(&body).unwrap();
            state.registered.push(client.clone());
            client["client_id"] = json!("client-1");
            return (StatusCode::CREATED, Json(client)).into_response();
        }
        "/token" => {
            let form = url::form_urlencoded::parse(&body).into_owned();
            state.grants.push(form.collect());
            if state.refuse {
                let refusal = Json(json!({"code":"invalid_grant"}));
                return (StatusCode::BAD_REQUEST, refusal).into_response();
            }
            let count = state.grants.len();
            state.token = format!("access-{count}");
            // Only its middle part is read, for the name of the account.
            let claims = json!({"email":format!("user-{count}@example.com")}).to_string();
            let claims = URL_SAFE_NO_PAD.encode(claims);
            return Json(json!({"id_token":format!("e30.{claims}.c2ln"),"access_token":state.token,"token_type":"bearer","refresh_token":format!("refresh-{count}"),"expires_in":state.lifetime})).into_response();
        }
        "/mcp" => {}
        _ => return StatusCode::NOT_FOUND.into_response(),
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let kind = request["method"].as_str().unwrap_or(method.as_str());
    state
        .seen
        .push((kind.to_owned(), headers.clone(), request.clone()));
    let bearer = headers.get(header::AUTHORIZATION);
    if state.closed && bearer.is_none_or(|own| *own != format!("Bearer {}", state.token)) {
        let challenge =
            format!("Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\"");
        let headers = [(header::WWW_AUTHENTICATE, challenge)];
        return (StatusCode::UNAUTHORIZED, headers).into_response();
    }
    if method == Method::POST
        && let Some(status) = state.fail.pop()
    {
        return StatusCode::from_u16(status).unwrap().into_response();
    }
    if method == Method::GET {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if method == Method::DELETE {
        return StatusCode::OK.into_response();
    }
    let session = headers
        .get("mcp-session-id")
        .map(|id| id.to_str().unwrap().to_owned());
    if session.is_some_and(|id| id != state.session.to_string()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let result = match kind {
        "initialize" => {
            state.session += 1;
            json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"r","title":"Remote","version":"1"}})
        }
        "tools/list" => {
            json!({"tools":[{"name":"look","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}}]})
        }
        "tools/call" => json!({"content":[{"type":"text","text":"found"}]}),
        kind if kind.starts_with("notifications/") => return StatusCode::ACCEPTED.into_response(),
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    let reply = json!({"jsonrpc":"2.0","id":request["id"],"result":result});
    let session = [("mcp-session-id", state.session.to_string())];
    if kind == "tools/call" {
        let headers = [(header::CONTENT_TYPE, "text/event-stream")];
        return (session, headers, format!("data: {reply}\n\n")).into_response();
    }
    (session, Json(reply)).into_response()
}

/// Answers a prompt with one call, then with text once it has the result.
async fn model(Json(body): Json<Value>) -> Response {
    let last = &body["messages"].as_array().unwrap().last().unwrap()["content"];
    let answered = last.to_string().contains("tool_result");
    let offered = body["tools"].to_string().contains("My_remote_look");
    let (block, delta, stop) = if answered || !offered {
        (
            json!({"type":"text","text":""}),
            json!({"type":"text_delta","text":"done"}),
            "end_turn",
        )
    } else {
        (
            json!({"type":"tool_use","id":"call_1","name":"My_remote_look","input":{}}),
            json!({"type":"input_json_delta","partial_json":"{}"}),
            "tool_use",
        )
    };
    let events = [
        json!({"type":"message_start","message":{"id":"m","type":"message","role":"assistant","content":[],"model":"m","usage":{"input_tokens":1,"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":block}),
        json!({"type":"content_block_delta","index":0,"delta":delta}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":stop},"usage":{"output_tokens":2}}),
        json!({"type":"message_stop"}),
    ];
    let events = events.iter().map(|event| {
        let kind = event["type"].as_str().unwrap();
        format!("event: {kind}\ndata: {event}\n\n")
    });
    let headers = [(header::CONTENT_TYPE, "text/event-stream")];
    (headers, events.collect::<String>()).into_response()
}

struct Fixture {
    remote: Remote,
    port: u16,
    config: Value,
    home: PathBuf,
    _dirs: [tempfile::TempDir; 2],
}

async fn fixture(extra: Value) -> Fixture {
    let remote_state = Remote::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = Router::new()
        .route("/v1/messages", axum::routing::post(model))
        .fallback(remote)
        .with_state((remote_state.clone(), port));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let [home, project] = [0, 1].map(|index: usize| dirs[index].path().canonicalize().unwrap());
    let mut server = json!({"type":"remote","codemode":false,"url":format!("http://127.0.0.1:{port}/mcp"),"headers":{"X-Team":"blue"},"protocol":"legacy"});
    server
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let config = json!({"database":home.join("interactive.sqlite"),"dataDir":home,"password":PASSWORD,
        "localModels":[{"providerID":"anthropic","id":"m","remote":{"api":"anthropic","baseURL":format!("http://127.0.0.1:{port}/v1"),"apiKey":"k"}}],
        "interactive":{"directory":project,"tools":true,"permissions":[{"action":"*","resource":"*","effect":"allow"}],
            "mcp":{"servers":{"My remote":server}}}});
    Fixture {
        remote: remote_state,
        port,
        config,
        home,
        _dirs: dirs,
    }
}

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
    fn open(fixture: &Fixture) -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_arccode-server"))
            .env_clear()
            .env("HOME", &fixture.home)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&fixture.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(process.stdin.as_mut().unwrap(), "{}", fixture.config).unwrap();
        let mut line = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let ready: Value = serde_json::from_str(&line).unwrap();
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(20));
        Self {
            process,
            base: format!("{}/api", ready["url"].as_str().unwrap()),
            http: http.build().unwrap(),
        }
    }

    fn stop(&mut self) -> bool {
        drop(self.process.stdin.take());
        for _ in 0..800 {
            if let Some(status) = self.process.try_wait().unwrap() {
                return status.success();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.process.kill();
        let _ = self.process.wait();
        false
    }

    async fn send(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let request = self
            .http
            .request(method.parse().unwrap(), format!("{}/{path}", self.base));
        let mut request = request.basic_auth("opencode", Some(PASSWORD));
        if method != "GET" {
            request = request.json(&body);
        }
        let reply = request.send().await.unwrap();
        let status = reply.status();
        let mut body: Value = reply.json().await.unwrap_or_default();
        if body["data"].is_null() {
            return (status, body);
        }
        (status, body["data"].take())
    }

    async fn get(&self, path: &str) -> Value {
        let (status, data) = self.send("GET", path, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{data}");
        data
    }

    async fn status(&self, wanted: &str) -> Value {
        let mut last = Value::Null;
        for _ in 0..1000 {
            last = self.get("mcp").await[0].take();
            if last["status"]["status"] == wanted {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{last}")
    }

    /// What the call of a new conversation gave.
    async fn call(&self, sid: &str) -> Value {
        self.send("POST", "session", json!({"id":sid})).await;
        let path = format!("session/{sid}/prompt");
        self.send("POST", &path, json!({"text":"go"})).await;
        let path = format!("experimental/session/{sid}/wait");
        self.send("POST", &path, json!({})).await;
        let messages = self.get(&format!("session/{sid}/message?order=asc")).await;
        messages[1]["content"][0]["state"].clone()
    }

    /// Goes through the browser part of a sign-in.
    async fn sign_in(&self, integration: &str) -> (HashMap<String, String>, String) {
        let path = format!("integration/{integration}/connect/oauth");
        let (status, attempt) = self
            .send("POST", &path, json!({"methodID":integration}))
            .await;
        assert_eq!(status, StatusCode::OK, "{attempt}");
        let url = url::Url::parse(attempt["url"].as_str().unwrap()).unwrap();
        let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
        (query, attempt["attemptID"].as_str().unwrap().to_owned())
    }

    async fn come_back(
        &self,
        query: &HashMap<String, String>,
        issuer: &str,
    ) -> (StatusCode, String) {
        let mut url = url::Url::parse(&query["redirect_uri"]).unwrap();
        url.query_pairs_mut().extend_pairs([
            ("state", &*query["state"]),
            ("code", "good"),
            ("iss", issuer),
        ]);
        let reply = self.http.get(url).send().await.unwrap();
        (reply.status(), reply.text().await.unwrap())
    }
}

fn kinds(remote: &Remote) -> Vec<String> {
    let state = remote.lock().unwrap();
    state.seen.iter().map(|(kind, ..)| kind.clone()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_server_works_through_restarts_and_short_failures() {
    let fixture = fixture(json!({})).await;
    fixture.remote.lock().unwrap().fail = vec![503];
    let mut server = Server::open(&fixture);
    let listed = server.status("connected").await;
    assert_eq!(listed["title"], "Remote");
    assert_eq!(server.call("ses_one").await["content"][0]["text"], "found");
    {
        let state = fixture.remote.lock().unwrap();
        let (_, headers, request) = state.seen.last().unwrap();
        assert_eq!(headers["x-team"], "blue");
        assert!(!headers.contains_key(header::AUTHORIZATION));
        let sid = &request["params"]["_meta"]["ai.opencode/sessionID"];
        assert_eq!(sid, "ses_one");
    }

    // The server forgot the session: a new one starts and the call goes through.
    fixture.remote.lock().unwrap().session += 10;
    assert_eq!(server.call("ses_two").await["content"][0]["text"], "found");

    // A failed call is told as it is, once, and the connection stays.
    let calls = |remote: &Remote| {
        let kinds = kinds(remote).into_iter();
        kinds.filter(|kind| kind == "tools/call").count()
    };
    let before = calls(&fixture.remote);
    fixture.remote.lock().unwrap().fail = vec![500];
    let failed = server.call("ses_three").await;
    assert_eq!(failed["status"], "error");
    assert!(failed.to_string().contains("HTTP 500"), "{failed}");
    assert_eq!(calls(&fixture.remote), before + 1);
    assert_eq!(server.call("ses_four").await["content"][0]["text"], "found");

    assert!(server.stop());
    assert_eq!(kinds(&fixture.remote).last().unwrap(), "DELETE");
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_in_connects_the_server_and_tokens_are_renewed() {
    let fixture = fixture(json!({})).await;
    fixture.remote.lock().unwrap().closed = true;
    let mut server = Server::open(&fixture);
    let waiting = server.status("needs_auth").await;
    let integration = waiting["integrationID"].as_str().unwrap();
    let shown = server.get(&format!("integration/{integration}")).await;
    assert_eq!(shown["name"], "My remote");
    assert_eq!(shown["metadata"]["source"], "mcp");
    assert_eq!(shown["methods"][0]["type"], "oauth");
    let all = server.get("integration").await;
    let all = all.as_array().unwrap().iter();
    let servers = all.filter(|own| own["metadata"]["source"] == "mcp");
    assert_eq!(servers.count(), 1);

    let issuer = format!("http://127.0.0.1:{}/login", fixture.port);
    // An answer that names another server is worth nothing.
    let (query, _) = server.sign_in(integration).await;
    let (status, page) = server.come_back(&query, "https://other.example").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(page.contains("another authorization server"), "{page}");
    assert!(fixture.remote.lock().unwrap().grants.is_empty());

    let (query, attempt) = server.sign_in(integration).await;
    assert_eq!(query["scope"], "read offline_access");
    assert_eq!(
        query["resource"],
        format!("http://127.0.0.1:{}/mcp", fixture.port)
    );
    let (status, page) = server.come_back(&query, &issuer).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("connected to My remote"), "{page}");
    let path = format!("integration/{integration}/connect/oauth/{attempt}");
    assert_eq!(server.get(&path).await["status"], "complete");
    server.status("connected").await;
    {
        let state = fixture.remote.lock().unwrap();
        assert_eq!(state.grants[0]["code"], "good");
        assert_eq!(state.grants[0]["redirect_uri"], query["redirect_uri"]);
        let redirects = state.registered[0]["redirect_uris"].as_array().unwrap();
        assert_eq!(redirects.len(), 2);
    }
    assert_eq!(server.call("ses_one").await["content"][0]["text"], "found");

    // The server ended the token early: it is renewed once and the call goes through.
    fixture.remote.lock().unwrap().token = "none".into();
    assert_eq!(server.call("ses_two").await["content"][0]["text"], "found");
    {
        let state = fixture.remote.lock().unwrap();
        assert_eq!(state.grants.len(), 2);
        assert_eq!(state.grants[1]["refresh_token"], "refresh-1");
    }

    // The account lasts over a restart, and one close to its end is renewed first.
    {
        let mut state = fixture.remote.lock().unwrap();
        state.token = "none".into();
        state.lifetime = Some(10);
    }
    assert_eq!(
        server.call("ses_three").await["content"][0]["text"],
        "found"
    );
    assert!(server.stop());
    fixture.remote.lock().unwrap().lifetime = Some(3600);
    let before = fixture.remote.lock().unwrap().grants.len();
    let server = Server::open(&fixture);
    server.status("connected").await;
    assert_eq!(fixture.remote.lock().unwrap().grants.len(), before + 1);

    // The sign-in ended for good.
    {
        let mut state = fixture.remote.lock().unwrap();
        state.token = "none".into();
        state.refuse = true;
    }
    let failed = server.call("ses_five").await;
    assert_eq!(failed["status"], "error", "{failed}");
    server.status("needs_auth").await;
    let shown = server.get(&format!("integration/{integration}")).await;
    let connection = &shown["connections"][0];
    assert_eq!(connection["status"]["status"], "needs_auth");
    let attempts = fixture.remote.lock().unwrap().grants.len();
    assert_eq!(attempts, before + 2);

    // Signing in again replaces the account, with the same registration when its port is free.
    fixture.remote.lock().unwrap().refuse = false;
    let (query, _) = server.sign_in(integration).await;
    server.come_back(&query, &issuer).await;
    server.status("connected").await;
    let shown = server.get(&format!("integration/{integration}")).await;
    assert_eq!(shown["connections"].as_array().unwrap().len(), 1);

    // Signing out leaves the server without a token.
    let key = shown["connections"][0]["id"].as_str().unwrap();
    let path = format!("credential/{key}");
    server.send("DELETE", &path, Value::Null).await;
    server.status("needs_auth").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_says_no_is_not_asked_again() {
    let fixture = fixture(json!({"url":"http://127.0.0.1:1/mcp"})).await;
    let server = Server::open(&fixture);
    let failed = server.status("failed").await;
    let error = failed["status"]["error"].as_str().unwrap();
    assert!(error.contains("refused"), "{error}");
    let add = async |config: Value| {
        let path = "experimental/mcp/My%20remote";
        server.send("PUT", path, json!({"config":config})).await;
        server.get("mcp").await[0]["status"].clone()
    };
    let base = format!("http://127.0.0.1:{}", fixture.port);
    let gone = add(json!({"type":"remote","codemode":false,"url":format!("{base}/nothing")})).await;
    assert!(gone["error"].as_str().unwrap().contains("404"), "{gone}");
    let wrong = add(json!({"type":"remote","codemode":false,"url":"nowhere"})).await;
    assert_eq!(wrong["error"], "Invalid MCP server URL");
    // Without accounts, there is nothing to connect.
    fixture.remote.lock().unwrap().closed = true;
    let closed =
        add(json!({"type":"remote","codemode":false,"url":format!("{base}/mcp"),"oauth":false}))
            .await;
    assert_eq!(closed["status"], "needs_auth");
    assert!(server.get("mcp").await[0]["integrationID"].is_null());
    fixture.remote.lock().unwrap().token = "fixed".into();
    let open = add(json!({"type":"remote","codemode":false,"url":format!("{base}/mcp"),"headers":{"Authorization":"Bearer fixed"}})).await;
    assert_eq!(open["status"], "connected", "{open}");
}

/// Two accounts of one service are signed in to apart, and forgetting one leaves the other.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn accounts_of_one_service_sign_in_apart() {
    let mut fixture = fixture(json!({})).await;
    fixture.remote.lock().unwrap().closed = true;
    let control = fixture.home.join("control");
    std::fs::create_dir(&control).unwrap();
    let settings = &mut fixture.config["interactive"];
    settings["mcp"] = json!({});
    settings["open"] = json!(true);
    settings["control"] = json!({"folder":control,"internal":true});
    let folder = settings["directory"].clone();
    let server = Server::open(&fixture);
    let route = "experimental/connections";
    let issuer = format!("http://127.0.0.1:{}/login", fixture.port);
    let finish = async |told: &Value| {
        let url = told["url"].as_str();
        let url = url::Url::parse(url.unwrap_or_else(|| panic!("{told}"))).unwrap();
        let query = url.query_pairs().into_owned().collect();
        let (status, page) = server.come_back(&query, &issuer).await;
        assert_eq!(status, StatusCode::OK, "{page}");
    };
    let account = async |id: &str, email: &str| {
        let mut last = Value::Null;
        for _ in 0..500 {
            last = server.get(route).await["accounts"].take();
            let all = last.as_array().unwrap();
            let own = all.iter().find(|own| own["id"] == id);
            if own.is_some_and(|own| own["signedInAs"] == email && own["status"] == "connected") {
                return own.unwrap().clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{id}: {last}")
    };

    let url = format!("http://127.0.0.1:{}/mcp", fixture.port);
    let given = json!({"label":"Me","connector":"desk","url":url,"scope":"everywhere"});
    let (status, told) = server.send("POST", route, given).await;
    assert_eq!(status, StatusCode::OK, "{told}");
    assert_eq!(told["account"]["status"], "needs_auth", "{told}");
    finish(&told).await;
    let first = account("desk-me", "user-1@example.com").await;
    assert_eq!((&first["tools"], &first["reads"]), (&json!(1), &json!(1)));

    // The second one is reached as the first, and asks for its own sign-in.
    let given = json!({"label":"Shop","connector":"desk","scope":"project","folders":[folder]});
    let (status, told) = server.send("POST", route, given).await;
    assert_eq!(status, StatusCode::OK, "{told}");
    finish(&told).await;
    account("desk-shop", "user-2@example.com").await;
    let kept = server.get(route).await;
    let kept = kept["accounts"].as_array().unwrap().iter();
    let mut kept = kept.map(|own| own["signedInAs"].as_str().unwrap().to_owned());
    assert!(kept.any(|own| own == "user-1@example.com"));

    let path = format!("{route}/desk-me");
    let (status, _) = server.send("DELETE", &path, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let left = server.get(route).await["accounts"].take();
    assert_eq!(left.as_array().unwrap().len(), 1);
    assert_eq!(left[0]["signedInAs"], "user-2@example.com");
}
