//! The model catalog against a local stand-in for models.dev.
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode, header},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

const PASSWORD: &str = "fixture-launch-password-0123456789abcdef";

fn model(id: &str, day: &str, sdk: &str) -> Value {
    json!({"id":id,"type":"chat","family":"example","name":format!("Model {id}"),"release_date":day,
        "modalities":{"input":["text"],"output":["text"]},"capabilities":{"tools":{"supported":id!="chatty"}},
        "limit":{"context":200000,"output":32000},"cost":{"text":{"input":{"price":3},"output":{"price":15}}},
        "api":{"main":{"base_url":"https://api.openai.com/v1","sdk":{"opencodeai":format!("@opencode/ai/providers/{sdk}")}}}})
}

fn source() -> Value {
    let sdk = "openai/responses";
    let mut old = model("old", "2026-01-01", sdk);
    old["cost"]["multipliers"] =
        json!([{"when":{"service_tier":{"equals":"priority"}},"factor":2.5}]);
    old["experimental"]["modes"]["fast"] =
        json!({"service_tier":"priority","body":{"service_tier":"priority"}});
    json!({
        "openai":{"id":"openai","name":"OpenAI","env":["OPENAI_API_KEY"],"models":{
            "old":old,"new":model("new","2026-09-01",sdk)}},
        "example":{"id":"example","name":"Example AI","env":["EXAMPLE_KEY"],"models":{
            "chatty":model("chatty","2026-05-01","openai-compatible")}},
        "openai-codex":{"id":"openai-codex","name":"Codex","env":[],"models":{"old":{"id":"old","modalities":{"input":["text","image/png"]}}}}
    })
}

struct Server {
    process: Child,
    base: String,
    http: reqwest::Client,
}

impl Server {
    fn open(home: &Path, port: u16, variable: Option<&str>) -> Self {
        let config = json!({"database":home.join("interactive.sqlite"),"dataDir":home,"password":PASSWORD,
            "catalog":{"port":port},"signInPort":port,"interactive":{"directory":home,"tools":true,"config":{}}});
        let mut command = Command::new(env!("CARGO_BIN_EXE_arccode-server"));
        command.env_clear().env("HOME", home).current_dir(home);
        if let Some(name) = variable {
            command.env(name, "key");
        }
        let mut process = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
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
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
        }
    }

    async fn get(&self, path: &str) -> Value {
        let request = self.http.get(format!("{}/{path}", self.base));
        let reply = request.basic_auth("opencode", Some(PASSWORD)).send();
        reply.await.unwrap().json::<Value>().await.unwrap()["data"].take()
    }

    async fn post(&self, path: &str, body: Value) -> Value {
        let request = self.http.post(format!("{}/{path}", self.base)).json(&body);
        let reply = request.basic_auth("opencode", Some(PASSWORD)).send();
        let reply = reply.await.unwrap();
        assert!(reply.status().is_success(), "{path}: {}", reply.status());
        serde_json::from_str(&reply.text().await.unwrap()).unwrap_or_default()
    }

    async fn models(&self) -> Vec<String> {
        let models = self.get("model").await;
        let models = models.as_array().unwrap().iter();
        let id = |model: &Value| model["id"].as_str().unwrap().to_owned();
        models.map(id).collect()
    }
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
        assert!(std::thread::panicking(), "the server did not stop");
    }
}

