use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Client, StatusCode};
use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn start(db: &Path, data_dir: &Path) -> (Process, String) {
    configured(db, data_dir, json!([]))
}

fn configured(db: &Path, data_dir: &Path, models: Value) -> (Process, String) {
    let mut child = Process(
        Command::new(env!("CARGO_BIN_EXE_arccode-server"))
            .env_clear()
            .env("PATH", "")
            .env("HOME", db.parent().unwrap())
            .current_dir(db.parent().unwrap())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).unwrap();
    let password = URL_SAFE_NO_PAD.encode(bytes);
    writeln!(
        child.0.stdin.as_mut().unwrap(),
        "{}",
        json!({"database":db,"dataDir":data_dir,"password":password,"localModels":models})
    )
    .unwrap();
    (child, password)
}

fn fixture(path: &Path) -> String {
    // Use the canonical CREATE statements, not a second hand-maintained schema.
    let schema = include_str!("../../../../src/database/schema.gen.ts");
    let db = Connection::open(path).unwrap();
    for definition in schema.split("CREATE TABLE ").skip(1) {
        let (ddl, _) = definition.split_once(");").unwrap();
        db.execute_batch(&format!("CREATE TABLE {});", ddl.replace("\\`", "`")))
            .unwrap();
    }
    db.execute_batch(r#"
        INSERT INTO project(id, worktree, time_created,time_updated,sandboxes,time_archived) VALUES
          ('global','/work',1,1,'[]',NULL),('p2','/other',1,1,'[]',3),('scratch-temp','/temp',1,1,'[]',NULL);
        INSERT INTO session_v2(id,project_id,slug,directory,version,time_created,time_updated,title,time_archived,parent_id,metadata,workspace_id) VALUES
          ('ses_a','global','a','/work','test',1,8,'Été 1',NULL,NULL,'{"$opencode_experimental_cwd":{},"test":true}','hidden'),
          ('ses_b','global','b','/work','test',1,8,'Été 2',NULL,NULL,NULL,NULL),
          ('ses_c','p2','c','/other','test',1,9,'Other',8,'ses_b',NULL,NULL);
        INSERT INTO session_message(id,session_id,type,seq,time_created,time_updated,data) VALUES
          ('msg_first','ses_a','assistant',1,1,1,'{"model":{"providerID":"test","id":"demo"},"agent":"build","time":{"created":1},"content":[{"type":"text","text":"end"}]}'),
          ('msg_last','ses_a','idle',2,2,2,'{"time":{"created":2},"outcome":"succeeded"}'),
          ('msg_other','ses_b','user',3,1,1,'{"time":{"created":1},"text":"outside"}');
        INSERT INTO session_part(message_id,session_id,ordinal,type,time_created,time_updated,data) VALUES
          ('msg_first','ses_a',0,'text',1,1,'{"type":"text","text":"start","state":{"a":1}}');
    "#).unwrap();
    let hash = format!("{:x}", Sha256::digest(b"test media"));
    db.execute(
        "INSERT INTO blob(hash,mime,bytes,data,time_created) VALUES (?1,'text/html',10,?2,1)",
        rusqlite::params![hash, b"test media"],
    )
    .unwrap();
    db.execute(
        "INSERT INTO blob_ref(session_id,message_id,hash,seq) VALUES ('ses_a','msg_first',?1,1)",
        [&hash],
    )
    .unwrap();
    hash
}

#[test]
fn rejects_missing_database_without_creating_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing.sqlite");
    let (mut child, _) = start(&path, dir.path());
    drop(child.0.stdin.take());
    assert!(!child.0.wait().unwrap().success());
    assert!(!path.exists());
}

