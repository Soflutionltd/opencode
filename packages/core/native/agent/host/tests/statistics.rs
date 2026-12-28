//! What is sent about the use of ArcCode, and when.
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use jiff::{Timestamp, ToSpan, tz::TimeZone};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

const PASSWORD: &str = "fixture-launch-password-0123456789abcdef";

struct Service {
    process: Child,
    base: String,
}

impl Drop for Service {
    fn drop(&mut self) {
        drop(self.process.stdin.take());
        let _ = self.process.wait();
    }
}

impl Service {
    fn open(home: &Path) -> Self {
        let start = json!({"certificate":"","key":"","port":0,"relay":""});
        std::fs::write(home.join("phones.json"), start.to_string()).unwrap();
        let mut process = Command::new(env!("CARGO_BIN_EXE_arccode-server"))
            .env_clear()
            .env("HOME", home)
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let config = json!({"database":home.join("interactive.sqlite"),"dataDir":home,
            "password":PASSWORD,"localModels":[{"providerID":"local","id":"m","port":1}],"interactive":{"directory":home,"extensions":[]}});
        writeln!(process.stdin.as_mut().unwrap(), "{config}").unwrap();
        let mut line = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let ready: Value = serde_json::from_str(&line).unwrap();
        let base = format!("{}/api", ready["url"].as_str().unwrap());
        Self { process, base }
    }

    async fn ask(&self, method: &str, body: Option<Value>) -> (StatusCode, Value) {
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let path = format!("{}/experimental/statistics", self.base);
        let asked = http.request(method.parse().unwrap(), path);
        let asked = asked.basic_auth("opencode", Some(PASSWORD));
        let asked = match body {
            Some(body) => asked.json(&body),
            None => asked,
        };
        let answer = asked.send().await.unwrap();
        (answer.status(), answer.json().await.unwrap())
    }
}

type Heard = Arc<Mutex<Vec<(String, Value)>>>;

/// Stands in for the service on the internet.
async fn listen() -> (String, Heard) {
    let heard = Heard::default();
    let own = |headers: &HeaderMap| {
        let name = headers["authorization"].to_str().unwrap();
        name.strip_prefix("Bearer ").unwrap().to_owned()
    };
    let keep = move |State(heard): State<Heard>, headers: HeaderMap, Json(body): Json<Value>| async move {
        heard.lock().unwrap().push((own(&headers), body));
        StatusCode::NO_CONTENT
    };
    let drop = move |State(heard): State<Heard>, headers: HeaderMap| async move {
        let name = own(&headers);
        heard.lock().unwrap().retain(|(own, _)| *own != name);
        StatusCode::NO_CONTENT
    };
    let router = Router::new().route("/report", post(keep).delete(drop));
    let router = router.with_state(heard.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    (address, heard)
}

async fn until(ready: impl Fn() -> bool) {
    for _ in 0..150 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("nothing came");
}

#[tokio::test]
async fn a_day_is_told_once_and_only_after_a_yes() {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().canonicalize().unwrap();
    drop(Service::open(&home));

    let zone = TimeZone::system();
    let noon = Timestamp::now().to_zoned_datetime(zone).start_of_day();
    let noon = noon.unwrap().checked_sub(12.hours()).unwrap();
    let (day, noon) = (noon.date(), noon.timestamp().as_millisecond());
    {
        let db = Connection::open(home.join("interactive.sqlite")).unwrap();
        let project = db.query_row("SELECT id FROM project LIMIT 1", [], |row| {
            row.get::<_, String>(0)
        });
        let project = project.unwrap();
        db.execute("INSERT INTO session_v2(id,project_id,slug,directory,title,version,time_created,time_updated) VALUES('ses_a',?1,'a',?2,'Secret title','1',?3,?3)", params![project, home.to_str(), noon]).unwrap();
        let step = |finish: &str, wait: i64| {
            json!({"model":{"providerID":"private-company","id":"secret-model"},"finish":finish,
            "content":[{"type":"text","text":"Secret words"}],
            "time":{"created":noon,"firstToken":noon + wait,"completed":noon + 6_000}})
        };
        let ended = json!({"outcome":"succeeded"});
        let early = noon - 48 * 3_600_000;
        for (at, (id, kind, time, data)) in [
            ("msg_a", "assistant", noon, step("tool-calls", 500)),
            ("msg_b", "assistant", noon, step("stop", 2_500)),
            ("msg_c", "idle", noon, ended.clone()),
            // Before the user said yes.
            ("msg_d", "idle", early, ended),
        ]
        .into_iter()
        .enumerate()
        {
            db.execute("INSERT INTO session_message(id,session_id,type,seq,time_created,time_updated,data) VALUES(?1,'ses_a',?2,?3,?4,?4,?5)", params![id, kind, at as i64 + 1, time, data.to_string()]).unwrap();
        }
    }

    let (address, heard) = listen().await;
    let file = home.join("statistics.json");
    let kept = json!({"on":null,"id":"first","since":0,"address":address});
    std::fs::write(&file, kept.to_string()).unwrap();
    let service = Service::open(&home);
    let (_, shown) = service.ask("GET", None).await;
    assert_eq!((&shown["on"], &shown["sent"]), (&Value::Null, &json!([])));
    assert_eq!(shown["example"]["format"], 1);
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert!(heard.lock().unwrap().is_empty());
    drop(service);

    let since = noon - 3_600_000;
    let kept = json!({"on":true,"id":"first","since":since,"address":address,
        "versions":{day.to_string():"0.0.1"},
        "failures":{day.to_string():{"private-company":{"network":2}}}});
    std::fs::write(&file, kept.to_string()).unwrap();
    let service = Service::open(&home);
    until(|| !heard.lock().unwrap().is_empty()).await;
    let (name, report) = heard.lock().unwrap()[0].clone();
    assert_eq!(name, "first");
    assert_eq!(
        (&report["day"], &report["version"]),
        (&json!(day), &json!("0.0.1"))
    );
    assert_eq!(
        report["replies"],
        json!({"finished":1,"failed":0,"stopped":0})
    );
    assert_eq!(
        report["models"],
        json!([{"provider":"other","model":"other","replies":1,"calls":2,
            "waits":[1,0,1,0,0,0,0,0,0],"lasts":[0,2,0,0,0,0,0,0,0]}])
    );
    assert_eq!(
        report["failures"],
        json!([{"provider":"other","kind":"network","count":2}])
    );
    let text = report.to_string().to_lowercase();
    assert!(!text.contains("secret") && !text.contains("private"));
    until(|| std::fs::read_to_string(&file).unwrap().contains("\"at\"")).await;
    drop(service);

    // It is not told again, and the user reads what was.
    let service = Service::open(&home);
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert_eq!(heard.lock().unwrap().len(), 1);
    let (_, shown) = service.ask("GET", None).await;
    assert_eq!(shown["sent"][0]["report"], report);

    let (status, _) = service.ask("DELETE", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(heard.lock().unwrap().is_empty());
    let (_, shown) = service.ask("GET", None).await;
    assert_eq!((&shown["on"], &shown["sent"]), (&json!(true), &json!([])));
    let kept = std::fs::read_to_string(&file).unwrap();
    assert!(!kept.contains("\"first\""));
    service.ask("PUT", Some(json!({"on":false}))).await;
    let (_, shown) = service.ask("GET", None).await;
    assert_eq!(shown["on"], false);
}