#[tokio::test]
async fn models_follow_the_catalog_and_the_accounts() {
    let answer = || async { ([(header::ETAG, "\"one\"")], Json(source())) };
    let app = Router::new().route("/experimental/v2.0/api.json", get(answer));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();

    // The first start answers at once and fills in when the download ends.
    let server = Server::open(&home, port, None);
    let integrations = async || {
        let mut found = server.get("integration").await.as_array().unwrap().clone();
        // Those that search the web need no catalog.
        found.retain(|own| {
            !own["methods"].to_string().contains("_API_KEY\"]") || own["id"] == "openai"
        });
        found
    };
    while integrations().await.is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let found = integrations().await;
    assert_eq!(found.len(), 2);
    assert_eq!(found[0]["name"], "Example AI");
    assert!(found[0]["methods"].to_string().contains("EXAMPLE_KEY"));
    assert!(server.models().await.is_empty());
    assert_eq!(server.get("provider").await, json!([]));

    // A key opens every model of its provider, newest first.
    let key = json!({"key":"sk-one"});
    server
        .post("integration/openai/connect/key", key.clone())
        .await;
    assert_eq!(server.models().await, ["new", "old", "old-fast"]);
    let fast = server.get("model").await[2].take();
    assert_eq!(fast["name"], "Model old Fast");
    assert_eq!(fast["modelID"], "old");
    assert_eq!(fast["body"]["service_tier"], "priority");
    assert_eq!(fast["cost"][0]["output"], 37.5);
    assert_eq!(server.get("provider").await[0]["name"], "OpenAI");
    let first = server.get("model").await[0].take();
    assert_eq!(first["name"], "Model new");
    assert_eq!(first["family"], "example");
    assert_eq!(first["type"], "chat");
    assert_eq!(server.get("model?types=chat,image").await[0]["id"], "new");
    assert_eq!(first["cost"][0]["output"], 15.0);
    assert_eq!(first["capabilities"]["tools"], true);

    // Without a choice, a conversation follows the last one.
    assert_eq!(server.get("model/default").await["id"], "new");
    let chosen = json!({"model":{"providerID":"openai","id":"old"}});
    server.post("session", chosen).await;
    assert_eq!(server.get("model/default").await["id"], "old");

    // A ChatGPT account opens fewer models than a key.
    let account =
        json!({"type":"oauth","methodID":"chatgpt-browser","access":"a","refresh":"b","expires":0});
    let account = json!({"integrationID":"openai","value":account});
    server.post("credential", account).await;
    assert_eq!(server.models().await, ["old"]);
    let own = server.get("model").await[0].take();
    assert_eq!(own["cost"], json!([]));
    assert_eq!(own["capabilities"]["input"], json!(["text", "image"]));
    server.post("integration/example/connect/key", key).await;
    let models = server.get("model").await;
    assert_eq!(models[0]["id"], "chatty");
    assert_eq!(models[0]["capabilities"]["tools"], false);
    drop(server);
    task.abort();
    let _ = task.await;

    // The next start needs no network.
    let server = Server::open(&home, port, None);
    assert_eq!(server.models().await, ["chatty", "old"]);
    drop(server);

    // A key in the environment is enough, and a damaged copy is ignored.
    let other = tempfile::tempdir().unwrap();
    let other = other.path().canonicalize().unwrap();
    std::fs::copy(home.join("models.json"), other.join("models.json")).unwrap();
    let server = Server::open(&other, port, Some("EXAMPLE_KEY"));
    assert_eq!(server.models().await, ["chatty"]);
    drop(server);
    std::fs::write(other.join("models.json"), "{").unwrap();
    let server = Server::open(&other, port, Some("EXAMPLE_KEY"));
    assert!(server.models().await.is_empty());
}

