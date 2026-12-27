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
        Self::launch(home, port, false)
    }
    fn launch(home: &std::path::Path, port: u16, terminal: bool) -> Self {
        Self::configured(home, port, terminal, false)
    }
    fn configured(home: &std::path::Path, port: u16, terminal: bool, stream: bool) -> Self {
        Self::start(home, port, terminal, stream, &[])
    }
    fn start(
        home: &std::path::Path,
        port: u16,
        terminal: bool,
        stream: bool,
        args: &[&str],
    ) -> Self {
        Self::profile(
            home,
            port,
            stream,
            args,
            json!({"directory":home,"terminal":terminal}),
        )
    }
    fn profile(
        home: &std::path::Path,
        port: u16,
        stream: bool,
        args: &[&str],
        profile: Value,
    ) -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_arccode-server"))
            .args(args)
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
          "localModels":[{"providerID":"local","id":"chat","port":port,"stream":stream,"catalog":{"context":8192,"output":2048,"released":1700000000000u64}}],"interactive":profile});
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
        self.whole(path).await["data"].take()
    }
    async fn whole(&self, path: &str) -> Value {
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
            .unwrap()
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
    let mut stream = service
        .client
        .get(format!("{}/event", service.base))
        .basic_auth("opencode", Some(&service.secret))
        .send()
        .await
        .unwrap();
    let mut buffer = String::new();
    assert_eq!(
        frame(&mut stream, &mut buffer).await["type"],
        "server.connected"
    );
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
    for sid in ["ses_a", "ses_b"] {
        let created = frame(&mut stream, &mut buffer).await;
        assert_eq!(created["type"], "session.created");
        assert_eq!(created["durable"]["aggregateID"], sid);
        assert_eq!(created["durable"]["seq"], 1);
    }
    let admission = service
        .submit(
            "session/ses_a/prompt",
            json!({"id":"msg_first","text":"first"}),
        )
        .await;
    service.wait("ses_a").await;
    let mut sequence = 1;
    for kind in [
        "session.inbox.enqueued",
        "session.status",
        "session.inbox.delivered",
        "session.execution.started",
        "session.step.started",
        "session.step.first-token",
        "session.text.started",
        "session.text.delta",
        "session.text.ended",
        "session.step.streamed",
        "session.text.ended",
        "session.step.ended",
        "session.usage.updated",
        "session.execution.succeeded",
        "session.status",
    ] {
        let event = frame(&mut stream, &mut buffer).await;
        assert_eq!(event["type"], kind);
        assert_eq!(event["data"]["sessionID"], "ses_a");
        if let Some(seq) = event["durable"]["seq"].as_i64() {
            assert!(seq > sequence);
            sequence = seq;
        }
    }
    drop(stream);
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
        reply("ses_a", "forever").await.unwrap().status(),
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

async fn frame(stream: &mut reqwest::Response, buffer: &mut String) -> Value {
    loop {
        if let Some(end) = buffer.find("\n\n") {
            let raw = buffer.drain(..end + 2).collect::<String>();
            if let Some(payload) = raw.strip_prefix("data:") {
                return serde_json::from_str(payload).unwrap();
            }
        }
        buffer.push_str(std::str::from_utf8(&stream.chunk().await.unwrap().unwrap()).unwrap());
    }
}

#[tokio::test]
async fn terminal_stream_tickets_and_replay() {
    tokio::time::timeout(Duration::from_secs(12), terminal_run())
        .await
        .expect("terminal timed out")
}

async fn terminal_run() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{connect_async, tungstenite::Message};
    let home = tempfile::tempdir().unwrap();
    let service = Server::launch(home.path(), 1, true);
    let mut stream=service.client.get(format!("{}/event?types=pty.created&types=pty.exited&types=permission.asked&types=permission.replied",service.base))
        .basic_auth("opencode",Some(&service.secret)).send().await.unwrap().error_for_status().unwrap();
    let mut buffer = String::new();
    assert_eq!(
        frame(&mut stream, &mut buffer).await["type"],
        "server.connected"
    );
    assert_eq!(
        service
            .post("pty", json!({"cwd":"/"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        service
            .post(
                "pty",
                json!({"command":"/bin/sh","env":{"SECRET":"invalid"}})
            )
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    let info = service.submit("pty", json!({"title":"local"})).await;
    assert_eq!(
        frame(&mut stream, &mut buffer).await["data"]["info"],
        info["data"]
    );
    let key = info["data"]["id"].as_str().unwrap();
    let url = format!("pty/{key}");
    let target = format!("{}/{}", service.base, url);
    let resized = service
        .client
        .put(&target)
        .basic_auth("opencode", Some(&service.secret))
        .json(&json!({"size":{"rows":42,"cols":107},"title":"resized"}))
        .send()
        .await
        .unwrap();
    assert!(resized.status().is_success());
    assert_eq!(service.get(&url).await["title"], "resized");
    let ticket_path = format!("{url}/connect-token");
    assert_eq!(
        service
            .post(&ticket_path, json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let mint = || {
        service
            .post(&ticket_path, json!({}))
            .header("x-opencode-ticket", "1")
            .send()
    };
    let token = mint().await.unwrap().json::<Value>().await.unwrap();
    let ws = target.replacen("http:", "ws:", 1);
    let one = format!(
        "{ws}/connect?ticket={}",
        token["data"]["ticket"].as_str().unwrap()
    );
    let (mut socket, _) = connect_async(&one).await.expect("connect");
    assert!(connect_async(&one).await.is_err());
    assert!(
        connect_async(format!("{ws}/connect?ticket=wrong"))
            .await
            .is_err()
    );
    let cursor = loop {
        if let Message::Binary(raw) = socket.next().await.unwrap().unwrap() {
            assert_eq!(raw[0], 0);
            break serde_json::from_slice::<Value>(&raw[1..]).unwrap()["cursor"]
                .as_u64()
                .unwrap();
        }
    };
    socket
        .send(Message::Text("stty size; printf '\\303\\251\\n'\n".into()))
        .await
        .unwrap();
    let mut seen = String::new();
    while !seen.contains("42 107") || !seen.contains('é') {
        if let Message::Text(text) = socket.next().await.unwrap().unwrap() {
            seen.push_str(&text)
        }
    }
    socket.close(None).await.unwrap();
    let token = mint().await.unwrap().json::<Value>().await.unwrap();
    let (mut again, _) = connect_async(format!(
        "{ws}/connect?cursor={cursor}&ticket={}",
        token["data"]["ticket"].as_str().unwrap()
    ))
    .await
    .expect("reconnect");
    let mut replay = String::new();
    loop {
        match again.next().await.unwrap().unwrap() {
            Message::Text(text) => replay.push_str(&text),
            Message::Binary(raw) => {
                let end = serde_json::from_slice::<Value>(&raw[1..]).unwrap();
                assert_eq!(end["cursor"], cursor + replay.encode_utf16().count() as u64);
                break;
            }
            _ => (),
        }
    }
    assert!(replay.contains("42 107") && replay.contains('é'));
    again.send(Message::Text("exit 7\n".into())).await.unwrap();
    let exited = frame(&mut stream, &mut buffer).await;
    assert_eq!(exited["type"], "pty.exited");
    assert_eq!(exited["data"]["exitCode"], 7);
    assert_eq!(service.get(&url).await["status"], "exited");
    assert_eq!(
        service
            .client
            .delete(&target)
            .basic_auth("opencode", Some(&service.secret))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(service.get("pty").await, json!([]));
    service.submit("session", json!({"id":"ses_stream"})).await;
    service
        .submit(
            "session/ses_stream/permission",
            json!({"id":"per_1","action":"test","resources":["src"]}),
        )
        .await;
    assert_eq!(
        frame(&mut stream, &mut buffer).await["type"],
        "permission.asked"
    );
    let status = service
        .post(
            "session/ses_stream/permission/per_1/reply",
            json!({"decision":"reject"}),
        )
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        frame(&mut stream, &mut buffer).await["data"]["reply"],
        "reject"
    );
    service.submit("pty", json!({})).await;
    drop(service);
}

#[cfg(unix)]
#[tokio::test]
async fn closing_terminal_releases_foreground_job() {
    use rustix::process::{Pid, test_kill_process};
    let home = tempfile::tempdir().unwrap();
    let service = Server::launch(home.path(), 1, true);
    let response = service
        .submit(
            "pty",
            json!({"args":["-c","/bin/sh -c 'echo $$ > child.pid; exec /bin/sleep 20'; exit"]}),
        )
        .await;
    let key = response["data"]["id"].as_str().unwrap();
    let child = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(value) = std::fs::read_to_string(home.path().join("child.pid"))
                && let Ok(pid) = value.trim().parse::<i32>()
            {
                break Pid::from_raw(pid).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(test_kill_process(child).is_ok());
    let deleted = service
        .client
        .delete(format!("{}/pty/{key}", service.base))
        .basic_auth("opencode", Some(&service.secret))
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    tokio::time::timeout(Duration::from_secs(3), async {
        while test_kill_process(child).is_ok() {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("foreground process still running");
}

#[tokio::test]
async fn provisional_text_arrives_before_completion_and_truncated_streams_fail() {
    use axum::body::Body;
    use futures_util::{StreamExt, stream};
    use std::{convert::Infallible, sync::Arc};
    let resume = Arc::new(tokio::sync::Notify::new());
    let gate = resume.clone();
    let endpoint=Router::new().route("/v1/chat/completions",post(move |Json(request):Json<Value>|async move{
        assert_eq!(request["stream"],true);
        let truncated=request["messages"][0]["content"]=="truncate";
        let initial=": keepalive\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"été\"}}]}\r\n\r\n";
        let boundary=initial.find('é').unwrap()+1;
        let first=stream::iter([Ok::<_,Infallible>(&initial.as_bytes()[..boundary]),Ok(&initial.as_bytes()[boundary..])]);
        let last=stream::once(async move{
            if truncated{return Ok::<_,Infallible>(&b""[..])}
            gate.notified().await;
            Ok(&b"data: {\"choices\":[{\"delta\":{\"content\":\"!\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"[..])
        });
        ([("content-type","text/event-stream")],Body::from_stream(first.chain(last)))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move { axum::serve(listener, endpoint).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let service = Server::configured(home.path(), port, false, true);
    let mut stream=service.client.get(format!("{}/event?types=session.text.started&types=session.text.delta&types=session.text.ended&types=session.execution.failed",service.base))
        .basic_auth("opencode",Some(&service.secret)).send().await.unwrap();
    let mut buffer = String::new();
    assert_eq!(
        frame(&mut stream, &mut buffer).await["type"],
        "server.connected"
    );
    for (sid, text) in [("ses_full", "hello"), ("ses_partial", "truncate")] {
        service.submit("session", json!({"id":sid})).await;
        service
            .submit(&format!("session/{sid}/prompt"), json!({"text":text}))
            .await;
        let started = frame(&mut stream, &mut buffer).await;
        assert_eq!(started["type"], "session.text.started");
        let mid = &started["data"]["assistantMessageID"];
        let delta = frame(&mut stream, &mut buffer).await;
        assert_eq!(delta["type"], "session.text.delta");
        assert_eq!(delta["data"]["delta"], "été");
        assert_eq!(&delta["data"]["assistantMessageID"], mid);
        if sid == "ses_full" {
            resume.notify_one();
            assert_eq!(frame(&mut stream, &mut buffer).await["data"]["delta"], "!");
            // Once when it ends, then when it is recorded.
            let end = frame(&mut stream, &mut buffer).await;
            assert_eq!(end["type"], "session.text.ended");
            assert!(end["durable"].is_null());
            let end = frame(&mut stream, &mut buffer).await;
            assert_eq!(end["type"], "session.text.ended");
            assert_eq!(&end["data"]["assistantMessageID"], mid);
            assert_eq!(end["data"]["text"], "été!");
            assert!(end["durable"]["seq"].is_number());
            service.wait(sid).await;
            let messages = service.get("session/ses_full/message").await;
            assert_eq!(&messages[1]["id"], mid);
            assert_eq!(messages[1]["content"][0]["text"], "été!");
        } else {
            // What was written stays, marked as cut off.
            let end = frame(&mut stream, &mut buffer).await;
            assert_eq!(end["type"], "session.text.ended");
            assert_eq!(&end["data"]["assistantMessageID"], mid);
            assert_eq!(
                frame(&mut stream, &mut buffer).await["type"],
                "session.execution.failed"
            );
            service.wait(sid).await;
            let messages = service.get("session/ses_partial/message").await;
            let cut = messages.as_array().unwrap().iter();
            let mut cut = cut.filter(|item| item["type"] == "assistant");
            let cut = cut.next().unwrap();
            assert_eq!(cut["content"][0]["text"], "été");
            assert_eq!(cut["finish"], "error");
            assert!(cut["error"]["message"].is_string());
        }
    }
    drop(stream);
    task.abort();
}

#[tokio::test]
async fn desktop_boot_and_first_text_prompt_respect_the_selected_project() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let endpoint = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({"choices":[{"message":{"role":"assistant","content":"received"}}]}))
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, endpoint).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let path = home.path().canonicalize().unwrap();
    let service = Server::new(&path, port);
    assert_eq!(service.whole("config").await, json!([]));
    assert_eq!(service.get("provider").await[0]["id"], "local");
    let agent = service.get("agent").await;
    assert_eq!(agent[0], service.get("agent/build").await);
    let list = service.get("model").await;
    assert_eq!(list[0], service.get("model/default").await);
    assert_eq!(list[0]["limit"]["context"], 8192);
    assert_eq!(list[0]["time"]["released"], 1700000000000u64);
    assert_eq!(list[0]["cost"], json!([]));
    assert_eq!(service.get("model?types=transcription").await, json!([]));
    let mut body = json!({"id":"ses_desktop","location":{"directory":path.join("other")},"agent":"build","model":{"providerID":"local","id":"chat"}});
    assert_eq!(
        service
            .post("session", body.clone())
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    body["location"]["directory"] = json!(path);
    let session = service.submit("session", body).await;
    assert_eq!(session["data"]["id"], "ses_desktop");
    let route = "session/ses_desktop/prompt";
    let mut message = json!({"text":"hello","metadata":{"agent":"build","model":{"providerID":"local","modelID":"other"}}});
    assert_eq!(
        service
            .post(route, message.clone())
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    message["metadata"]["model"]["modelID"] = json!("chat");
    service.submit(route, message).await;
    service.wait("ses_desktop").await;
    assert_eq!(
        service.get("session/ses_desktop/message").await[0]["outcome"],
        "succeeded"
    );
    // What a client notes on a message stays with it, and only the service says where it comes from.
    let notes = json!({"displayText":"fix","comments":[{"path":"a.txt","comment":"rename"}]});
    let mut noted = notes.clone();
    noted["source"] = json!("goal");
    let held = json!({"id":"msg_noted","text":"fix a.txt","metadata":noted,"resume":false});
    let item = service.submit(route, held).await;
    assert_eq!(item["data"]["payload"]["metadata"], notes);
    let active = service.whole("session/active").await;
    assert!(active["data"]["ses_desktop"].is_null(), "{active}");
    service.submit(route, json!({"text":"go"})).await;
    service.wait("ses_desktop").await;
    let list = service.get("session/ses_desktop/message").await;
    let list = list.as_array().unwrap();
    let kept = list.iter().find(|own| own["id"] == "msg_noted").unwrap();
    assert_eq!(kept["metadata"], notes);
    let child = json!({"id":"ses_child","parentID":"ses_desktop"});
    let child = service.submit("session", child).await;
    assert_eq!(child["data"]["parentID"], "ses_desktop");
    assert_eq!(child["data"]["location"]["directory"], json!(path));
    let info = service.get("session/ses_desktop").await;
    let idle = info["time"]["idle"].as_i64().unwrap();
    for stamp in [idle + 1, idle, idle - 1] {
        assert_eq!(
            service
                .post("session/ses_desktop/view", json!({"idle":stamp}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        let current = service.get("session/ses_desktop").await;
        if stamp > idle {
            assert!(current["time"]["viewed"].is_null())
        } else {
            assert_eq!(current["time"]["viewed"], idle)
        }
        assert_eq!(current["time"]["updated"], info["time"]["updated"]);
    }
    task.abort();
}

#[tokio::test]
async fn inspection_does_not_read_or_resume_the_profile_inbox() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().canonicalize().unwrap();
    let open =
        || arccode_server::Store::interactive(&dir.join("interactive.sqlite"), &dir, &dir).unwrap();
    let sid = "ses_queued";
    let inbox = {
        let mut store = open();
        store
            .create_native(sid, "Queued", &json!({"providerID":"local","id":"chat"}))
            .unwrap();
        store
            .admit_native(
                sid,
                "msg_waiting",
                serde_json::json!({"text":"pending"}),
                "queue",
                true,
            )
            .unwrap()
            .unwrap();
        assert_eq!(store.recover_native().unwrap(), [sid]);
        store.inbox(sid).unwrap()
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let service = Server::start(
        &dir,
        listener.local_addr().unwrap().port(),
        true,
        false,
        &["--inspect"],
    );
    assert_eq!(service.get("session").await, json!([]));
    assert_eq!(service.get("model").await[0]["id"], "chat");
    drop(service);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let mut store = open();
    assert_eq!(store.inbox(sid).unwrap(), inbox);
    assert_eq!(store.recover_native().unwrap(), [sid]);
}

#[tokio::test]
async fn project_routes_survive_restart_and_isolate_tools_terminals_and_history() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().canonicalize().unwrap();
    let primary = dir.join("first");
    let other = dir.join("second");
    let data = dir.join("data");
    for folder in [&primary, &other, &data] {
        std::fs::create_dir(folder).unwrap();
    }
    let profile = json!({"directory":primary,"projects":[{"id":"prj_second","directory":other,"terminal":true,"extensions":[dir.join("absent.arc.js")]}]});
    let launch = || Server::profile(&data, 11434, false, &[], profile.clone());
    let server = launch();
    for (sid, project, work) in [
        ("ses_first", "global", &primary),
        ("ses_next", "prj_second", &other),
    ] {
        let session = server
            .submit("session", json!({"id":sid,"location":{"directory":work}}))
            .await;
        assert_eq!(session["data"]["projectID"], project);
        assert_eq!(session["data"]["location"]["directory"], json!(work));
        assert_eq!(
            server.get(&format!("session?project={project}")).await[0]["id"],
            sid
        );
    }
    let conflict = server
        .post(
            "session",
            json!({"id":"ses_next","location":{"directory":primary}}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let query = format!("location[directory]={}", other.display());
    assert_eq!(server.get(&format!("pty?{query}")).await, json!([]));
    let denied = server.post("pty", json!({})).send().await.unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    let outside = server
        .post(&format!("pty?{query}"), json!({"cwd":primary}))
        .send()
        .await
        .unwrap();
    assert_eq!(outside.status(), StatusCode::BAD_REQUEST);
    assert_eq!(server.get("plugin").await, json!([]));
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if server.get(&format!("plugin?{query}")).await[0]["state"]["status"] == "failed" {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let patch = server
        .client
        .patch(format!("{}/project/prj_second", server.base))
        .basic_auth("opencode", Some(&server.secret))
        .json(&json!({"name":"Second","canonical":other}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(patch["id"], "prj_second");
    drop(server);
    let db = data.join("interactive.sqlite");
    assert!(arccode_server::Store::interactive(&db, &data, &primary).is_err());
    let wrong = std::collections::BTreeMap::from([("prj_second".to_string(), dir.clone())]);
    assert!(
        arccode_server::Store::interactive_projects(&db, &data, &primary, &wrong, &[]).is_err()
    );
    let server = launch();
    assert_eq!(
        server
            .get("session?project=prj_second")
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        server.get("session?project=global").await[0]["id"],
        "ses_first"
    );
}

#[tokio::test]
async fn session_edits_keep_approval_boundaries_and_archives_across_restarts() {
    let home = tempfile::tempdir().unwrap();
    let server = Server::new(home.path(), 11434);
    let route = "session/ses_edit";
    let created = server
        .submit(
            "session",
            json!({
                "id":"ses_edit","metadata":{"label":"initial"},"permissions":[
                    {"action":"*","resource":"*","effect":"allow"},
                    {"action":"read","resource":"private/*","effect":"deny"},
                    {"action":"edit","resource":"wrk_test:/private/*","effect":"deny"},
                    {"action":"external_directory","resource":"local:C:/private/*","effect":"deny"}
                ]
            }),
        )
        .await;
    assert_eq!(created["data"]["metadata"]["label"], "initial");
    let patch = |body: Value| {
        server
            .client
            .patch(format!("{}/{route}", server.base))
            .basic_auth("opencode", Some(&server.secret))
            .json(&body)
    };
    let ask = "session/ses_edit/permission";
    for (action, paths, decision) in [
        ("read", json!(["public/a"]), "allow"),
        ("read", json!(["public/a", "private/b"]), "deny"),
        (
            "read",
            json!(["Private/b"]),
            if cfg!(any(target_os = "macos", windows)) {
                "deny"
            } else {
                "allow"
            },
        ),
        ("edit", json!(["wrk_test:/Private/b"]), "allow"),
        ("external_directory", json!([r"local:c:\Private\b"]), "deny"),
        ("extension.echo", json!(["ok"]), "ask"),
        ("artifact_publish", json!(["doc"]), "ask"),
    ] {
        let item = server
            .submit(ask, json!({"action":action,"resources":paths}))
            .await;
        assert_eq!(item["data"]["effect"], decision);
        if decision == "ask" {
            assert_eq!(
                patch(json!({"permissions":[]}))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::CONFLICT
            );
            let id = item["data"]["id"].as_str().unwrap();
            assert_eq!(
                server
                    .post(
                        ask,
                        json!({"id":id,"action":"read","resources":["public/a"]})
                    )
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::CONFLICT
            );
            assert_eq!(
                server
                    .post(&format!("{ask}/{id}/reply"), json!({"decision":"reject"}))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::NO_CONTENT
            );
        }
    }
    assert_eq!(
        patch(
            json!({"title":"Saved","archived":true,"permissions":[],"metadata":{"label":"final"}})
        )
        .send()
        .await
        .unwrap()
        .status(),
        StatusCode::NO_CONTENT
    );
    let archived = server.get(route).await;
    assert!(archived["time"]["archived"].is_number());
    assert_eq!(server.get("session?archived=false").await, json!([]));
    assert_eq!(
        patch(json!({"archived":true}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(server.get(route).await, archived);
    drop(server);
    let server = Server::new(home.path(), 11434);
    let stored = server.get("session?archived=true").await;
    assert_eq!(stored[0]["title"], "Saved");
    assert_eq!(stored[0]["metadata"]["label"], "final");
    assert_eq!(stored[0]["permissions"], json!([]));
    assert_eq!(
        server
            .client
            .patch(format!("{}/{route}", server.base))
            .basic_auth("opencode", Some(&server.secret))
            .json(&json!({"archived":false}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(server.get("session?archived=true").await, json!([]));
}
