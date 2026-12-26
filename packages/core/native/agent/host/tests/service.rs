//! The service that runs by itself, as the desktop app starts, finds and ends it.
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::{
    fs,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Running {
    fn ends(&mut self) -> bool {
        for _ in 0..1500 {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status.success();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("still running");
    }

    fn end(&mut self) -> bool {
        let mut asked = Command::new("/bin/kill");
        let asked = asked.arg(self.0.id().to_string()).status();
        assert!(asked.unwrap().success());
        self.ends()
    }
}

fn start(home: &Path, port: u16) -> Running {
    let program = Command::new(env!("CARGO_BIN_EXE_arccode-server"))
        .args(["serve", "--service", "--port", &port.to_string()])
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn();
    Running(program.unwrap())
}

fn free() -> u16 {
    let taken = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    taken.local_addr().unwrap().port()
}

fn file(home: &Path) -> PathBuf {
    home.join(".local/state/opencode/service-arccode-internal.json")
}

/// What the service says of itself once it can be used.
async fn registered(home: &Path) -> Value {
    for _ in 0..1000 {
        if let Ok(text) = fs::read(file(home)) {
            return serde_json::from_slice(&text).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("not registered");
}

async fn ask(known: &Value, path: &str) -> (StatusCode, Value) {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("{}/api/{path}", known["url"].as_str().unwrap());
    let sent = client
        .get(url)
        .basic_auth("opencode", known["password"].as_str());
    let answer = sent.send().await.unwrap();
    (answer.status(), answer.json().await.unwrap())
}

#[tokio::test]
async fn one_service_runs_until_it_is_told_to_end() {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().canonicalize().unwrap();
    let port = free();
    let mut first = start(&home, port);
    let known = registered(&home).await;
    assert_eq!(known["pid"], first.0.id());
    assert_eq!(known["url"], format!("http://127.0.0.1:{port}"));
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(file(&home)).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let (status, info) = ask(&known, "info").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(info["version"], known["version"]);
    assert_eq!(info["pid"], known["pid"]);

    // The app recognizes a folder without a project by its place.
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let made = client
        .post(format!(
            "http://127.0.0.1:{port}/api/experimental/location/scratch"
        ))
        .basic_auth("opencode", known["password"].as_str());
    let made = made.send().await.unwrap().json::<Value>().await.unwrap();
    let place = Path::new(made["directory"].as_str().unwrap()).parent();
    assert_eq!(place, Some(&*home.join(".local/share/opencode/scratch")));
    let path = format!(
        "location?location[directory]={}",
        made["directory"].as_str().unwrap()
    );
    let (_, found) = ask(&known, &path).await;
    let id = found["project"]["id"].as_str().unwrap();
    assert!(id.starts_with("scratch-"), "{found}");

    // Another one sees it and leaves it alone.
    assert!(start(&home, port).ends());
    assert_eq!(registered(&home).await, known);

    // The next one has the same password, so clients can go on.
    assert!(first.end());
    assert!(!file(&home).exists());
    let mut second = start(&home, port);
    let next = registered(&home).await;
    assert_eq!(next["password"], known["password"]);
    assert_ne!(next["id"], known["id"]);

    // It ends when another one is written down, and does not erase that.
    fs::write(file(&home), known.to_string()).unwrap();
    assert!(second.ends());
    assert_eq!(registered(&home).await, known);
}

#[tokio::test]
async fn it_does_not_start_when_something_would_be_lost() {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().canonicalize().unwrap();
    let data = home.join(".local/share/opencode");
    fs::create_dir_all(&data).unwrap();
    let before = data.join("opencode-arccode-internal.db");
    fs::write(&before, "not a database").unwrap();
    assert!(!start(&home, free()).ends());
    assert!(!data.join("arccode-internal/interactive.sqlite").exists());
    assert_eq!(fs::read(&before).unwrap(), b"not a database");
    assert!(!file(&home).exists());

    // Other devices were let in: it would not answer them.
    fs::remove_file(before).unwrap();
    let config = home.join(".config/opencode");
    fs::create_dir_all(&config).unwrap();
    let remote = json!({"remote":{"route":"a"}}).to_string();
    fs::write(config.join("service-arccode-internal.json"), &remote).unwrap();
    assert!(!start(&home, free()).ends());
}
