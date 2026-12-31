//! Accounts against a local stand-in for OpenAI: its sign-in, its keys and its Responses API.
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::signature::RsaKeyPair;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::Permissions,
    io::{BufRead, BufReader, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

const PASSWORD: &str = "fixture-launch-password-0123456789abcdef";

const SHARING: &str = "chatgpt-token-sharing";

/// Stands in for Codex, which is asked for limits.
const CODEX: &str = r##"#!/bin/sh
while IFS= read -r line; do case "$line" in
  *'"id":1'*) echo '{"id":1,"result":{}}';;
  *account/read*) echo '{"id":2,"result":{"account":{"type":"chatgpt","email":"EMAIL"}}}';;
  *rateLimits*) echo '{"id":3,"result":{"rateLimits":{"limitId":"codex","planType":"pro","primary":{"usedPercent":12,"windowDurationMins":10080,"resetsAt":4102444800}}}}';;
esac; done
"##;

struct Openai {
    signer: RsaKeyPair,
    nonce: Mutex<String>,
    /// Seconds the next tokens last.
    lifetime: Mutex<i64>,
    refuse: Mutex<bool>,
    forge: Mutex<bool>,
    grants: Mutex<Vec<HashMap<String, String>>>,
    asked: Mutex<Vec<(String, bool, Value)>>,
}
type Shared = Arc<Openai>;

fn signer() -> RsaKeyPair {
    let run = |arguments: &[&str], input: &[u8]| {
        let mut child = Command::new("/usr/bin/openssl")
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap().stdout
    };
    let pem = run(&["genrsa", "2048"], b"");
    let der = run(&["pkcs8", "-topk8", "-nocrypt", "-outform", "DER"], &pem);
    RsaKeyPair::from_pkcs8(&der).unwrap()
}

impl Openai {
    fn token(&self, client: &str) -> String {
        let part = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let end = chrono::Utc::now().timestamp() + 600;
        let content = format!(
            "{}.{}",
            part(json!({"alg":"RS256","kid":"one"})),
            part(
                json!({"iss":"https://auth.openai.com","aud":client,"sub":"user","exp":end,
                "nonce":*self.nonce.lock().unwrap(),"email":"user@example.com",
                "https://api.openai.com/auth":{"chatgpt_account_id":"workspace"}})
            )
        );
        let mut signature = vec![0; self.signer.public().modulus_len()];
        self.signer
            .sign(
                &ring::signature::RSA_PKCS1_SHA256,
                &ring::rand::SystemRandom::new(),
                content.as_bytes(),
                &mut signature,
            )
            .unwrap();
        if *self.forge.lock().unwrap() {
            signature[0] ^= 1;
        }
        format!("{content}.{}", URL_SAFE_NO_PAD.encode(signature))
    }
}

async fn keys(State(openai): State<Shared>) -> Json<Value> {
    let key: ring::rsa::PublicKeyComponents<Vec<u8>> = openai.signer.public().into();
    let encode = |bytes| URL_SAFE_NO_PAD.encode(bytes);
    Json(
        json!({"keys":[{"kty":"RSA","kid":"one","alg":"RS256","n":encode(key.n),"e":encode(key.e)}]}),
    )
}

async fn token(State(openai): State<Shared>, body: String) -> Response {
    let form: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    let client = form["client_id"].clone();
    let renewal = form["grant_type"] == "refresh_token";
    let count = {
        let mut grants = openai.grants.lock().unwrap();
        grants.push(form);
        grants.len()
    };
    if renewal && *openai.refuse.lock().unwrap() {
        let refusal = Json(json!({"error":"invalid_grant"}));
        return (StatusCode::BAD_REQUEST, refusal).into_response();
    }
    let mut reply = json!({"access_token":format!("access-{count}"),"refresh_token":format!("refresh-{count}"),
        "expires_in":*openai.lifetime.lock().unwrap(),"scope":"openid chatgpt.tokens.use.direct"});
    if !renewal {
        reply["id_token"] = json!(openai.token(&client));
    }
    Json(reply).into_response()
}

