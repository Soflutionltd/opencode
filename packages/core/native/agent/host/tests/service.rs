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
    assert!(!id.starts_with("scratch-code-"));
    let code = client
        .post(format!(
            "http://127.0.0.1:{port}/api/experimental/location/scratch?code=true"
        ))
        .basic_auth("opencode", known["password"].as_str())
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let directory = code["directory"].as_str().unwrap();
    assert_eq!(
        Path::new(directory).parent(),
        Some(&*home.join(".local/share/opencode/scratch-code"))
    );
    let (_, found) = ask(&known, &format!("location?location[directory]={directory}")).await;
    assert!(
        found["project"]["id"]
            .as_str()
            .unwrap()
            .starts_with("scratch-code-")
    );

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

    // Other devices were let in through a tunnel it does not have.
    fs::remove_file(before).unwrap();
    let config = home.join(".config/opencode");
    fs::create_dir_all(&config).unwrap();
    let remote = json!({"remote":{"route":"a"}}).to_string();
    fs::write(config.join("service-arccode-internal.json"), &remote).unwrap();
    assert!(!start(&home, free()).ends());
}

fn configure(home: &Path, name: &str, config: &Value) {
    let folder = home.join(".config/opencode");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(name), config.to_string()).unwrap();
}

async fn paired(known: &Value) -> (StatusCode, Value) {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let sent = client
        .post(format!("{}/api/pair", known["url"].as_str().unwrap()))
        .basic_auth("opencode", known["password"].as_str());
    let answer = sent.send().await.unwrap();
    (answer.status(), answer.json().await.unwrap())
}

#[tokio::test]
async fn a_link_lets_another_device_in_once() {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().canonicalize().unwrap();
    configure(
        &home,
        "service-arccode-internal.json",
        &json!({"hostname":"0.0.0.0"}),
    );
    let port = free();
    let mut service = start(&home, port);
    let known = registered(&home).await;
    // Programs of this computer still find it here.
    assert_eq!(known["url"], format!("http://127.0.0.1:{port}"));
    let (_, info) = ask(&known, "info").await;
    assert_eq!(info["urls"][0], known["url"]);

    let (status, link) = paired(&known).await;
    assert_eq!((status, &link["expires_in"]), (StatusCode::OK, &json!(300)));
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = known["url"].as_str().unwrap();
    let open = async || {
        let sent = client.get(format!(
            "{url}/auth/connect/{}",
            link["code"].as_str().unwrap()
        ));
        let answer = sent.send().await.unwrap();
        (answer.status(), answer.json::<Value>().await.unwrap())
    };
    let (status, given) = open().await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(open().await.0, StatusCode::UNAUTHORIZED);

    // The token it gave stands for the password.
    let mut device = known.clone();
    device["password"] = given["token"].clone();
    assert_eq!(ask(&device, "session").await.0, StatusCode::OK);
    device["password"] = json!(format!("{}x", given["token"].as_str().unwrap()));
    assert_eq!(ask(&device, "session").await.0, StatusCode::UNAUTHORIZED);

    // A page that gave this address its own name is refused.
    let sent = client
        .get(format!("{url}/api/info"))
        .header("host", "evil.test")
        .basic_auth("opencode", known["password"].as_str());
    assert_eq!(sent.send().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert!(service.end());

    // A policy turns all of it off, for devices already let in too.
    let policy = json!({"experimental":{"policies":[{"action":"experimental.server.pair","resource":"*","effect":"deny"}]}});
    configure(&home, "opencode.json", &policy);
    let _service = start(&home, port);
    let known = registered(&home).await;
    assert_eq!(paired(&known).await.0, StatusCode::FORBIDDEN);
    device["password"] = given["token"].clone();
    assert_eq!(ask(&device, "session").await.0, StatusCode::FORBIDDEN);
    assert_eq!(ask(&known, "session").await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_changed_configuration_is_used_without_a_restart() {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path().canonicalize().unwrap();
    let project = home.join("project");
    fs::create_dir_all(&project).unwrap();
    configure(&home, "opencode.json", &json!({"shell":"zsh"}));
    let _service = start(&home, free());
    let known = registered(&home).await;
    let place = format!("location[directory]={}", project.display());
    let own = format!("config?{place}");
    let (status, config) = ask(&known, &own).await;
    assert_eq!(
        (status, &config[0]["info"]),
        (StatusCode::OK, &json!({"shell":"zsh"}))
    );
    assert_eq!(config[1]["type"], "directory");

    // By a client.
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let sent = client
        .patch(format!(
            "{}/api/experimental/config",
            known["url"].as_str().unwrap()
        ))
        .basic_auth("opencode", known["password"].as_str())
        .json(&json!({"shell":null,"agents":{"explore":{"model":"a/b"}}}));
    assert_eq!(sent.send().await.unwrap().status(), StatusCode::NO_CONTENT);
    let (_, config) = ask(&known, &own).await;
    let info = json!({"agents":{"explore":{"model":"a/b"}}});
    assert_eq!(config[0]["info"], info);

    // By hand. A file that is half written changes nothing.
    let agents = format!("agent?{place}");
    let has = async |name: &str| {
        let (_, agents) = ask(&known, &agents).await;
        let agents = agents["data"].as_array().unwrap().clone();
        agents.iter().any(|agent| agent["id"] == name)
    };
    let file = project.join("opencode.json");
    fs::write(&file, r#"{"agents":{"mine":{"mode":"subagent"}}}"#).unwrap();
    for _ in 0..100 {
        if has("mine").await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(has("mine").await);
    fs::write(&file, r#"{"agents":{"#).unwrap();
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(has("mine").await);
}