#[test]
fn closed_wal_opens_read_only_without_losing_committed_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("closed.sqlite");
    fixture(&path);
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode=WAL; UPDATE session_v2 SET title='closed' WHERE id='ses_a';",
        )
        .unwrap();
    drop(writer);
    let mut store = arccode_server::Store::reader(&path, dir.path()).unwrap();
    assert_eq!(store.session("ses_a").unwrap().unwrap()["title"], "closed");
    assert!(
        store
            .execute(r#"{"op":"claimSession","id":"ses_a","now":1}"#)
            .is_err()
    );
    let writer = Connection::open(&path).unwrap();
    writer
        .execute("UPDATE session_v2 SET title='live' WHERE id='ses_a'", [])
        .unwrap();
    assert_eq!(store.session("ses_a").unwrap().unwrap()["title"], "live");
}

#[tokio::test]
async fn read_server_works_without_a_script_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("client.sqlite");
    let hash = fixture(&path);
    let attachment = vec![42u8; 140_000];
    let digest = format!("{:x}", Sha256::digest(&attachment));
    let resources = tempfile::tempdir().unwrap();
    let blobs = resources.path().join("blobs");
    std::fs::create_dir(&blobs).unwrap();
    std::fs::write(blobs.join(&digest), &attachment).unwrap();
    let first_id = "blob_0123456789ababcdefghijklmn";
    let last_id = "blob_0123456789ababcdefghijklmo";
    let other_id = "blob_0123456789ababcdefghijklmp";
    {
        let db = Connection::open(&path).unwrap();
        db.execute_batch("INSERT INTO space(space,key,value,revision) VALUES ('','epoch','local',0),('prefs','lang','en',1),('prefs','old',NULL,2);
            INSERT INTO session_message(id,session_id,type,seq,time_created,time_updated,data) VALUES ('msg_file','ses_b','user',4,1,1,'{}')").unwrap();
        db.execute("UPDATE session_message SET data=? WHERE id='msg_file'", [json!({"time":{"created":1},"text":"media","files":[{"uri":format!("media:{hash}"),"mime":"text/plain","source":{"type":"inline"}}]}).to_string()]).unwrap();
        db.execute_batch(r#"
            INSERT INTO session_inbox(id,session_id,type,payload,delivery,enqueued_seq,time_created) VALUES
                ('msg_last_pending','ses_b','move','{"location":{"directory":"/work","workspaceID":"wrk_hidden"},"projectID":"global"}','steer',9,1),
                ('msg_queued','ses_b','user','{}','queue',1,5),
                ('msg_service','ses_b','synthetic','{"text":"ping","description":"check"}','steer',3,6),
                ('msg_compact','ses_b','compaction','{}','steer',8,9),
                ('msg_elsewhere','ses_c','user','{"text":"unrelated"}','queue',1,1);
            UPDATE session_inbox SET payload=(SELECT data FROM session_message WHERE id='msg_file') WHERE id='msg_queued';
        "#).unwrap();
        for (id, mime, session) in [
            (first_id, "video/mp4", "ses_retired"),
            (last_id, "video/mpeg", "ses_retired"),
            (other_id, "image/svg+xml", "ses_b"),
        ] {
            db.execute("INSERT INTO blob_v2(id,hash,session_id,mime,bytes,width,height,duration_ms,metadata,time_created,time_updated) VALUES (?,?,?,?,?,20,21,30,'{\"sample\":1}',1,1)",rusqlite::params![id,digest,session,mime,i64::try_from(attachment.len()).unwrap()]).unwrap();
        }
    }
    let original = std::fs::read(&path).unwrap();
    let (mut child, password) = start(&path, resources.path());
    let mut line = String::new();
    BufReader::new(child.0.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(!line.contains(&password));
    let ready: Value = serde_json::from_str(&line).unwrap();
    let url = ready["url"].as_str().unwrap();
    assert!(url.starts_with("http://127.0.0.1:"));
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let get = |route: &str| {
        client
            .get(format!("{url}{route}"))
            .basic_auth("opencode", Some(&password))
    };
    let status = |route: &str| {
        let call = get(route);
        async move { call.send().await.unwrap().status() }
    };
    let read = |route: &str| {
        let call = get(route);
        async move {
            call.send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    assert_eq!(
        client
            .get(format!("{url}/api/info"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get("/api/info")
            .header("origin", "https://example.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get("/api/info")
            .header("host", "example.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let info = read("/api/info").await;
    assert_eq!(info["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(info["pid"], child.0.id());
    assert_eq!(info["capabilities"]["readOnly"], true);
    let pair = client
        .post(format!("{url}/api/pair"))
        .basic_auth("opencode", Some(&password))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let redeem = format!("{url}/auth/connect/{}", pair["code"].as_str().unwrap());
    let token = client
        .get(&redeem)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(client.get(&redeem).send().await.unwrap().status() == StatusCode::UNAUTHORIZED);
    assert!(
        client
            .get(format!("{url}/api/info"))
            .basic_auth("opencode", token["token"].as_str())
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    for route in [
        "/api/experimental/generate",
        "/api/experimental/generate/text",
    ] {
        let response = client
            .post(format!("{url}{route}"))
            .basic_auth("opencode", token["token"].as_str())
            .json(&json!({"prompt":"Test"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    assert_eq!(read("/api/project").await.as_array().unwrap().len(), 1);
    assert_eq!(
        read("/api/project?archived=true")
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let first=read("/api/session?limit=1&project=global&subpath=&parentID=null&archived=false&search=%C3%A9t%C3%A9").await;
    assert_eq!(first["data"][0]["id"], "ses_b");
    let next = first["cursor"]["next"].as_str().unwrap();
    let second = read(&format!("/api/session?cursor={next}&search=other")).await;
    assert_eq!(second["data"].as_array().unwrap().len(), 1);
    assert_eq!(second["data"][0]["id"], "ses_a");
    let previous = second["cursor"]["previous"].as_str().unwrap();
    assert_eq!(
        read(&format!("/api/session?cursor={previous}")).await["data"],
        first["data"]
    );
    let one = read("/api/session/ses_a").await;
    assert_eq!(one["data"]["metadata"], json!({"test":true}));
    assert_eq!(one["data"]["location"], json!({"directory":"/work"}));
    assert_eq!(
        read("/api/session?archived=true").await["data"][0]["id"],
        "ses_c"
    );
    assert_eq!(status("/api/session?cursor=bad").await, 400);
    assert_eq!(status("/api/session/ses_missing").await, 404);
    assert_eq!(status("/api/session/ses_a/message/msg_other").await, 404);
    let page = read("/api/session/ses_a/message?limit=1&order=asc").await;
    let message = read("/api/session/ses_a/message/msg_first").await;
    assert_eq!(message["data"], page["data"][0]);
    assert_eq!(message["data"]["content"][0]["native"]["a"], 1);
    assert_eq!(message["data"]["content"][1]["text"], "end");
    let next = page["cursor"]["next"].as_str().unwrap();
    assert_eq!(
        read(&format!("/api/session/ses_a/message?cursor={next}")).await["data"][0]["id"],
        "msg_last"
    );
    assert_eq!(
        read(&format!("/api/session/ses_b/message?cursor={next}")).await["data"],
        json!([])
    );
    assert_eq!(status("/api/session/active").await, 501);
    let sync = |spaces: Value| {
        client
            .post(format!("{url}/api/experimental/space/sync"))
            .basic_auth("opencode", Some(&password))
            .json(&json!({"spaces":spaces}))
    };
    let snapshot = sync(json!([{"space":"prefs","cursor":"elsewhere.1"}]))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(snapshot["pages"][0]["type"], "snapshot");
    assert_eq!(
        snapshot["pages"][0]["entries"],
        json!([{"key":"lang","value":"en"}])
    );
    let delta = sync(json!([{"space":"prefs","cursor":"local.1"}]))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(delta["pages"][0]["type"], "delta");
    assert_eq!(delta["pages"][0]["deleted"], json!(["old"]));
    assert_eq!(
        sync(json!([{"space":"prefs"},{"space":"prefs"}]))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        sync(json!([{"space":""}])).send().await.unwrap().status(),
        400
    );
    let pending = read("/api/session/ses_b/inbox").await;
    assert_eq!(pending, read("/api/session/ses_b/inbox").await);
    assert_eq!(pending["data"].as_array().unwrap().len(), 4);
    let queue = &pending["data"];
    assert_eq!(queue[0]["id"], "msg_queued");
    assert_eq!(queue[0]["sessionID"], "ses_b");
    assert_eq!(queue[0]["delivery"], "queue");
    assert_eq!(queue[0]["time"], json!({"created":5}));
    assert_eq!(
        queue[0]["payload"]["files"][0]["source"],
        json!({"type":"inline"})
    );
    assert_eq!(queue[0]["payload"]["files"][0]["data"], "dGVzdCBtZWRpYQ==");
    assert!(queue[0]["payload"].get("time").is_none());
    assert_eq!(queue[1]["payload"]["description"], "check");
    assert_eq!(queue[2]["type"], "compaction");
    assert_eq!(
        queue[3]["payload"]["location"],
        json!({"directory":"/work"})
    );
    assert_eq!(read("/api/session/ses_a/inbox").await["data"], json!([]));
    assert_eq!(status("/api/session/ses_missing/inbox").await, 404);
    let inline = get("/api/session/ses_b/message/msg_file")
        .header("x-opencode-capabilities", "experimental-media-uri")
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(inline["data"]["files"][0].get("uri").is_none());
    assert_eq!(inline["data"]["files"][0]["data"], "dGVzdCBtZWRpYQ==");
    for path in [
        "/api/session/invalid",
        "/api/session/ses_a/message/invalid",
        "/api/session?parentID=invalid",
        "/api/experimental/blob?sessionID=invalid",
    ] {
        assert_eq!(status(path).await, 400);
    }
    let list = "/api/experimental/blob";
    let first = read(&format!(
        "{list}?sessionID=ses_retired&mime=video%2F&limit=1"
    ))
    .await;
    assert_eq!(first["data"][0]["id"], first_id);
    assert_eq!(first["data"][0]["size"], json!({"width":20,"height":21}));
    assert_eq!(first["data"][0]["durationMs"], 30);
    assert_eq!(first["data"][0]["metadata"]["sample"], 1);
    assert!(first["data"][0].get("hash").is_none());
    let after = first["cursor"]["next"].as_str().unwrap();
    let second = read(&format!("{list}?sessionID=ses_b&cursor={after}")).await;
    assert_eq!(second["data"].as_array().unwrap().len(), 1);
    assert_eq!(second["data"][0]["id"], last_id);
    let before = second["cursor"]["previous"].as_str().unwrap();
    assert_eq!(read(&format!("{list}?cursor={before}")).await, first);
    assert_eq!(
        read(&format!("{list}/{first_id}")).await["data"],
        first["data"][0]
    );
    assert_eq!(read(&format!("{list}?mime=Video")).await["data"], json!([]));
    assert_eq!(status(&format!("{list}?cursor=a")).await, 400);
    assert_eq!(status(&format!("{list}/invalid")).await, 400);
    assert_eq!(
        status(&format!("{list}/blob_0123456789ababcdefghijklmx")).await,
        404
    );
    let content = format!("{list}/{other_id}/content");
    let file = get(&content).send().await.unwrap();
    assert_eq!(file.headers()["content-type"], "text/plain; charset=utf-8");
    assert_eq!(file.headers()["content-disposition"], "attachment");
    let tag = file.headers()["etag"].clone();
    assert_eq!(file.bytes().await.unwrap().as_ref(), attachment.as_slice());
    let part = get(&content)
        .header("Range", "bytes=65534-65537")
        .header("If-Range", tag.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(part.status(), 206);
    assert_eq!(part.headers()["content-range"], "bytes 65534-65537/140000");
    assert_eq!(part.bytes().await.unwrap().len(), 4);
    assert_eq!(
        get(&content)
            .header("Range", "bytes=140001-")
            .send()
            .await
            .unwrap()
            .status(),
        416
    );
    assert_eq!(
        get(&content)
            .header("If-None-Match", tag)
            .send()
            .await
            .unwrap()
            .status(),
        304
    );
    assert_eq!(
        status(&format!("/api/experimental/media/{digest}")).await,
        404
    );
    std::fs::remove_file(blobs.join(&digest)).unwrap();
    assert_eq!(status(&content).await, 404);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&path, blobs.join(&digest)).unwrap();
        assert_eq!(status(&content).await, 503);
    }
    let media = format!("/api/experimental/media/{hash}");
    let file = get(&media).send().await.unwrap();
    assert_eq!(file.headers()["content-type"], "application/octet-stream");
    assert_eq!(file.bytes().await.unwrap().as_ref(), b"test media");
    assert_eq!(
        get(&media)
            .header("if-none-match", format!("\"{hash}\""))
            .send()
            .await
            .unwrap()
            .status(),
        304
    );
    assert_eq!(
        client
            .post(format!("{url}/api/session/ses_a/prompt"))
            .basic_auth("opencode", Some(&password))
            .send()
            .await
            .unwrap()
            .status(),
        501
    );
    drop(child.0.stdin.take());
    for _ in 0..100 {
        if let Some(exit) = child.0.try_wait().unwrap() {
            assert!(exit.success());
            assert_eq!(std::fs::read(path).unwrap(), original);
            return;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    panic!("server did not stop when the supervisor disconnected");
}

#[tokio::test]
async fn local_generation_does_not_create_history_or_forward_server_credentials() {
    use axum::{Json, Router, http::HeaderMap, routing::post};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let endpoint = Router::new().route(
        "/v1/chat/completions",
        post(|headers: HeaderMap, Json(body): Json<Value>| async move {
            assert!(!headers.contains_key("authorization"));
            assert_eq!(body["model"], "local-model");
            if body["messages"][0]["content"] == "Filter" {
                return Json(json!({"choices":[{"finish_reason":"content_filter"}]}));
            }
            if body["messages"][0]["content"] == "Tools" {
                return Json(json!({"choices":[{"message":{"role":"assistant","content":"invalid","tool_calls":[{}]}}]}));
            }
            assert_eq!(body["messages"], json!([{"role":"user","content":"Test"}]));
            Json(json!({"choices":[{"message":{"role":"assistant","content":"Tested"}}]}))
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, endpoint).await.unwrap() });
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("catalog.sqlite");
    fixture(&path);
    let before = std::fs::read(&path).unwrap();
    let (mut child, password) = configured(
        &path,
        directory.path(),
        json!([{"id":"local-model","providerID":"local","port":port}]),
    );
    let mut line = String::new();
    BufReader::new(child.0.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let ready: Value = serde_json::from_str(&line).unwrap();
    let url = format!(
        "{}/api/experimental/generate/text",
        ready["url"].as_str().unwrap()
    );
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    assert_eq!(
        client
            .post(&url)
            .json(&json!({"prompt":"Test"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let request = |body: Value| {
        client
            .post(&url)
            .basic_auth("opencode", Some(&password))
            .json(&body)
    };
    for (model, expected) in [
        (json!({"providerID":"local","id":"other"}), 404),
        (json!({"providerID":"remote","id":"local-model"}), 404),
        (
            json!({"providerID":"local","id":"local-model","variant":"unknown"}),
            422,
        ),
        (
            json!({"providerID":"local","id":"local-model","port":port}),
            400,
        ),
    ] {
        assert_eq!(
            request(json!({"prompt":"Test","model":model}))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            expected
        );
    }
    for (prompt, reason) in [("Filter", "content_filter"), ("Tools", "provider")] {
        let response = request(json!({"prompt":prompt})).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(response.json::<Value>().await.unwrap()["reason"], reason);
    }
    for body in [
        json!({"prompt":"Test"}),
        json!({"prompt":"Test","model":{"id":"local-model","providerID":"local"}}),
    ] {
        let response = request(body)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(response, json!({"data":{"text":"Tested"}}));
    }
    assert_eq!(std::fs::read(&path).unwrap(), before);
    server.abort();
}
