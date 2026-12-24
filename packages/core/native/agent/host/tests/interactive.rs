use axum::{Json, Router, routing::post};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct Server {
    process: Child,
    secret: String,
    base: String,
    client: Client,
}
impl Drop for Server {
    fn drop(&mut self) {
        drop(self.process.stdin.take());
        for _ in 0..100 {
            if self.process.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.process.kill();
        let _ = self.process.wait();
        if !std::thread::panicking() {
            panic!("native server did not shut down");
        }
    }
}
impl Server {
    fn new(home: &std::path::Path, port: u16) -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_arccode-server"))
            .env_clear()
            .env("PATH", "")
            .env("HOME", home)
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).unwrap();
        let secret = URL_SAFE_NO_PAD.encode(bytes);
        let config = json!({"database":home.join("interactive.sqlite"),"dataDir":home,"password":secret,
          "localModels":[{"providerID":"local","id":"chat","port":port}],"interactive":{"directory":home}});
        writeln!(process.stdin.as_mut().unwrap(), "{config}").unwrap();
        let mut line = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let ready: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(ready["readOnly"], false);
        Self {
            process,
            secret,
            base: format!("{}/api", ready["url"].as_str().unwrap()),
            client: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(8))
                .build()
                .unwrap(),
        }
    }
    fn post(&self, path: &str, payload: Value) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}/{path}", self.base))
            .basic_auth("opencode", Some(&self.secret))
            .json(&payload)
    }
    async fn submit(&self, path: &str, payload: Value) -> Value {
        self.post(path, payload)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    }
    async fn get(&self, path: &str) -> Value {
        self.client
            .get(format!("{}/{path}", self.base))
            .basic_auth("opencode", Some(&self.secret))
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
    async fn wait(&self, sid: &str) {
        assert_eq!(
            self.post(&format!("experimental/session/{sid}/wait"), json!({}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        )
    }
}

#[tokio::test]
async fn durable_session_history_and_authorizations_are_scoped() {
    let endpoint = Router::new().route(
        "/v1/chat/completions",
        post(|Json(request): Json<Value>| async move {
            let messages = request["messages"].as_array().unwrap();
            let answer = messages
                .iter()
                .map(|message| message["content"].as_str().unwrap())
                .collect::<Vec<_>>()
                .join("/");
            if answer.ends_with("block") {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            Json(json!({"choices":[{"message":{"role":"assistant","content":answer}}]}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(listener, endpoint).await.unwrap() });
    let directory = tempfile::tempdir().unwrap();
    let service = Server::new(directory.path(), port);
    for sid in ["ses_a", "ses_b"] {
        let created = service
            .submit("session", json!({"id":sid,"title":sid}))
            .await;
        assert_eq!(
            service
                .submit("session", json!({"id":sid,"title":"replaced"}))
                .await,
            created
        );
    }
    let admission = service
        .submit(
            "session/ses_a/prompt",
            json!({"id":"msg_first","text":"first"}),
        )
        .await;
    service.wait("ses_a").await;
    assert_eq!(
        service
            .submit(
                "session/ses_a/prompt",
                json!({"id":"msg_first","text":"wrong"})
            )
            .await,
        admission
    );
    assert_eq!(
        service
            .post(
                "session/ses_b/prompt",
                json!({"id":"msg_first","text":"wrong"})
            )
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        service
            .get("session/ses_a/message")
            .await
            .as_array()
            .unwrap()
            .len(),
        3
    );
    drop(service);
    let service = Server::new(directory.path(), port);
    service
        .submit("session/ses_a/prompt", json!({"text":"second"}))
        .await;
    service.wait("ses_a").await;
    assert_eq!(
        service.get("session/ses_a/message").await[1]["content"][0]["text"],
        "first/first/second"
    );
    service
        .submit("session/ses_b/prompt", json!({"text":"block"}))
        .await;
    assert_eq!(
        service.get("session/active").await["ses_b"]["type"],
        "running"
    );
    assert_eq!(
        service.submit("session/ses_b/interrupt", json!({})).await["interrupted"],
        true
    );
    service.wait("ses_b").await;
    let messages = service.get("session/ses_b/message").await;
    assert_eq!(messages[0]["outcome"], "interrupted");
    assert_eq!(messages.as_array().unwrap().len(), 2);
    let decision = service
        .submit(
            "session/ses_a/permission",
            json!({"id":"per_1","action":"deploy","resources":["src"]}),
        )
        .await;
    assert_eq!(decision["data"]["effect"], "ask");
    service
        .submit("session/ses_a/prompt", json!({"text":"independent"}))
        .await;
    service.wait("ses_a").await;
    assert_eq!(
        service.get("session/ses_a/permission").await[0]["id"],
        "per_1"
    );
    let reply = |sid: &str, decision: &str| {
        service
            .post(
                &format!("session/{sid}/permission/per_1/reply"),
                json!({"decision":decision}),
            )
            .send()
    };
    assert_eq!(
        reply("ses_b", "once").await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        reply("ses_a", "always").await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let (first, second) = tokio::join!(reply("ses_a", "once"), reply("ses_a", "reject"));
    let mut codes = [
        first.unwrap().status().as_u16(),
        second.unwrap().status().as_u16(),
    ];
    codes.sort();
    assert_eq!(codes, [204, 404]);
    assert_eq!(service.get("session/ses_a/permission").await, json!([]));
    task.abort();
}