async fn device_code(Json(body): Json<Value>) -> Json<Value> {
    assert!(body["client_id"].is_string());
    Json(json!({"device_auth_id":"device","user_code":"ABCD-1234","interval":"1"}))
}

async fn device_token(Json(body): Json<Value>) -> Json<Value> {
    assert_eq!(
        body,
        json!({"device_auth_id":"device","user_code":"ABCD-1234"})
    );
    Json(json!({"authorization_code":"typed","code_verifier":"theirs"}))
}

async fn revoke(State(openai): State<Shared>, body: String) -> StatusCode {
    let form = url::form_urlencoded::parse(body.as_bytes()).into_owned();
    openai.grants.lock().unwrap().push(form.collect());
    StatusCode::OK
}

async fn responses(State(openai): State<Shared>, headers: HeaderMap, body: Bytes) -> Response {
    let packed = headers.get("content-encoding").is_some_and(|v| v == "zstd");
    let body = if packed {
        zstd::bulk::decompress(&body, 1 << 20).unwrap()
    } else {
        body.to_vec()
    };
    let mut body: Value = serde_json::from_slice(&body).unwrap();
    if let Some(session) = headers.get("session-id") {
        body["session"] = json!(session.to_str().unwrap());
    }
    if let Some(workspace) = headers.get("chatgpt-account-id") {
        body["workspace"] = json!(workspace.to_str().unwrap());
    }
    let limited = body.to_string().contains("too much");
    let bearer = headers[header::AUTHORIZATION].to_str().unwrap().to_owned();
    openai.asked.lock().unwrap().push((bearer, packed, body));
    if limited {
        let refusal =
            json!({"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"limit"}});
        return (StatusCode::TOO_MANY_REQUESTS, Json(refusal)).into_response();
    }
    let item = json!({"type":"message","id":"msg_1","role":"assistant","status":"completed","content":[{"type":"output_text","text":"hello","annotations":[]}]});
    let events = [
        json!({"type":"response.created","response":{"id":"resp_1"}}),
        json!({"type":"response.output_item.added","output_index":0,"item":{"type":"message","id":"msg_1","role":"assistant","status":"in_progress","content":[]}}),
        json!({"type":"response.content_part.added","item_id":"msg_1","output_index":0,"content_index":0,"part":{"type":"output_text","text":"","annotations":[]}}),
        json!({"type":"response.output_text.delta","item_id":"msg_1","output_index":0,"content_index":0,"delta":"hello"}),
        json!({"type":"response.output_text.done","item_id":"msg_1","output_index":0,"content_index":0,"text":"hello"}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":{"id":"resp_1","status":"completed","output":[item],"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}}),
    ];
    let body = events.iter().map(|event| {
        let kind = event["type"].as_str().unwrap();
        format!("event: {kind}\ndata: {event}\n\n")
    });
    let kind = [(header::CONTENT_TYPE, "text/event-stream")];
    (kind, body.collect::<String>()).into_response()
}

struct Server {
    process: Child,
    base: String,
    http: reqwest::Client,
}

impl Server {
    fn open(home: &Path, port: u16) -> Self {
        let base = format!("http://127.0.0.1:{port}/v1");
        let config = json!({"database":home.join("interactive.sqlite"),"dataDir":home,"password":PASSWORD,"signInPort":port,
            "localModels":[{"providerID":"openai","id":"gpt-test","remote":{"api":"openai","baseURL":base,"integration":"openai"},
                "catalog":{"context":8192,"output":2048,"released":1700000000000u64}}],
            "interactive":{"directory":home}});
        Self::start(home, &config)
    }

    /// With the models of a catalog, as the app does.
    fn listed(home: &Path, port: u16) -> Self {
        let config = json!({"database":home.join("interactive.sqlite"),"dataDir":home,"password":PASSWORD,
            "catalog":{"port":port},"signInPort":port,"interactive":{"directory":home,"config":{}}});
        Self::start(home, &config)
    }

    fn start(home: &Path, config: &Value) -> Self {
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

    async fn send(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut request = self
            .http
            .request(method, format!("{}/{path}", self.base))
            .basic_auth("opencode", Some(PASSWORD));
        if !body.is_null() {
            request = request.json(&body);
        }
        let reply = request.send().await.unwrap();
        let status = reply.status();
        let text = reply.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or_default())
    }

