//! The terminals of conversations, against a stand-in for the program that runs them.
use futures_util::{SinkExt, StreamExt};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
};
use tokio_tungstenite::{connect_async, tungstenite::Message};

const PASSWORD: &str = "fixture-launch-password-0123456789abcdef";
const TERMINAL: &str = "/api/experimental/persistent-pty";

fn frame(body: &[u8]) -> Vec<u8> {
    let mut frame = (body.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(body);
    frame
}

fn output(text: &[u8]) -> Vec<u8> {
    let mut body = vec![0; 17];
    body.extend_from_slice(text);
    frame(&body)
}

#[derive(Default)]
struct State {
    asked: Vec<Value>,
    processes: Vec<Value>,
}

/// Keeps terminals that run nothing. What is typed in one comes back, and `exit` ends it.
#[derive(Clone, Default)]
struct Daemon(Arc<Mutex<State>>);

impl Daemon {
    async fn serve(self, listener: UnixListener) {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(self.clone().talk(stream));
        }
    }

    async fn talk(self, mut stream: UnixStream) {
        while let Ok(size) = stream.read_u32().await {
            let mut body = vec![0; size as usize];
            stream.read_exact(&mut body).await.unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["token"], "secret");
            let request = &body["request"];
            let reply = self.reply(request);
            let sent = frame(reply.to_string().as_bytes());
            stream.write_all(&sent).await.unwrap();
            if request["op"] == "subscribe" {
                return self.stream(request["id"].as_u64().unwrap(), stream).await;
            }
        }
    }

    fn reply(&self, request: &Value) -> Value {
        let mut state = self.0.lock().unwrap();
        state.asked.push(request.clone());
        let found = state.processes.iter_mut();
        let found = found.into_iter().find(|own| own["id"] == request["id"]);
        match request["op"].as_str().unwrap() {
            "own" => json!({"type":"owned"}),
            "ping" => {
                json!({"type":"pong","instance_id":"first","pid":1,"protocol":9,"features":[]})
            }
            "prepare_handoff" => {
                json!({"type":"handoff","ticket":"next","expires_at":4_102_444_800_000_u64})
            }
            "list" => json!({"type":"processes","processes":state.processes}),
            "create_pty" => {
                let id = state.processes.len() + 1;
                let process = json!({"id":id,"mode":"pty","pid":7,"command":[request["program"]],"cwd":request["cwd"],
                    "group_id":request["group_id"],"lifecycle":{"status":"running"},"output_head":0,"output_tail":0,
                    "pty":{"title":request["title"],"user_title":null,"foreground_process":null,"cols":80,"rows":24}});
                state.processes.push(process.clone());
                json!({"type":"created","process":process})
            }
            _ if found.is_none() => json!({"type":"error","message":"terminal not found"}),
            "get" => json!({"type":"process","process":found}),
            "terminate" => {
                state.processes.retain(|own| own["id"] != request["id"]);
                json!({"type":"ok"})
            }
            "subscribe" => {
                json!({"type":"attached","process":found,"role":request["role"],"generation":1,
                "requested_offset":0,"available_offset":0,"end_offset":3,"truncated":false,"replay_base64":"b2xk"})
            }
            _ => json!({"type":"ok"}),
        }
    }

    async fn stream(self, id: u64, mut stream: UnixStream) {
        let mut seen = self.0.lock().unwrap().asked.len();
        loop {
            let typed = {
                let state = self.0.lock().unwrap();
                let fresh = state.asked[seen..].iter();
                let typed = fresh.filter(|own| own["op"] == "input" && own["id"] == id);
                let typed = typed.map(|own| own["data_base64"].as_str().unwrap().to_owned());
                let typed = typed.collect::<Vec<_>>();
                seen = state.asked.len();
                typed
            };
            for text in typed {
                use base64::prelude::{BASE64_STANDARD, Engine};
                let text = BASE64_STANDARD.decode(text).unwrap();
                if text == b"exit" {
                    let event =
                        json!({"type":"exited","exit_code":3,"final_offset":9,"exited_at":1});
                    let event = frame(event.to_string().as_bytes());
                    return stream.write_all(&event).await.unwrap();
                }
                if text == b"flood" {
                    // Far more than the connection holds when nobody reads.
                    while stream.write_all(&output(&[b'x'; 65536])).await.is_ok() {}
                    return;
                }
                // In two parts, as they may come.
                let echo = output(&text);
                let (start, end) = echo.split_at(9);
                stream.write_all(start).await.unwrap();
                tokio::time::sleep(Duration::from_millis(20)).await;
                stream.write_all(end).await.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn asked(&self, op: &str) -> Vec<Value> {
        let state = self.0.lock().unwrap();
        let asked = state.asked.iter().filter(|own| own["op"] == op);
        asked.cloned().collect()
    }
}

struct Server {
    process: Child,
    base: String,
    http: reqwest::Client,
    daemon: Daemon,
    _dirs: [tempfile::TempDir; 3],
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

impl Server {
    async fn new() -> Self {
        let dirs = [0; 3].map(|_| tempfile::tempdir().unwrap());
        let path = |index: usize| -> PathBuf { dirs[index].path().canonicalize().unwrap() };
        let (home, project, root) = (path(0), path(1), path(2));
        let directory = root.join("before");
        fs::create_dir(&directory).unwrap();
        let socket = root.join("s");
        let daemon = Daemon::default();
        tokio::spawn(daemon.clone().serve(UnixListener::bind(&socket).unwrap()));
        let registration = json!({"instance_id":"first","pid":1,"protocol":9,"socket":socket,"token":"secret","features":[]});
        fs::write(directory.join("service.json"), registration.to_string()).unwrap();
        fs::write(project.join("opencode.json"), r#"{"shell":"/bin/sh"}"#).unwrap();
        // The program itself is never started: its terminals are taken over.
        let config = json!({"database":home.join("interactive.sqlite"),"dataDir":home,"password":PASSWORD,
            "localModels":[{"providerID":"local","id":"chat","port":9}],
            "terminals":{"executable":"/usr/bin/false","directory":root,
                "handoff":{"directory":directory,"instanceID":"first","ticket":"mine","expiresAt":4_102_444_800_000_u64}},
            "interactive":{"directory":project,"tools":true,"config":{}}});
        let mut process = Command::new(env!("CARGO_BIN_EXE_arccode-server"))
            .env_clear()
            .env("HOME", &home)
            .env("SHELL", "/bin/bash")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(process.stdin.as_mut().unwrap(), "{config}").unwrap();
        let mut output = BufReader::new(process.stdout.take().unwrap());
        // The stand-in answers from this thread.
        let line = tokio::task::spawn_blocking(move || {
            let mut line = String::new();
            output.read_line(&mut line).unwrap();
            line
        });
        let ready: Value = serde_json::from_str(&line.await.unwrap()).unwrap();
        Self {
            process,
            base: ready["url"].as_str().unwrap().to_owned(),
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            daemon,
            _dirs: dirs,
        }
    }

    async fn send(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let url = format!("{}{path}", self.base);
        let request = self.http.request(method.parse().unwrap(), url);
        let request = request.basic_auth("opencode", Some(PASSWORD));
        let request = request.header("x-opencode-ticket", "1").json(&body);
        let reply = request.send().await.unwrap();
        (reply.status(), reply.json().await.unwrap_or_default())
    }

    async fn create(&self, body: Value) -> (StatusCode, Value) {
        let path = "/api/experimental/session/ses_a/terminal";
        self.send("POST", path, body).await
    }

    async fn attach(&self, key: &str, query: &str) -> Socket {
        let path = format!("{TERMINAL}/{key}/connect-token");
        let (status, body) = self.send("POST", &path, json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let ticket = body["data"]["ticket"].as_str().unwrap();
        let url = format!(
            "{}{TERMINAL}/{key}/connect?ticket={ticket}{query}",
            self.base
        );
        let url = url.replace("http://", "ws://");
        let (mut socket, _) = connect_async(&url).await.unwrap();
        let hello = next(&mut socket).await;
        assert_eq!(event(&hello)["type"], "attached");
        assert_eq!(next(&mut socket).await, Message::binary("old"));
        let complete = next(&mut socket).await;
        assert_eq!(event(&complete)["type"], "replay_complete");
        // A ticket is good once.
        assert!(connect_async(&url).await.is_err());
        socket
    }

    /// Whether it ends by itself once its application is gone.
    async fn ends(&mut self) -> bool {
        drop(self.process.stdin.take());
        for _ in 0..400 {
            if let Some(status) = self.process.try_wait().unwrap() {
                return status.success();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }
}

async fn next(socket: &mut Socket) -> Message {
    let next = tokio::time::timeout(Duration::from_secs(5), socket.next());
    next.await.unwrap().unwrap().unwrap()
}

fn event(message: &Message) -> Value {
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

#[tokio::test]
async fn a_terminal_is_used_and_ends() {
    let server = Server::new().await;
    assert_eq!(server.daemon.asked("own")[0]["ticket"], "mine");
    let (_, refused) = server
        .create(json!({"args":[],"title":"One","env":{},"cwd":"/none"}))
        .await;
    assert_eq!(refused["kind"], "invalid_cwd");
    let (status, made) = server
        .create(json!({"args":["-l"],"title":"One","env":{"A":"1"},"cwd":"/","size":{"cols":90,"rows":20}}))
        .await;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert_eq!(made["data"]["sessionID"], "ses_a");
    let asked = &server.daemon.asked("create_pty")[0];
    // The one of the configuration comes before the user's.
    assert_eq!(asked["program"], "/bin/sh");
    assert_eq!(
        (&asked["cols"], &asked["env"]["A"]),
        (&json!(90), &json!("1"))
    );

    let key = made["data"]["id"].as_str().unwrap();
    let query = "&attachment_id=mine&takeover=true&input_protocol=1";
    let mut socket = server.attach(key, query).await;
    let subscribed = &server.daemon.asked("subscribe")[0];
    assert_eq!(subscribed["takeover"], true);
    assert_eq!(subscribed["attachment_id"], "mine");
    let typed = |text: &[u8]| Message::binary([&[1, 0, 70, 0, 15][..], text].concat());
    socket.send(typed(b"hello")).await.unwrap();
    assert_eq!(next(&mut socket).await, Message::binary("hello"));
    let input = &server.daemon.asked("input")[0];
    assert_eq!((&input["cols"], &input["rows"]), (&json!(70), &json!(15)));
    let resize = Message::binary(vec![0, 0, 60, 0, 10]);
    socket.send(resize).await.unwrap();
    socket.send(typed(b"exit")).await.unwrap();
    let ended = event(&next(&mut socket).await);
    assert_eq!(ended, json!({"type":"exited","exitCode":3,"finalOffset":9}));
    let Message::Close(Some(close)) = next(&mut socket).await else {
        panic!("still open")
    };
    assert_eq!(u16::from(close.code), 1000);
    assert_eq!(server.daemon.asked("control")[0]["cols"], 60);

    // Its end was seen, so it is forgotten.
    let path = format!("{TERMINAL}/{key}");
    for _ in 0..200 {
        let (status, _) = server.send("GET", &path, Value::Null).await;
        if status == StatusCode::NOT_FOUND {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the terminal is still there");
}

#[tokio::test]
async fn terminals_outlast_the_service_but_not_their_conversation() {
    let mut server = Server::new().await;
    let session = json!({"id":"ses_a","title":"Mine"});
    let (status, body) = server.send("POST", "/api/session", session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let two = json!({"args":[],"title":"Two","env":{}});
    server.create(two.clone()).await;
    let (status, _) = server
        .send("DELETE", "/api/session/ses_a", Value::Null)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(server.daemon.asked("terminate").len(), 1);

    let (_, made) = server.create(two).await;
    let path = format!("{TERMINAL}/handoff");
    let (_, first) = server.send("POST", &path, json!({})).await;
    assert_eq!(first["handoff"]["ticket"], "next");
    assert_eq!(first["handoff"]["instanceID"], "first");
    let (_, second) = server.send("POST", &path, json!({})).await;
    assert_eq!(first, second);
    assert_eq!(server.daemon.asked("prepare_handoff").len(), 1);

    // Someone who does not read what it is sent must not keep the service from ending.
    let key = made["data"]["id"].as_str().unwrap();
    let mut socket = server.attach(key, "").await;
    socket.send(Message::text("flood")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(server.ends().await);
    assert_eq!(server.daemon.asked("terminate").len(), 1);
}