#[tokio::test]
async fn a_conversation_thinks_as_hard_as_asked() {
    let log = Arc::new(Mutex::new(Vec::<Value>::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut own = model("gpt-6-a", "2026-09-01", "openai/responses");
    own["api"]["main"]["base_url"] = json!(format!("http://127.0.0.1:{port}/v1"));
    own["experimental"]["modes"]["fast"] =
        json!({"body":{"service_tier":"priority"},"headers":{"x-speed":"fast"}});
    own["capabilities"]["reasoning"] = json!({"supported":true,"effort":["low","medium","high"],
        "default":{"type":"effort","value":"medium"}});
    let catalog = json!({"example":{"id":"example","name":"Example AI","env":["EXAMPLE_KEY"],"models":{"gpt-6-a":own}}});
    let heard = log.clone();
    let refuse = move |Json(body): Json<Value>| async move {
        heard.lock().unwrap().push(body);
        StatusCode::BAD_REQUEST
    };
    let app = Router::new()
        .route(
            "/experimental/v2.0/api.json",
            get(|| async { Json(catalog) }),
        )
        .route("/v1/responses", post(refuse));
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    let server = Server::open(&home, port, Some("EXAMPLE_KEY"));
    while server.models().await.is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let shown = server.get("model").await[0].take();
    assert_eq!(shown["variants"][2]["id"], "high");
    assert_eq!(shown["experimental"]["defaultVariant"], "medium");

    let model = json!({"providerID":"example","id":"gpt-6-a","variant":"high"});
    let session = json!({"id":"ses_hard","title":"Mine","model":model});
    server.post("session", session).await;
    server
        .post("session/ses_hard/prompt", json!({"text":"go"}))
        .await;
    server
        .post("experimental/session/ses_hard/wait", json!({}))
        .await;
    let asked = log.lock().unwrap()[0].clone();
    assert_eq!(asked["reasoning"]["effort"], "high", "{asked}");
    assert_eq!(asked["text"]["verbosity"], "low");

    // A faster way to ask for a model is one of its names here, not for the provider.
    let model = json!({"providerID":"example","id":"gpt-6-a-fast","variant":"low"});
    let session = json!({"id":"ses_fast","title":"Mine","model":model});
    server.post("session", session).await;
    server
        .post("session/ses_fast/prompt", json!({"text":"go"}))
        .await;
    server
        .post("experimental/session/ses_fast/wait", json!({}))
        .await;
    let asked = log.lock().unwrap().last().unwrap().clone();
    assert_eq!(asked["model"], "gpt-6-a");
    assert_eq!(asked["service_tier"], "priority");
    assert_eq!(asked["reasoning"]["effort"], "low");

    // One the model does not have is refused before anything is sent.
    let model = json!({"providerID":"example","id":"gpt-6-a","variant":"max"});
    let request = server.http.post(format!("{}/session", server.base));
    let request = request.json(&json!({"model":model}));
    let reply = request.basic_auth("opencode", Some(PASSWORD)).send();
    assert_eq!(reply.await.unwrap().status().as_u16(), 422);
    drop(server);
    task.abort();
}

#[tokio::test]
async fn models_of_this_computer_need_no_account() {
    let log = Arc::new(Mutex::new(Vec::<Value>::new()));
    let details = |family: &str| json!({"format":"gguf","family":family});
    let tags = json!({"models":[
        {"name":"small:4b","model":"small:4b","digest":"1","details":details("gemma")},
        {"name":"words","model":"words","digest":"2","details":details("bert")}]});
    let show = |Json(body): Json<Value>| async move {
        let chats = body["model"] == "small:4b";
        let can = if chats {
            json!(["completion", "tools"])
        } else {
            json!(["embedding"])
        };
        Json(json!({"capabilities":can,"model_info":{"gemma.context_length":131072}}))
    };
    let heard = log.clone();
    let refuse = move |Json(body): Json<Value>| async move {
        heard.lock().unwrap().push(body);
        StatusCode::BAD_REQUEST
    };
    let app = Router::new()
        .route("/own/api/tags", get(|| async { Json(tags) }))
        .route("/own/api/show", post(show))
        .route("/own/v1/chat/completions", post(refuse));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    let base = format!("http://127.0.0.1:{port}/own/v1");
    let config = json!({"snapshot":false,"providers":{"ollama":{"settings":{"baseURL":base}}}});
    std::fs::create_dir_all(home.join(".config/opencode")).unwrap();
    std::fs::write(
        home.join(".config/opencode/opencode.json"),
        config.to_string(),
    )
    .unwrap();
    let server = Server::open(&home, port, None);
    while server.models().await.is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(server.models().await, ["small:4b"]);
    let own = server.get("model").await[0].take();
    assert_eq!(own["limit"], json!({"context":131072,"output":32000}));
    assert_eq!(own["capabilities"]["tools"], true);
    assert_eq!(server.get("provider").await[0]["name"], "Ollama");

    let model = json!({"providerID":"ollama","id":"small:4b"});
    let session = json!({"id":"ses_near","title":"Mine","model":model});
    server.post("session", session).await;
    server
        .post("session/ses_near/prompt", json!({"text":"go"}))
        .await;
    server
        .post("experimental/session/ses_near/wait", json!({}))
        .await;
    assert_eq!(log.lock().unwrap()[0]["model"], "small:4b");
    drop(server);
    task.abort();
}

#[tokio::test]
async fn an_account_says_which_models_and_speeds_it_opens() {
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let heard = asked.clone();
    let offers = move |headers: HeaderMap| async move {
        let bearer = headers[header::AUTHORIZATION].to_str().unwrap().to_owned();
        heard.lock().unwrap().push(bearer);
        let own = |slug: &str, visibility: &str, tiers: Value| json!({"slug":slug,"visibility":visibility,"supported_in_api":true,"service_tiers":tiers});
        Json(
            json!({"models":[own("new","list",json!([])),own("old","hide",json!([{"id":"priority"}]))]}),
        )
    };
    let app = Router::new()
        .route(
            "/experimental/v2.0/api.json",
            get(|| async { Json(source()) }),
        )
        .route("/v1/models", get(offers));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    let server = Server::open(&home, port, None);
    while server.get("integration").await == json!([]) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let account = json!({"type":"oauth","methodID":"chatgpt-token-sharing","access":"own","refresh":"b",
        "expires":4_000_000_000_000_i64});
    let account = json!({"integrationID":"openai","value":account});
    server.post("credential", account).await;
    // The answer of the account replaces what the catalog supposes.
    for _ in 0..500 {
        if server.models().await == ["new"] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(server.models().await, ["new"]);
    assert_eq!(asked.lock().unwrap()[0], "Bearer own");
    drop(server);
    task.abort();
}

#[tokio::test]
async fn providers_of_the_user_are_asked_as_written() {
    let log = Arc::new(Mutex::new(Vec::<(String, HeaderMap, Value)>::new()));
    let heard = log.clone();
    let refuse = move |uri: axum::http::Uri, headers: HeaderMap, Json(body): Json<Value>| async move {
        heard
            .lock()
            .unwrap()
            .push((uri.path().to_owned(), headers, body));
        StatusCode::BAD_REQUEST
    };
    let app = Router::new().fallback(post(refuse));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    let at = |name: &str| format!("http://127.0.0.1:{port}/{name}/v1");
    let config = json!({"snapshot":false,
        "provider":{"older":{"npm":"@ai-sdk/openai-compatible","name":"Older",
            "options":{"baseURL":at("older"),"apiKey":"k-old","headers":{"X-Old":"1"}},
            "models":{"a":{"name":"Model A","tool_call":true,"limit":{"context":90000,"output":800},
                    "options":{"custom":7},"variants":{"deep":{"reasoningEffort":"xhigh"}}},
                "gone":{"status":"deprecated"}}}},
        "providers":{"newer":{"package":"@opencode/ai/providers/minimax/chat",
            "settings":{"baseURL":at("newer")},
            "models":{"m":{"modelID":"real","settings":{"reasoningEffort":"low"},"body":{"top":1}}}},
            "unknown":{"package":"aisdk:nobody-has-this","models":{"m":{}}}}});
    std::fs::create_dir_all(home.join(".config/opencode")).unwrap();
    let file = home.join(".config/opencode/opencode.json");
    std::fs::write(file, config.to_string()).unwrap();
    let server = Server::open(&home, port, None);
    let mut models = server.models().await;
    models.sort();
    assert_eq!(models, ["a", "m"]);
    let own = server.get("model").await;
    let own = own.as_array().unwrap();
    let own = own.iter().find(|own| own["id"] == "a").unwrap();
    assert_eq!(own["name"], "Model A");
    assert_eq!(own["limit"], json!({"context":90000,"output":800}));
    assert_eq!(own["variants"][0]["id"], "deep");

    for (session, provider, id, variant) in [
        ("ses_old", "older", "a", Some("deep")),
        ("ses_new", "newer", "m", None),
    ] {
        let mut model = json!({"providerID":provider,"id":id});
        if let Some(variant) = variant {
            model["variant"] = json!(variant);
        }
        let body = json!({"id":session,"title":"Mine","model":model});
        server.post("session", body).await;
        let path = format!("session/{session}/prompt");
        server.post(&path, json!({"text":"go"})).await;
        let path = format!("experimental/session/{session}/wait");
        server.post(&path, json!({})).await;
    }
    let log = log.lock().unwrap();
    let (path, headers, body) = &log[0];
    assert_eq!(path, "/older/v1/chat/completions");
    assert_eq!(headers["authorization"], "Bearer k-old");
    assert_eq!(headers["x-old"], "1");
    assert_eq!(body["custom"], 7);
    assert_eq!(body["reasoning_effort"], "xhigh");
    let (path, headers, body) = &log[1];
    assert_eq!(path, "/newer/v1/chat/completions");
    // Asked without an account, since nothing says it needs one.
    assert!(!headers.contains_key("authorization"));
    assert_eq!(body["model"], "real");
    assert_eq!(body["reasoning_effort"], "low");
    assert_eq!(body["top"], 1);
    drop(server);
    task.abort();
}

type Log = Arc<Mutex<Vec<(String, HeaderMap, Value)>>>;

#[tokio::test]
async fn clouds_are_asked_where_and_as_the_account_says() {
    let log = Log::default();
    let heard = log.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let entry = |id: &str, sdk: &str, path: &str| {
        let mut own = model(id, "2026-09-01", sdk);
        own["api"]["main"]["base_url"] = json!(format!("http://127.0.0.1:{port}/{path}"));
        own
    };
    let source = json!({
        "amazon-bedrock":{"id":"amazon-bedrock","name":"Amazon Bedrock","env":["AWS_ACCESS_KEY_ID","AWS_REGION"],
            "models":{"claude":entry("anthropic.claude-opus-5-6","amazon-bedrock","aws/${AWS_REGION}")}},
        "cloudflare-ai-gateway":{"id":"cloudflare-ai-gateway","name":"Cloudflare","env":["CLOUDFLARE_ACCOUNT_ID"],
            "models":{"other":entry("other/model","cloudflare-ai-gateway","cf/${CLOUDFLARE_ACCOUNT_ID}/v1")}},
        "google-vertex":{"id":"google-vertex","name":"Vertex","env":["GOOGLE_VERTEX_PROJECT"],
            "models":{"claude":entry("claude","google-vertex/messages","${GOOGLE_VERTEX_PROJECT}")}},
        "infomaniak":{"id":"infomaniak","name":"Infomaniak","env":["INFOMANIAK_API_KEY","INFOMANIAK_PRODUCT_ID"],
            "models":{"apertus":entry("apertus","openai-compatible","ai/${INFOMANIAK_PRODUCT_ID}/v1")}}
    });
    let refuse = move |uri: axum::http::Uri, headers: HeaderMap, Json(body): Json<Value>| async move {
        let path = uri.path().to_owned();
        heard.lock().unwrap().push((path, headers, body));
        StatusCode::BAD_REQUEST
    };
    let app = Router::new()
        .route(
            "/experimental/v2.0/api.json",
            get(async move || Json(source.clone())),
        )
        .fallback(post(refuse));
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    std::fs::create_dir(home.join(".aws")).unwrap();
    let keys = "[work]\naws_access_key_id = AKIAWORK\naws_secret_access_key = hidden\n";
    std::fs::write(home.join(".aws/credentials"), keys).unwrap();
    let server = Server::open(&home, port, None);
    while server.get("integration/infomaniak").await["name"] != "Infomaniak" {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // The form asks what the address needs, and only the variables of a key count as one.
    let own = server.get("integration/cloudflare-ai-gateway").await;
    assert_eq!(own["methods"][0]["form"][0]["key"], "accountId");
    assert_eq!(own["methods"][0]["form"][1]["key"], "gatewayId");
    assert!(!own["methods"][1].to_string().contains("ACCOUNT_ID"));
    let own = server.get("integration/amazon-bedrock").await;
    let env = json!({"type":"env","names":["AWS_BEARER_TOKEN_BEDROCK"]});
    assert!(own["methods"].as_array().unwrap().contains(&env));
    let profile = own["methods"].as_array().unwrap().iter();
    let profile = profile.into_iter().find(|own| own["id"] == "aws-profile");
    assert_eq!(profile.unwrap()["form"][0]["options"][0]["value"], "work");

    // An answer that would send the key elsewhere is refused, and so is a missing one.
    for answer in [json!({}), json!({"productId":"1/../@evil.example"})] {
        let request = server.http.post(format!(
            "{}/integration/infomaniak/connect/key",
            server.base
        ));
        let request = request.basic_auth("opencode", Some(PASSWORD));
        let reply = request.json(&json!({"key":"k","answer":answer})).send();
        assert_eq!(reply.await.unwrap().status(), StatusCode::BAD_REQUEST);
    }
    assert!(server.models().await.is_empty());
    let connect = async |id: &str, body: Value| {
        server
            .post(
                &format!(
                    "integration/{id}/connect/{}",
                    if body["key"].is_null() {
                        "external"
                    } else {
                        "key"
                    }
                ),
                body,
            )
            .await;
    };
    connect(
        "infomaniak",
        json!({"key":"k-info","answer":{"productId":"77"}}),
    )
    .await;
    let gateway = json!({"accountId":"acc","gatewayId":"gate"});
    connect(
        "cloudflare-ai-gateway",
        json!({"key":"k-cf","answer":gateway}),
    )
    .await;
    let profile = json!({"profile":"work","region":"eu-west-3"});
    connect(
        "amazon-bedrock",
        json!({"methodID":"aws-profile","answer":profile}),
    )
    .await;
    // A key does not open Claude at Google, so it is not shown.
    connect("google-vertex", json!({"key":"k-gcp"})).await;
    let mut models = server.models().await;
    models.sort();
    assert_eq!(
        models,
        ["anthropic.claude-opus-5-6", "apertus", "other/model"]
    );

    for (session, provider, id) in [
        ("ses_info", "infomaniak", "apertus"),
        ("ses_cf", "cloudflare-ai-gateway", "other/model"),
        ("ses_aws", "amazon-bedrock", "anthropic.claude-opus-5-6"),
    ] {
        let body = json!({"id":session,"title":"Mine","model":{"providerID":provider,"id":id}});
        server.post("session", body).await;
        server
            .post(&format!("session/{session}/prompt"), json!({"text":"go"}))
            .await;
        server
            .post(&format!("experimental/session/{session}/wait"), json!({}))
            .await;
    }
    let log = log.lock().unwrap();
    let asked = |start: &str| log.iter().find(|own| own.0.starts_with(start)).unwrap();
    let (path, headers, _) = asked("/ai");
    assert_eq!(path, "/ai/77/v1/chat/completions");
    assert_eq!(headers["authorization"], "Bearer k-info");
    let (path, headers, _) = asked("/cf");
    assert_eq!(path, "/cf/acc/v1/chat/completions");
    assert_eq!(headers["cf-aig-gateway-id"], "gate");
    let (path, headers, body) = asked("/aws");
    assert!(
        path.starts_with("/aws/eu-west-3/model/anthropic.claude-opus-5-6/converse-stream"),
        "{path}"
    );
    let signed = headers["authorization"].to_str().unwrap();
    assert!(
        signed.contains("AKIAWORK/") && signed.contains("/eu-west-3/bedrock/"),
        "{signed}"
    );
    // Where and as whom to ask is not said to the model.
    assert!(
        !body.to_string().contains("eu-west-3") && !body.to_string().contains("work\""),
        "{body}"
    );
    drop(server);
    task.abort();
}

#[tokio::test]
async fn copilot_signs_in_with_a_code_and_opens_what_the_account_has() {
    let log = Log::default();
    let heard = log.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut listed = model("gone", "2026-09-01", "openai-compatible");
    listed["api"]["main"]["base_url"] = json!("https://api.githubcopilot.com");
    let source = json!({"github-copilot":{"id":"github-copilot","name":"GitHub Copilot",
        "env":["GITHUB_TOKEN"],"models":{"gone":listed}}});
    let own = |id: &str, path: &str, picked: bool| {
        json!({"id":id,"name":format!("Live {id}"),"version":"2026-09-02","model_picker_enabled":picked,
            "supported_endpoints":[path],"capabilities":{"family":"f",
                "limits":{"max_context_window_tokens":200_000,"max_output_tokens":8000,"max_prompt_tokens":190_000},
                "supports":{"tool_calls":true,"adaptive_thinking":true,"reasoning_effort":["low","high"]}}})
    };
    let models = json!({"data":[own("claude","/v1/messages",true),own("gpt","/responses",true),
        own("gemini","/chat/completions",true),own("hidden","/responses",false),{"id":"broken"}]});
    let polls = Arc::new(Mutex::new(0));
    let token = move |Json(body): Json<Value>| async move {
        assert_eq!(body["device_code"], "device");
        let mut polls = polls.lock().unwrap();
        *polls += 1;
        Json(match *polls {
            1 => json!({"error":"authorization_pending"}),
            _ => json!({"access_token":"gho_token"}),
        })
    };
    let refuse = move |uri: axum::http::Uri, headers: HeaderMap, Json(body): Json<Value>| async move {
        let path = uri.path().to_owned();
        heard.lock().unwrap().push((path, headers, body));
        StatusCode::BAD_REQUEST
    };
    let user = move |headers: HeaderMap| async move {
        assert_eq!(headers["authorization"], "Bearer gho_token");
        Json(
            json!({"chat_enabled":true,"endpoints":{"api":format!("http://127.0.0.1:{port}/plan/")}}),
        )
    };
    let device = || async {
        Json(
            json!({"verification_uri":"https://github.com/login/device","user_code":"ABCD-1234",
            "device_code":"device","interval":1}),
        )
    };
    let app = Router::new()
        .route(
            "/experimental/v2.0/api.json",
            get(async move || Json(source.clone())),
        )
        .route("/login/device/code", post(device))
        .route("/login/oauth/access_token", post(token))
        .route("/copilot_internal/user", get(user))
        .route("/plan/models", get(async move || Json(models.clone())))
        .fallback(post(refuse));
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    // This one is for all of GitHub, and says nothing about Copilot.
    let server = Server::open(&home, port, Some("GITHUB_TOKEN"));
    while server.get("integration/github-copilot").await["name"] != "GitHub Copilot" {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let own = server.get("integration/github-copilot").await;
    let methods = own["methods"].as_array().unwrap();
    assert_eq!(methods[0]["id"], "device");
    assert_eq!(
        methods[1],
        json!({"type":"env","names":["COPILOT_GITHUB_TOKEN"]})
    );
    assert_eq!((methods.len(), &own["connections"]), (2, &json!([])));
    assert!(server.models().await.is_empty());

    let body = json!({"methodID":"device","answer":{"deploymentType":"github.com"}});
    let begun = server
        .post("integration/github-copilot/connect/oauth", body)
        .await;
    assert_eq!(begun["data"]["url"], "https://github.com/login/device");
    assert_eq!(begun["data"]["instructions"], "Enter code: ABCD-1234");
    let mut models = vec![];
    for _ in 0..500 {
        models = server.models().await;
        models.sort();
        if models.len() == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(models, ["claude", "gemini", "gpt"]);

    for id in ["claude", "gemini", "gpt"] {
        let session = format!("ses_{id}");
        let chosen = json!({"providerID":"github-copilot","id":id,"variant":"high"});
        let body = json!({"id":session,"title":"Mine","model":chosen});
        server.post("session", body).await;
        server
            .post(&format!("session/{session}/prompt"), json!({"text":"go"}))
            .await;
        server
            .post(&format!("experimental/session/{session}/wait"), json!({}))
            .await;
    }
    let log = log.lock().unwrap();
    for (path, model) in [
        ("/plan/v1/messages", "claude"),
        ("/plan/chat/completions", "gemini"),
        ("/plan/responses", "gpt"),
    ] {
        let known = || log.iter().map(|own| &own.0).collect::<Vec<_>>();
        let asked = log.iter().find(|own| own.0 == path);
        let (_, headers, body) = asked.unwrap_or_else(|| panic!("{path}: {:?}", known()));
        assert_eq!(body["model"], model);
        let one = |name: &str| headers.get_all(name).iter().collect::<Vec<_>>();
        assert_eq!(one("authorization"), ["Bearer gho_token"]);
        assert!(one("x-api-key").is_empty(), "{path}");
        assert_eq!(one("x-initiator"), ["user"]);
        assert_eq!(one("x-interaction-type"), ["conversation-agent"]);
        assert_eq!(one("openai-intent"), ["conversation-edits"]);
        assert_eq!(one("x-github-api-version"), ["2026-08-01"]);
        assert_eq!(one("user-agent").len(), 1);
        assert!(body.to_string().contains("high"), "{body}");
    }
    drop(log);
    drop(server);
    task.abort();
}