    async fn get(&self, path: &str) -> Value {
        let (status, mut body) = self.send("GET", path, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        body["data"].take()
    }

    async fn ask(&self, sid: &str, text: &str) -> Value {
        self.send("POST", "session", json!({"id":sid})).await;
        let path = format!("session/{sid}/prompt");
        let (status, body) = self.send("POST", &path, json!({"text":text})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        self.send(
            "POST",
            &format!("experimental/session/{sid}/wait"),
            json!({}),
        )
        .await;
        self.get(&format!("session/{sid}/message?order=asc")).await
    }

    /// Starts a sign-in and returns it with the address the browser would be sent back to.
    async fn sign_in(
        &self,
        openai: &Shared,
        method: &str,
    ) -> (String, HashMap<String, String>, String) {
        let path = "integration/openai/connect/oauth";
        let input = json!({"methodID":method});
        let (status, body) = self.send("POST", path, input).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let url = url::Url::parse(body["data"]["url"].as_str().unwrap()).unwrap();
        let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
        *openai.nonce.lock().unwrap() = query.get("nonce").cloned().unwrap_or_default();
        let back = format!("{}?state={}", query["redirect_uri"], query["state"]);
        let key = body["data"]["attemptID"].as_str().unwrap();
        (format!("{path}/{key}"), query, back)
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
async fn accounts_connect_renew_expire_and_leave() {
    let openai = Arc::new(Openai {
        signer: signer(),
        nonce: Default::default(),
        lifetime: Mutex::new(3600),
        refuse: Default::default(),
        forge: Default::default(),
        grants: Default::default(),
        asked: Default::default(),
    });
    let app = Router::new()
        .route("/.well-known/jwks.json", get(keys))
        .route("/api/accounts/oauth/token", post(token))
        .route("/api/accounts/oauth/revoke", post(revoke))
        .route("/oauth/token", post(token))
        .route("/api/accounts/deviceauth/usercode", post(device_code))
        .route("/api/accounts/deviceauth/token", post(device_token))
        .route("/v1/responses", post(responses))
        .with_state(openai.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    let server = Server::open(&home, port);
    let asked = || openai.asked.lock().unwrap().last().unwrap().clone();
    let granted = || openai.grants.lock().unwrap().last().unwrap().clone();

    // Nothing is offered before an account is connected.
    assert_eq!(server.get("model").await, json!([]));
    assert_eq!(server.get("model/default").await, Value::Null);
    let (status, _) = server.send("POST", "session", json!({})).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let info = server.get("integration/openai").await;
    assert_eq!(info["connections"], json!([]));
    let labels = info["methods"].as_array().unwrap().iter();
    let labels: Vec<_> = labels.filter(|m| m["type"] == "oauth").collect();
    assert_eq!(labels.len(), 3);
    assert_eq!(labels[0]["label"], "Codex browser");
    let (status, _) = server.send("GET", "integration/unknown", Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A key works at once, and OpenAI is not asked for an output limit.
    let path = "integration/openai/connect/key";
    let (status, _) = server.send("POST", path, json!({"key":" "})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = server.send("POST", path, json!({"key":"sk-one"})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(server.get("model").await[0]["id"], "gpt-test");
    let messages = server.ask("ses_key", "hi").await;
    assert!(messages.to_string().contains("hello"), "{messages}");
    let (bearer, packed, body) = asked();
    assert_eq!((bearer.as_str(), packed), ("Bearer sk-one", false));
    assert!(body["max_output_tokens"].is_null() && body["session"].is_null());

    // A sign-in whose identity cannot be trusted saves nothing.
    *openai.forge.lock().unwrap() = true;
    let (attempt, query, back) = server.sign_in(&openai, SHARING).await;
    assert_eq!(query["client_id"], "dynamic_agent_client");
    assert_eq!(query["agent_name_hint"], "ArcCode");
    let stranger = format!("{}?state=other&code=a", query["redirect_uri"]);
    let page = server.http.get(stranger).send().await.unwrap();
    assert_eq!(page.status(), StatusCode::BAD_REQUEST);
    assert_eq!(server.get(&attempt).await["status"], "pending");
    let page = server
        .http
        .get(format!("{back}&code=a&client_id=app"))
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::BAD_REQUEST);
    let state = server.get(&attempt).await;
    assert_eq!(state["status"], "failed");
    assert!(state["message"].as_str().unwrap().contains("ID token"));
    assert_eq!(server.get("credential").await.as_array().unwrap().len(), 1);
    *openai.forge.lock().unwrap() = false;

    // A cancelled one is forgotten, and its port closes.
    let (attempt, _, back) = server.sign_in(&openai, SHARING).await;
    server.send("DELETE", &attempt, Value::Null).await;
    let (status, _) = server.send("GET", &attempt, Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(server.http.get(&back).send().await.is_err());

    // Two renewals wanted at once use the single-use token once.
    *openai.lifetime.lock().unwrap() = 60;
    let (attempt, _, back) = server.sign_in(&openai, SHARING).await;
    let page = server
        .http
        .get(format!("{back}&code=b&client_id=app"))
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    assert!(page.text().await.unwrap().contains("Signed in"));
    assert_eq!(server.get(&attempt).await["status"], "complete");
    let info = server.get("integration/openai").await;
    assert_eq!(info["connections"][0]["method"], "oauth");
    assert_eq!(info["connections"][0]["label"], "OpenAI 2");
    assert_eq!(info["connections"][1]["method"], "key");
    *openai.lifetime.lock().unwrap() = 3600;
    let before = openai.grants.lock().unwrap().len();
    let (one, two) = tokio::join!(server.ask("ses_a", "hi"), server.ask("ses_b", "hi"));
    assert!(one.to_string().contains("hello") && two.to_string().contains("hello"));
    assert_eq!(openai.grants.lock().unwrap().len(), before + 1);
    assert_eq!(granted()["grant_type"], "refresh_token");
    let (bearer, packed, body) = asked();
    assert_eq!(bearer, format!("Bearer access-{}", before + 1));
    assert!(packed && body["session"].as_str().unwrap().starts_with("ses_"));

    // A used up plan is said as such, without insisting.
    let before = openai.asked.lock().unwrap().len();
    server.ask("ses_limit", "too much").await;
    assert_eq!(openai.asked.lock().unwrap().len(), before + 1);

    // A sign-in OpenAI ended asks for a new one, also after a restart, and never uses the key instead.
    let accounts = server.get("credential").await;
    let account = accounts.as_array().unwrap().last().unwrap().clone();
    assert_eq!(account["active"], true);
    drop(server);
    let database = rusqlite::Connection::open(home.join("interactive.sqlite")).unwrap();
    database
        .execute(
            "UPDATE credential SET value=json_set(value,'$.expires',1) WHERE id=?",
            [account["id"].as_str().unwrap()],
        )
        .unwrap();
    drop(database);
    let server = Server::open(&home, port);
    *openai.refuse.lock().unwrap() = true;
    let before = openai.asked.lock().unwrap().len();
    server.ask("ses_a", "again").await;
    assert_eq!(openai.asked.lock().unwrap().len(), before);
    let info = server.get("integration/openai").await;
    assert_eq!(info["connections"][0]["status"]["status"], "needs_auth");
    assert_eq!(server.get("model").await, json!([]));
    *openai.refuse.lock().unwrap() = false;

    // Signing in again, here with a pasted address, replaces it under the same name.
    let (attempt, query, back) = server.sign_in(&openai, SHARING).await;
    assert_eq!(query["client_id"], "app");
    assert_eq!(query["login_hint"], "user@example.com");
    let path = format!("{attempt}/complete");
    let (status, _) = server.send("POST", &path, json!({"code":"b"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let input = json!({"code":format!("{back}&code=c")});
    let (status, _) = server.send("POST", &path, input).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    while server.get(&attempt).await["status"] == "pending" {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let info = server.get("integration/openai").await;
    let connections = info["connections"].as_array().unwrap();
    assert_eq!(connections.len(), 2);
    assert_eq!(connections[0]["label"], "OpenAI 2");
    assert!(connections[0]["status"].is_null());
    let messages = server.ask("ses_a", "back").await;
    assert_eq!(messages.to_string().matches("\"hello\"").count(), 2);

    // Switching and leaving.
    let [oauth, key] = [0, 1].map(|n| connections[n]["id"].as_str().unwrap().to_owned());
    let path = format!("credential/{key}/activate");
    // Codex says how much is left, when it is signed in to the same account.
    let bin = home.join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let codex = |email: &str| {
        let program = CODEX.replace("EMAIL", email);
        std::fs::write(bin.join("codex"), program).unwrap();
        std::fs::set_permissions(bin.join("codex"), Permissions::from_mode(0o700)).unwrap();
    };
    codex("other@example.com");
    let told = server.get("experimental/limits?age=5").await;
    assert_eq!(
        (&told[0]["problem"], &told[0]["windows"]),
        (&json!("account"), &json!([])),
        "{told}"
    );
    codex("User@example.com");
    let told = server.get("experimental/limits?age=5").await;
    assert_eq!(
        (&told[0]["credentialID"], &told[0]["plan"]),
        (&json!(oauth), &json!("pro")),
        "{told}"
    );
    assert_eq!(told[0]["windows"][0]["used"], 12.0);
    // The idle sidebar only asks for the selected provider, without sending a prompt.
    let before = openai.asked.lock().unwrap().len();
    let idle = server
        .get("experimental/limits?age=300&provider=openai")
        .await;
    assert_eq!(idle[0]["credentialID"], oauth);
    assert_eq!(idle[0]["windows"][0]["used"], 12.0);
    assert_eq!(
        server
            .get("experimental/limits?provider=claude-agent")
            .await,
        json!([])
    );
    assert_eq!(openai.asked.lock().unwrap().len(), before);
    server.send("POST", &path, Value::Null).await;
    assert_eq!(server.get("experimental/limits?age=5").await, json!([]));
    server.ask("ses_key", "hi").await;
    assert_eq!(asked().0, "Bearer sk-one");
    let path = format!("credential/{oauth}");
    let (status, _) = server.send("DELETE", &path, Value::Null).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(granted()["token_type_hint"], "refresh_token");
    let path = format!("credential/{key}");
    server.send("DELETE", &path, Value::Null).await;
    assert_eq!(server.get("credential").await, json!([]));
    assert_eq!(server.get("model").await, json!([]));

    // Codex sign-ins need no name, and their requests say which workspace they are for.
    *openai.lifetime.lock().unwrap() = 60;
    let (attempt, query, back) = server.sign_in(&openai, "chatgpt-browser").await;
    assert_eq!(query["originator"], "opencode");
    assert!(query["redirect_uri"].starts_with("http://localhost:"));
    assert!(!query.contains_key("agent_name_hint"));
    let page = server.http.get(format!("{back}&code=d")).send();
    assert_eq!(page.await.unwrap().status(), StatusCode::OK);
    assert_eq!(server.get(&attempt).await["status"], "complete");
    assert_eq!(granted()["client_id"], query["client_id"]);
    assert!(!granted().contains_key("resource"));
    server.ask("ses_key", "hi").await;
    assert_eq!(granted()["grant_type"], "refresh_token");
    let (_, packed, body) = asked();
    assert!(packed && body["session"] == "ses_key" && body["workspace"] == "workspace");
    assert_eq!(body["prompt_cache_key"], "ses_key");
    // A copy starts with the same prompts, which the provider still knows.
    let (_, copy) = server.send("POST", "session/ses_key/fork", json!({})).await;
    let copy = copy["data"]["id"].as_str().unwrap().to_owned();
    server.ask(&copy, "more").await;
    let (_, _, body) = asked();
    assert!(body["session"] == "ses_key" && body["prompt_cache_key"] == "ses_key");
    let account = server.get("credential").await[0]["id"].clone();
    let path = format!("credential/{}", account.as_str().unwrap());
    server.send("DELETE", &path, Value::Null).await;
    assert_eq!(granted()["grant_type"], "refresh_token");

    // With a code typed on another device, nothing comes back to this computer.
    let input = json!({"methodID":"chatgpt-headless"});
    let path = "integration/openai/connect/oauth";
    let (_, body) = server.send("POST", path, input).await;
    assert_eq!(body["data"]["instructions"], "Enter code: ABCD-1234");
    assert!(body["data"]["paste"].is_null());
    let attempt = format!("{path}/{}", body["data"]["attemptID"].as_str().unwrap());
    while server.get(&attempt).await["status"] == "pending" {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(server.get(&attempt).await["status"], "complete");
    assert_eq!(granted()["code_verifier"], "theirs");

    // Stopping does not wait for a browser that never comes back.
    server.sign_in(&openai, SHARING).await;
    drop(server);
    task.abort();
}

#[tokio::test]
async fn a_free_account_of_openrouter_only_shows_what_it_can_use() {
    let credit = Arc::new(Mutex::new(false));
    let (paid, asked) = (credit.clone(), Arc::new(Mutex::new(Value::Null)));
    let seen = asked.clone();
    let model = |id: &str, price: u32, tools: bool| {
        json!({"id":id,"type":"chat","name":id,"release_date":"2026-09-15","modalities":{"input":["text"],"output":["text"]},
            "capabilities":{"tools":{"supported":tools}},"limit":{"context":9000,"output":900},
            "cost":{"text":{"input":{"price":price},"output":{"price":price}}},
            "api":{"main":{"base_url":"https://openrouter.ai/api/v1","sdk":{"opencodeai":"@opencode/ai/providers/openrouter"}}}})
    };
    let catalog = json!({"openrouter":{"id":"openrouter","name":"OpenRouter","env":["OPENROUTER_API_KEY"],"models":{
        "a/free":model("a/free",0,true),"a/song":model("a/song",0,false),"a/paid":model("a/paid",3,true)}}});
    let app = Router::new()
        .route(
            "/openrouter/api/v1/auth/keys",
            post(async move |Json(body): Json<Value>| {
                *seen.lock().unwrap() = body;
                Json(json!({"key":"sk-or-one","user_id":"user"}))
            }),
        )
        .route(
            "/openrouter/api/v1/key",
            get(async move |headers: HeaderMap| {
                assert_eq!(headers["authorization"], "Bearer sk-or-one");
                Json(json!({"data":{"is_free_tier":!*paid.lock().unwrap()}}))
            }),
        )
        .fallback(get(async move || Json(catalog)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    let server = Server::listed(&home, port);
    let path = "integration/openrouter/connect/oauth";
    let input = json!({"methodID":"openrouter-browser"});
    let mut reply = Value::Null;
    for _ in 0..500 {
        let (status, body) = server.send("POST", path, input.clone()).await;
        if status == StatusCode::OK {
            reply = body;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let url = url::Url::parse(reply["data"]["url"].as_str().unwrap()).unwrap();
    let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(url.path(), "/openrouter/auth");
    assert_eq!(query["code_challenge_method"], "S256");
    let back = format!("{}?state={}&code=c", query["callback_url"], query["state"]);
    let page = server.http.get(back).send().await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let sent = asked.lock().unwrap().clone();
    let digest = ring::digest::digest(
        &ring::digest::SHA256,
        sent["code_verifier"].as_str().unwrap().as_bytes(),
    );
    assert_eq!(URL_SAFE_NO_PAD.encode(digest), query["code_challenge"]);
    assert_eq!(sent["code"], "c");
    let models = async |server: &Server| {
        let found = server.get("model").await;
        let found = found.as_array().unwrap().iter();
        let mut found = found
            .map(|own| own["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        found.sort();
        found
    };
    assert_eq!(models(&server).await, ["a/free"]);

    // Everything shows once the account has credit.
    *credit.lock().unwrap() = true;
    drop(server);
    let server = Server::listed(&home, port);
    for _ in 0..500 {
        if models(&server).await.len() == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(models(&server).await, ["a/free", "a/paid", "a/song"]);
    drop(server);
    task.abort();
}
