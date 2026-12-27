use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn secret() -> String {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).unwrap();
    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes)
}

#[tokio::test]
async fn projects_isolate_accounts_history_and_persistent_terminals() {
    let home = tempfile::tempdir().unwrap();
    let base = home.path().canonicalize().unwrap();
    let mut worker = Command::new(env!("CARGO_BIN_EXE_arccode-server"))
        .arg("--workspace")
        .env_clear()
        .env("PATH", "")
        .current_dir(&base)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut channel = BufReader::new(worker.stdout.take().unwrap());
    let mut send = |command: Value| {
        writeln!(worker.stdin.as_mut().unwrap(), "{command}").unwrap();
        let mut line = String::new();
        assert_ne!(channel.read_line(&mut line).unwrap(), 0);
        serde_json::from_str::<Value>(&line).unwrap()
    };
    let launch = |key: &str, password: &str| {
        let directory = base.join(key);
        let data = base.join(format!("{key}-storage"));
        std::fs::create_dir(&directory).unwrap();
        std::fs::create_dir(&data).unwrap();
        json!({"op":"open","key":key,"launch":{
            "database":data.join("interactive.sqlite"),"dataDir":data,"password":password,
            "localModels":[{"providerID":key,"id":"local","port":9001}],
            "interactive":{"directory":directory}
        }})
    };
    let (a, b, t) = (secret(), secret(), secret());
    let mut config = launch("alpha", &a);
    let alpha = send(config.clone())["ok"].clone();
    let first = alpha["url"].as_str().unwrap();
    config["key"] = json!("duplicate");
    config["launch"]["password"] = json!(secret());
    assert!(send(config)["error"].is_string());
    let beta = send(launch("beta", &b))["ok"].clone();
    let second = beta["url"].as_str().unwrap();
    let http = Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap();
    assert_eq!(
        http.get(format!("{second}/api/project"))
            .basic_auth("opencode", Some(&a))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let provider = http
        .get(format!("{second}/api/provider/beta"))
        .basic_auth("opencode", Some(&b))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(provider["data"]["id"], "beta");
    let metadata = http
        .patch(format!("{first}/api/project/global"))
        .basic_auth("opencode", Some(&a))
        .json(&json!({"name":"Example","icon":{"color":"red"},"commands":{"start":"echo example"}}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(metadata["name"], "Example");
    assert_eq!(metadata["commands"]["start"], "echo example");
    assert_eq!(
        http.patch(format!("{first}/api/project/global"))
            .basic_auth("opencode", Some(&a))
            .json(&json!({"canonical":base.join("beta")}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    http.post(format!("{first}/api/session"))
        .basic_auth("opencode", Some(&a))
        .json(&json!({"id":"ses_private"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        http.get(format!("{second}/api/session/ses_private"))
            .basic_auth("opencode", Some(&b))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(send(json!({"op":"terminal","key":"alpha","password":a}))["error"].is_string());
    let state = send(json!({"op":"terminal","key":"alpha","password":t}));
    let terminal = state["ok"]["terminalURL"].as_str().unwrap();
    let path = format!("{terminal}/api/pty");
    assert_eq!(
        http.get(&path)
            .basic_auth("opencode", Some(&a))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let info = http
        .post(&path)
        .basic_auth("opencode", Some(&t))
        .json(&json!({"command":"/bin/sh"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let pid = info["data"]["pid"].as_u64().unwrap();
    assert!(send(json!({"op":"suspend","key":"alpha"}))["ok"]["url"].is_null());
    let restored = send(json!({"op":"resume","key":"alpha"}));
    let url = restored["ok"]["url"].as_str().unwrap();
    assert_eq!(restored["ok"]["terminalURL"], terminal);
    let active = http
        .get(&path)
        .basic_auth("opencode", Some(&t))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(active["data"][0]["pid"], pid);
    assert_eq!(active["data"][0]["status"], "running");
    http.get(format!("{url}/api/session/ses_private"))
        .basic_auth("opencode", Some(&a))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let catalog = http
        .get(format!("{url}/api/project"))
        .basic_auth("opencode", Some(&a))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(catalog[0]["name"], "Example");
    let list = send(json!({"op":"list"}));
    assert_eq!(list["ok"].as_array().unwrap().len(), 2);
    for credential in [&a, &b, &t] {
        assert!(!list.to_string().contains(credential))
    }
    assert_eq!(
        send(json!({"op":"close","key":"alpha"}))["ok"]["closed"],
        "alpha"
    );
    assert!(
        http.get(&path)
            .basic_auth("opencode", Some(&t))
            .send()
            .await
            .is_err()
    );
    drop(worker.stdin.take());
    assert!(worker.wait().unwrap().success());
}
#[test]
fn account_bindings_reject_reassignment_across_restarts() {
    let home = tempfile::tempdir().unwrap();
    let profile = home.path().join("interactive.sqlite");
    let db = || arccode_server::Store::interactive(&profile, home.path(), home.path()).unwrap();
    db().bind_accounts(&[("codex.dev", vec![1; 32])]).unwrap();
    assert!(db().bind_accounts(&[("codex.dev", vec![2; 32])]).is_err());
    assert!(db().bind_accounts(&[("codex.other", vec![1; 32])]).is_err());
    db().bind_accounts(&[("codex.dev", vec![1; 32])]).unwrap();
}
#[test]
fn rejected_account_change_rolls_back_project_upgrade() {
    let store = tempfile::tempdir().unwrap();
    let primary = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let profile = store.path().join("interactive.sqlite");
    let single =
        || arccode_server::Store::interactive(&profile, store.path(), primary.path()).unwrap();
    let original = [("codex.dev", vec![1; 32])];
    single().bind_accounts(&original).unwrap();
    let roots = std::collections::BTreeMap::from([(
        "prj_second".to_owned(),
        second.path().canonicalize().unwrap(),
    )]);
    let group = |bindings: &[(&str, Vec<u8>)]| {
        arccode_server::Store::interactive_projects(
            &profile,
            store.path(),
            primary.path(),
            &roots,
            bindings,
        )
    };
    assert!(group(&[("codex.dev", vec![2; 32])]).is_err());
    single().bind_accounts(&original).unwrap();
    assert!(group(&original).is_ok());
}

#[test]
fn existing_sessions_reject_a_switched_identity() {
    let home = tempfile::tempdir().unwrap();
    let profile = home.path().join("interactive.sqlite");
    let db = || arccode_server::Store::interactive(&profile, home.path(), home.path()).unwrap();
    for sid in ["ses_a", "ses_b"] {
        db().create_native(
            sid,
            "example",
            &json!({"id":"default","providerID":"codex"}),
        )
        .unwrap();
    }
    assert!(db().check_identity("ses_a", "codex", &[1; 32]).unwrap());
    assert!(!db().check_identity("ses_a", "codex", &[2; 32]).unwrap());
    assert!(!db().check_identity("ses_a", "claude", &[1; 32]).unwrap());
    assert!(db().check_identity("ses_b", "codex", &[2; 32]).unwrap());
    assert!(db().check_identity("ses_a", "codex", &[1; 32]).unwrap());
}
#[test]
fn older_history_without_identity_is_not_silently_bound() {
    let home = tempfile::tempdir().unwrap();
    let profile = home.path().join("interactive.sqlite");
    let db = || arccode_server::Store::interactive(&profile, home.path(), home.path()).unwrap();
    let model = json!({"id":"default","providerID":"claude"});
    db().create_native("ses_old", "existing", &model).unwrap();
    db().admit_native(
        "ses_old",
        "msg_old",
        serde_json::json!({"text":"private"}),
        "steer",
        true,
    )
    .unwrap();
    db().next_native("ses_old", None).unwrap().unwrap();
    rusqlite::Connection::open(&profile)
        .unwrap()
        .execute("DROP TABLE native_session_identity", [])
        .unwrap();
    assert!(
        db().create_native("ses_old", "existing", &model)
            .unwrap()
            .1
            .is_none()
    );
    assert!(!db().check_identity("ses_old", "claude", &[3; 32]).unwrap());
    assert!(db().session_exists("ses_old").unwrap());
}
