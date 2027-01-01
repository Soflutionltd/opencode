//! What a paired phone can reach, and how it knows this computer.
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_rustls::rustls::{
    self,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
    },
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
        Self::started(home, Command::new)
    }

    fn started(home: &Path, program: impl FnOnce(&'static str) -> Command) -> Self {
        let file = home.join("phones.json");
        if !file.exists() {
            // Never the real relay.
            let start = json!({"certificate":"","key":"","port":0,"relay":""});
            std::fs::write(file, start.to_string()).unwrap();
        }
        let mut process = program(env!("CARGO_BIN_EXE_arccode-server"))
            .env_clear()
            .env("HOME", home)
            .current_dir(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let config = json!({"database":home.join("interactive.sqlite"),"dataDir":home,
            "password":PASSWORD,"localModels":[{"providerID":"local","id":"m","port":1}],"interactive":{"directory":home,"extensions":[],"open":true,"config":{"directory":home.join("config"),"system":home.join("system")},
                "control":{"folder":home.join("control")}}});
        writeln!(process.stdin.as_mut().unwrap(), "{config}").unwrap();
        let mut line = String::new();
        BufReader::new(process.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let ready: Value = serde_json::from_str(&line).unwrap();
        let base = format!("{}/api", ready["url"].as_str().unwrap());
        Self { process, base }
    }

    async fn ask(&self, method: &str, path: &str) -> Value {
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let asked = http.request(method.parse().unwrap(), format!("{}/{path}", self.base));
        let answer = asked.basic_auth("opencode", Some(PASSWORD)).send().await;
        answer.unwrap().json().await.unwrap()
    }

    async fn send(&self, method: &str, path: &str, body: Value) {
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let asked = http.request(method.parse().unwrap(), format!("{}/{path}", self.base));
        let asked = asked.basic_auth("opencode", Some(PASSWORD));
        let answer = asked.json(&body).send().await.unwrap();
        let status = answer.status();
        assert!(status.is_success(), "{status} {:?}", answer.text().await);
    }

    async fn away(&self, on: bool) {
        self.send("PUT", "experimental/phone/away", json!({"on":on}))
            .await;
    }

    /// As a tool of an agent asks one.
    async fn question(&self, sid: &str) {
        let field = json!({"key":"a","type":"string","title":"Which?"});
        let form = json!({"title":"Question","fields":[field]});
        self.send("POST", &format!("session/{sid}/form"), form)
            .await;
    }

    /// What the screen shows to a phone.
    async fn shown(&self) -> Value {
        let shown = self.ask("POST", "experimental/phone/code").await;
        assert_eq!(shown["expires_in"], 300);
        serde_json::from_str(shown["text"].as_str().unwrap()).unwrap()
    }
}

/// Trusts the certificate with this fingerprint, as the app does.
#[derive(Debug)]
struct Pinned(String, rustls::crypto::CryptoProvider);

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if URL_SAFE_NO_PAD.encode(Sha256::digest(certificate)) == self.0 {
            return Ok(ServerCertVerified::assertion());
        }
        Err(rustls::Error::General("another computer".into()))
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("too old".into()))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let known = &self.1.signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, certificate, signed, known)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.1.signature_verification_algorithms.supported_schemes()
    }
}

struct Phone {
    key: String,
    port: u64,
    token: String,
}

type Line = tokio_rustls::client::TlsStream<tokio::net::TcpStream>;

impl Phone {
    fn new(shown: &Value) -> Self {
        Self {
            key: shown["key"].as_str().unwrap().to_owned(),
            port: shown["port"].as_u64().unwrap(),
            token: String::new(),
        }
    }

    async fn line(&self) -> std::io::Result<Line> {
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider.clone()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned(self.key.clone(), provider)))
            .with_no_client_auth();
        let address = format!("127.0.0.1:{}", self.port);
        let mut stream = tokio::net::TcpStream::connect(&address).await;
        for _ in 0..300 {
            if stream.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
            stream = tokio::net::TcpStream::connect(&address).await;
        }
        let name = ServerName::try_from("arccode.local").unwrap();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
        connector.connect(name, stream?).await
    }

    async fn say(&self, line: &mut Line, method: &str, path: &str, body: &str) {
        let text = format!(
            "{method} {path} HTTP/1.1\r\nhost: mac\r\nauthorization: Bearer {}\r\ncontent-type: application/json\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
            self.token,
            body.len()
        );
        line.write_all(text.as_bytes()).await.unwrap();
        line.flush().await.unwrap();
    }

    async fn ask(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let mut line = self.line().await.unwrap();
        self.say(&mut line, method, path, &body.to_string()).await;
        let mut text = String::new();
        line.read_to_string(&mut text).await.unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(body).unwrap_or_default())
    }

    async fn pair(&mut self, code: &Value) -> u16 {
        let asked = json!({"code":code,"name":" Phone\n"});
        let (status, answer) = self.ask("POST", "/pair", asked).await;
        answer["token"]
            .as_str()
            .unwrap_or_default()
            .clone_into(&mut self.token);
        status
    }
}

/// An application of macOS starts with 256, which a few projects with connections use up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn many_clients_do_not_use_up_the_files_it_may_open() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::started(home.path(), |server| {
        let mut shell = Command::new("/bin/sh");
        let script = "ulimit -S -n 64 && exec \"$0\"";
        shell.args(["-c", script]).arg(server);
        shell
    });
    let place = service.base.trim_start_matches("http://");
    let place = place.trim_end_matches("/api");
    let clients = (0..120).map(|_| std::net::TcpStream::connect(place).unwrap());
    let clients = clients.collect::<Vec<_>>();
    let list = service.ask("GET", "session").await;
    assert!(list["data"].is_array(), "{list}");
    drop(clients);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phone_keeps_missions_under_their_project_conversation() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::open(home.path());
    let shown = service.shown().await;
    let mut phone = Phone::new(&shown);
    assert_eq!(phone.pair(&shown["code"]).await, 200);
    service
        .send("POST", "session", json!({"id":"ses_root"}))
        .await;
    service.send("POST", "experimental/session/import", json!({
        "info":{"id":"ses_child","parentID":"ses_root","title":"Check","time":{"created":1}},"messages":[]
    })).await;
    service.send("POST", "experimental/session/import", json!({
        "info":{"id":"ses_leaf","parentID":"ses_child","title":"Review","time":{"created":2}},"messages":[]
    })).await;
    let (status, page) = phone
        .ask("GET", "/api/experimental/phone/home", json!({}))
        .await;
    assert_eq!(status, 200);
    let rows = page["data"]["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], "ses_root");
    assert_eq!(rows[0]["missions"][0]["id"], "ses_child");
    assert_eq!(rows[0]["missions"][0]["title"], "Check");
    assert_eq!(rows[0]["missions"].as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["descendants"][0]["parentID"], "ses_child");
    assert_eq!(rows[0]["descendants"][0]["id"], "ses_leaf");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phone_side_questions_cannot_attach_paths_or_request_skills() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::open(home.path());
    let shown = service.shown().await;
    let mut phone = Phone::new(&shown);
    assert_eq!(phone.pair(&shown["code"]).await, 200);
    let path = "/api/experimental/phone/session/ses_root/btw";
    for key in ["files", "skills"] {
        let body = json!({"question":"Status?",(key):[]});
        let (status, error) = phone.ask("POST", path, body).await;
        assert_eq!(status, 400);
        assert!(error.to_string().contains(key), "{error}");
    }
    assert_eq!(
        phone.ask("POST", path, json!({"question":" "})).await.0,
        400
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_is_paired_once_and_reaches_only_what_it_needs() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::open(home.path());
    assert_eq!(
        service.ask("GET", "experimental/phone").await["data"],
        json!([])
    );
    let old = service.shown().await["code"].clone();
    let shown = service.shown().await;
    assert_eq!(shown["arccode"], 1);
    let mut phone = Phone::new(&shown);
    // Another code replaced the first one.
    assert_eq!(phone.pair(&old).await, 401);
    assert_eq!(phone.ask("GET", "/api/session", json!({})).await.0, 401);
    assert_eq!(phone.pair(&shown["code"]).await, 200);
    assert_eq!(Phone::new(&shown).pair(&shown["code"]).await, 401);

    let made = phone.ask("POST", "/api/session", json!({})).await;
    assert_eq!(made.0, 200, "{made:?}");
    let (status, sessions) = phone.ask("GET", "/api/session", json!({})).await;
    assert_eq!((status, sessions["data"][0]["id"].is_string()), (200, true));
    let home_screen = phone
        .ask("GET", "/api/experimental/phone/home", json!({}))
        .await;
    let own = &home_screen.1["data"]["sessions"][0];
    assert_eq!(own["id"], sessions["data"][0]["id"]);
    assert_eq!(
        (&own["running"], &own["unread"], &own["waiting"]),
        (&json!(false), &json!(false), &json!([]))
    );
    for (method, path) in [
        ("GET", "/api/config"),
        ("GET", "/api/fs/list"),
        ("GET", "/api/experimental/phone"),
        ("POST", "/api/experimental/phone/code"),
        ("POST", "/api/pair"),
        ("GET", "/api/session/../config"),
        ("GET", "/api/session/%2e%2e/config"),
        ("PATCH", "/api/session/ses_1"),
        ("PUT", "/api/experimental/session/ses_1/access"),
        ("POST", "/api/session/ses_1/move"),
        ("POST", "/api/session/ses_1/shell"),
        ("GET", "/"),
    ] {
        assert_eq!(phone.ask(method, path, json!({})).await.0, 403, "{path}");
    }

    // Nothing that would let someone else in is kept as it is.
    let kept = std::fs::read_to_string(home.path().join("phones.json")).unwrap();
    assert!(!kept.contains(&phone.token));
    let mode = std::fs::metadata(home.path().join("phones.json")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(mode.permissions().mode() & 0o777, 0o600);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_chats_without_a_project_and_tidies() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::open(home.path());
    let shown = service.shown().await;
    let mut phone = Phone::new(&shown);
    assert_eq!(phone.pair(&shown["code"]).await, 200);
    let first = async || {
        let path = "/api/experimental/phone/home";
        phone.ask("GET", path, json!({})).await.1["data"].take()
    };

    let path = "/api/experimental/location/scratch";
    let (status, place) = phone.ask("POST", path, json!({})).await;
    assert_eq!(status, 200, "{place}");
    let chat = json!({"id":"ses_chat","location":place});
    assert_eq!(phone.ask("POST", "/api/session", chat).await.0, 200);
    let work = json!({"id":"ses_work"});
    assert_eq!(phone.ask("POST", "/api/session", work).await.0, 200);
    let shown = first().await;
    assert_eq!(shown["points"], json!([]));
    let all = shown["sessions"].as_array().unwrap();
    let find = |id: &str| all.iter().find(|own| own["id"] == id).unwrap();
    assert_eq!(find("ses_chat")["chat"], true);
    assert_eq!(find("ses_work")["chat"], false);
    assert_eq!(find("ses_chat")["model"]["id"], "m");
    // Its folder is no project of the user.
    assert!(!shown["projects"].to_string().contains("scratch-"));

    let options = json!([{"value":"a","label":"A"},{"value":"b","label":"B"}]);
    let field = json!({"key":"way","type":"string","title":"Which?","options":options});
    let form = json!({"title":"Question","fields":[field]});
    let path = "session/ses_chat/form";
    service.send("POST", path, form).await;
    let shown = first().await;
    let all = shown["sessions"].as_array().unwrap().iter();
    let asked = all.flat_map(|own| own["waiting"].as_array().unwrap());
    let asked = asked.collect::<Vec<_>>();
    assert_eq!(asked[0]["field"], json!({"key":"way","options":options}));

    let own = "/api/experimental/phone/session/ses_chat";
    let named = json!({"title":"Tuscany"});
    assert_eq!(phone.ask("PATCH", own, named).await.0, 204);
    let rules = json!([{"action":"*","resource":"*","effect":"allow"}]);
    let more = json!({"permissions":rules});
    assert_eq!(phone.ask("PATCH", own, more).await.0, 400);
    let shown = first().await;
    let titles = shown["sessions"].as_array().unwrap().iter();
    assert!(titles.clone().any(|own| own["title"] == "Tuscany"));
    let away = json!({"archived":true});
    assert_eq!(phone.ask("PATCH", own, away).await.0, 204);
    let gone = phone
        .ask("DELETE", "/api/session/ses_work", json!({}))
        .await;
    assert_eq!(gone.0, 204);
    assert_eq!(first().await["sessions"], json!([]));
    let (status, own) = phone
        .ask("GET", "/api/experimental/phone/setup", json!({}))
        .await;
    assert_eq!(status, 200, "{own}");
    assert_eq!(own["data"]["access"], "review");
    assert!(own["data"]["rules"].is_array() && own["data"]["skills"].is_array());
    let spent = "/api/experimental/spent?days=7";
    assert_eq!(phone.ask("GET", spent, json!({})).await.0, 200);
    let point = "/api/experimental/point/pnt_1";
    assert_eq!(phone.ask("DELETE", point, json!({})).await.0, 404);
    let waiting = "/api/session/ses_chat/inbox/msg_1";
    assert_eq!(phone.ask("DELETE", waiting, json!({})).await.0, 204);
}

/// The files of a folder that hold a text.
fn holding(folder: &Path, text: &str) -> Vec<std::path::PathBuf> {
    let files = std::fs::read_dir(folder).unwrap();
    let files = files.flat_map(|own| {
        let path = own.unwrap().path();
        if path.is_dir() {
            return holding(&path, text);
        }
        let bytes = std::fs::read(&path).unwrap_or_default();
        let found = bytes.windows(text.len()).any(|own| own == text.as_bytes());
        found.then_some(path).into_iter().collect()
    });
    files.collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_that_is_not_kept_leaves_nothing() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::open(home.path());
    let shown = service.shown().await;
    let mut phone = Phone::new(&shown);
    assert_eq!(phone.pair(&shown["code"]).await, 200);
    let start = async |sid: &str| {
        let path = "/api/experimental/location/scratch?passing=true";
        let place = phone.ask("POST", path, json!({})).await.1;
        // Another agent cannot be asked for.
        let chat = json!({"id":sid,"location":place,"agent":"build"});
        let (status, made) = phone.ask("POST", "/api/session", chat).await;
        assert_eq!(status, 200, "{made}");
        assert_eq!(made["data"]["agent"], "arccode-passing");
        let own = format!("/api/session/{sid}/prompt");
        let said = json!({"text":"quokkasecret","resume":false});
        assert_eq!(phone.ask("POST", &own, said).await.0, 200);
        std::path::PathBuf::from(place["directory"].as_str().unwrap())
    };
    let folder = start("ses_gone").await;
    assert!(folder.is_dir());
    assert!(!holding(home.path(), "quokkasecret").is_empty());

    let listed = service.ask("GET", "session").await;
    assert_eq!(listed["data"], json!([]));
    let path = "/api/experimental/phone/home";
    let shown = phone.ask("GET", path, json!({})).await.1["data"].take();
    assert_eq!(shown["sessions"][0]["passing"], true);
    assert_eq!(shown["sessions"][0]["title"], "");
    assert!(shown["sessions"][0]["preview"].is_null());
    let another = service.shown().await;
    let mut second = Phone::new(&another);
    assert_eq!(second.pair(&another["code"]).await, 200);
    let other = second.ask("GET", path, json!({})).await.1;
    assert_eq!(other["data"]["sessions"], json!([]));
    let read = second
        .ask("GET", "/api/session/ses_gone/message", json!({}))
        .await;
    assert!(matches!(read.0, 401 | 403 | 404));

    let own = "/api/session/ses_gone";
    assert_eq!(phone.ask("DELETE", own, json!({})).await.0, 204);
    assert!(!folder.exists());
    assert_eq!(
        holding(home.path(), "quokkasecret"),
        Vec::<std::path::PathBuf>::new()
    );
    assert_eq!(phone.ask("GET", own, json!({})).await.0, 404);

    let folder = start("ses_left").await;
    let keep = folder.parent().unwrap().join("unrelated");
    std::fs::create_dir(&keep).unwrap();
    let link = folder
        .parent()
        .unwrap()
        .join("01234567-1234-4234-8234-012345678901");
    std::os::unix::fs::symlink(&keep, &link).unwrap();
    drop(service);
    let _service = Service::open(home.path());
    assert!(keep.is_dir() && link.is_symlink());
    assert_eq!(
        phone.ask("GET", "/api/session/ses_left", json!({})).await.0,
        404
    );
    assert!(!folder.exists());
    assert_eq!(
        holding(home.path(), "quokkasecret"),
        Vec::<std::path::PathBuf>::new()
    );
}

fn git(folder: &Path, asked: &[&str]) {
    let own = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
    let done = Command::new("git")
        .current_dir(folder)
        .args(own)
        .args(asked)
        .output();
    assert!(done.unwrap().status.success(), "{asked:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_works_in_a_project() {
    let home = tempfile::tempdir().unwrap();
    let shop = home.path().join("shop");
    std::fs::create_dir_all(shop.join("src")).unwrap();
    std::fs::write(home.path().join("secret.txt"), "secret").unwrap();
    std::fs::write(shop.join("src/a.txt"), "hello").unwrap();
    std::fs::write(shop.join("long.txt"), "é".repeat(200_000)).unwrap();
    std::fs::write(shop.join("picture"), [0, 159, 146]).unwrap();
    std::os::unix::fs::symlink("../secret.txt", shop.join("out")).unwrap();
    git(&shop, &["init", "-q", "-b", "main"]);
    git(&shop, &["add", "."]);
    git(&shop, &["commit", "-qm", "one"]);
    let service = Service::open(home.path());
    let shown = service.shown().await;
    let mut phone = Phone::new(&shown);
    assert_eq!(phone.pair(&shown["code"]).await, 200);
    let place = json!({"directory":shop});
    let made = json!({"id":"ses_work","location":place});
    assert_eq!(phone.ask("POST", "/api/session", made).await.0, 200);
    let first = async || {
        let path = "/api/experimental/phone/home";
        phone.ask("GET", path, json!({})).await.1["data"].take()
    };
    let shown = first().await;
    let project = shown["projects"].as_array().unwrap().iter();
    let mut project = project.filter(|own| own["canonical"].as_str().unwrap().ends_with("/shop"));
    let project = project.next().unwrap()["id"].as_str().unwrap().to_owned();
    let base = format!("/api/experimental/phone/project/{project}");

    let look = async |path: &str| {
        let path = format!("{base}/files?path={path}");
        phone.ask("GET", &path, json!({})).await
    };
    let names = json!([{"name":"src","folder":true},{"name":"long.txt","folder":false},{"name":"picture","folder":false}]);
    assert_eq!(look("").await.1["data"]["entries"], names);
    let text = json!({"text":"hello","size":5,"cut":false});
    assert_eq!(look("src/a.txt").await.1["data"], text);
    let long = look("long.txt").await.1["data"].take();
    assert_eq!(
        (&long["size"], &long["cut"]),
        (&json!(400_000), &json!(true))
    );
    assert_eq!(long["text"].as_str().unwrap().chars().count(), 131_072);
    assert_eq!(look("picture").await.1["data"]["text"], json!(null));
    for outside in ["../secret.txt", "out", "/etc/hosts", ".git/config", "gone"] {
        assert_eq!(look(outside).await.0, 404, "{outside}");
    }
    let branch = format!("{base}/branch");
    let branch = phone.ask("GET", &branch, json!({})).await.1;
    assert_eq!(branch["data"], json!({"git":true,"branch":"main"}));

    let (status, copy) = phone.ask("POST", &format!("{base}/copy"), json!({})).await;
    assert_eq!(status, 200, "{copy}");
    let copied = Path::new(copy["directory"].as_str().unwrap());
    assert!(copied.join("src/a.txt").is_file());
    let apart = json!({"id":"ses_apart","location":copy});
    assert_eq!(phone.ask("POST", "/api/session", apart).await.0, 200);
    let shown = first().await;
    let all = shown["sessions"].as_array().unwrap().iter();
    let mut own = all.filter(|own| own["id"] == "ses_apart");
    assert_eq!(own.next().unwrap()["projectID"], json!(project));

    let own = "/api/experimental/phone/session/ses_apart";
    let guard = format!("{own}/guard");
    assert_eq!(phone.ask("POST", &guard, json!({})).await.0, 204);
    let kept = home.path().join("control/approvals/ses_apart.json");
    let kept: Value = serde_json::from_slice(&std::fs::read(kept).unwrap()).unwrap();
    assert_eq!(kept["mode"], "ask");
    let unknown = "/api/experimental/phone/session/ses_none/guard";
    assert_eq!(phone.ask("POST", unknown, json!({})).await.0, 404);

    let path = "/api/experimental/location/scratch";
    let place = phone.ask("POST", path, json!({})).await.1;
    let chat = json!({"id":"ses_chat","location":place});
    assert_eq!(phone.ask("POST", "/api/session", chat).await.0, 200);
    let moved = "/api/experimental/phone/session/ses_chat/project";
    let there = json!({"projectID":"nowhere"});
    assert_eq!(phone.ask("POST", moved, there).await.0, 404);
    let there = json!({"projectID":project});
    assert_eq!(phone.ask("POST", moved, there).await.0, 204);
    let shown = first().await;
    let mut all = shown["sessions"].as_array().unwrap().iter();
    let own = all.find(|own| own["id"] == "ses_chat").unwrap();
    assert_eq!(
        (&own["projectID"], &own["chat"]),
        (&json!(project), &json!(false))
    );
    let diff = "/api/session/ses_chat/diff?context=3";
    assert_eq!(phone.ask("GET", diff, json!({})).await.1["data"], json!([]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_is_known_until_it_is_removed() {
    let home = tempfile::tempdir().unwrap();
    let service = Service::open(home.path());
    let shown = service.shown().await;
    let mut phone = Phone::new(&shown);
    assert_eq!(phone.pair(&shown["code"]).await, 200);
    drop(service);

    let service = Service::open(home.path());
    assert_eq!(phone.ask("GET", "/api/project", json!({})).await.0, 200);
    // Someone who took the place of this computer on the network.
    let mut other = Phone::new(&shown);
    other.key = "A".repeat(43);
    assert!(other.line().await.is_err());

    let mut line = phone.line().await.unwrap();
    phone.say(&mut line, "GET", "/api/event", "").await;
    let mut start = [0; 12];
    line.read_exact(&mut start).await.unwrap();
    assert_eq!(&start, b"HTTP/1.1 200");
    let phones = service.ask("GET", "experimental/phone").await;
    assert_eq!(phones["data"][0]["name"], "Phone");
    let id = phones["data"][0]["id"].as_str().unwrap();
    let path = format!("experimental/phone/{id}");
    assert_eq!(service.ask("DELETE", &path).await, json!({}));
    let mut rest = Vec::new();
    let ended = tokio::time::timeout(Duration::from_secs(5), line.read_to_end(&mut rest)).await;
    assert!(ended.is_ok(), "what it followed goes on");
    let missing = service.ask("DELETE", &path).await;
    assert_eq!(missing["_tag"], "NotFoundError");
    assert_eq!(
        service.ask("GET", "experimental/phone").await["data"],
        json!([])
    );
    // It is told, though no phone is left.
    assert_eq!(phone.ask("GET", "/api/project", json!({})).await.0, 401);
    // A new phone does not bring the old one back.
    let mut new = Phone::new(&shown);
    let code = service.shown().await["code"].take();
    assert_eq!(new.pair(&code).await, 200);
    assert_eq!(phone.ask("GET", "/api/project", json!({})).await.0, 401);
    // The answer can be cut with the connections of the phone, but it is forgotten.
    let mut line = new.line().await.unwrap();
    new.say(&mut line, "POST", "/leave", "{}").await;
    let _ = line.read_to_end(&mut rest).await;
    assert_eq!(
        service.ask("GET", "experimental/phone").await["data"],
        json!([])
    );
    // Who says nothing does not hold the service up.
    let port = u16::try_from(shown["port"].as_u64().unwrap()).unwrap();
    let silent = tokio::net::TcpStream::connect(("127.0.0.1", port)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut service = service;
    drop(service.process.stdin.take());
    assert!(service.process.wait().unwrap().success());
    drop(silent);
}

type Wire<S> = tokio_tungstenite::WebSocketStream<S>;

/// Copies between a connection of the relay and another stream, until one ends.
async fn copy<S, T>(wire: Wire<S>, stream: T)
where
    S: AsyncRead + AsyncWrite + Unpin,
    T: AsyncRead + AsyncWrite + Unpin,
{
    let (mut send, mut receive) = wire.split();
    let (mut from, mut to) = tokio::io::split(stream);
    let out = async {
        let mut piece = [0; 4096];
        while let Ok(size @ 1..) = from.read(&mut piece).await {
            let own = Message::binary(piece[..size].to_vec());
            if send.send(own).await.is_err() {
                return;
            }
        }
    };
    let back = async {
        while let Some(Ok(own)) = receive.next().await {
            if to.write_all(&own.into_data()).await.is_err() {
                return;
            }
        }
    };
    tokio::select! { () = out => {}, () = back => {} }
}

/// Does what `packages/relay` does, for one computer. Counts the times it came.
async fn relay(came: Arc<AtomicUsize>, told: Arc<Mutex<Vec<Value>>>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let (home, _) = tokio::sync::broadcast::channel::<String>(8);
    let waiting: Arc<Mutex<HashMap<String, tokio::io::DuplexStream>>> = Arc::default();
    let room: Arc<Mutex<String>> = Arc::default();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (home, waiting, room) = (home.clone(), waiting.clone(), room.clone());
            let (came, told) = (came.clone(), told.clone());
            tokio::spawn(async move {
                let mut stream = stream;
                let mut start = [0; 10];
                while stream.peek(&mut start).await.unwrap() < start.len() {}
                if &start == b"POST /push" {
                    let mut text = String::new();
                    while !text.ends_with('}') {
                        let mut piece = [0; 1024];
                        let size = stream.read(&mut piece).await.unwrap();
                        text.push_str(std::str::from_utf8(&piece[..size]).unwrap());
                    }
                    let (head, body) = text.split_once("\r\n\r\n").unwrap();
                    assert!(head.contains("authorization: Bearer "));
                    told.lock()
                        .unwrap()
                        .push(serde_json::from_str(body).unwrap());
                    let answer =
                        b"HTTP/1.1 410 Gone\r\nconnection: close\r\ncontent-length: 0\r\n\r\n";
                    stream.write_all(answer).await.unwrap();
                    return;
                }
                let (mut path, mut secret) = (String::new(), String::new());
                let read = |asked: &Request, answer: Response| {
                    path = asked.uri().path().to_owned();
                    if let Some(own) = asked.headers().get("authorization") {
                        own.to_str()
                            .unwrap()
                            .trim_start_matches("Bearer ")
                            .clone_into(&mut secret);
                    }
                    Ok(answer)
                };
                let mut wire = accept_hdr_async(stream, read).await.unwrap();
                let own = URL_SAFE_NO_PAD.encode(Sha256::digest(&secret));
                if path == "/mac" {
                    *room.lock().unwrap() = own;
                    let mut calls = home.subscribe();
                    came.fetch_add(1, Ordering::SeqCst);
                    loop {
                        tokio::select! {
                            call = calls.recv() => {
                                let text = json!({"open":call.unwrap()}).to_string();
                                wire.send(Message::text(text)).await.unwrap();
                            }
                            said = wire.next() => if !matches!(said, Some(Ok(_))) { return },
                        }
                    }
                } else if let Some(link) = path.strip_prefix("/mac/") {
                    assert_eq!(*room.lock().unwrap(), own);
                    let far = waiting.lock().unwrap().remove(link).unwrap();
                    copy(wire, far).await;
                } else {
                    assert_eq!(path, format!("/phone/{}", room.lock().unwrap()));
                    let (near, far) = tokio::io::duplex(4096);
                    let link = format!("{:x}", next());
                    waiting.lock().unwrap().insert(link.clone(), far);
                    home.send(link).unwrap();
                    wire.send(Message::text("ready")).await.unwrap();
                    copy(wire, near).await;
                }
            });
        }
    });
    url
}

fn next() -> usize {
    static LAST: AtomicUsize = AtomicUsize::new(1);
    LAST.fetch_add(1, Ordering::SeqCst)
}

/// An address on the phone itself that leads to the relay, as the app opens.
async fn bridge(way: String) -> u64 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let way = way.clone();
            tokio::spawn(async move {
                let (mut wire, _) = tokio_tungstenite::connect_async(way).await.unwrap();
                assert_eq!(wire.next().await.unwrap().unwrap(), Message::text("ready"));
                copy(wire, stream).await;
            });
        }
    });
    port.into()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phone_comes_from_another_network() {
    let home = tempfile::tempdir().unwrap();
    let came = Arc::new(AtomicUsize::new(0));
    let told = Arc::new(Mutex::new(vec![]));
    let url = relay(came.clone(), told.clone()).await;
    let file = home.path().join("phones.json");
    let start = json!({"certificate":"","key":"","port":0,"relay":url});
    std::fs::write(&file, start.to_string()).unwrap();
    let service = Service::open(home.path());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(came.load(Ordering::SeqCst), 0, "no phone is expected");

    let shown = service.shown().await;
    let way = shown["relay"].as_str().unwrap();
    let kept = std::fs::read_to_string(&file).unwrap();
    let secret = serde_json::from_str::<Value>(&kept).unwrap()["secret"].clone();
    assert!(!shown.to_string().contains(secret.as_str().unwrap()));
    for _ in 0..300 {
        if came.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut phone = Phone::new(&shown);
    phone.port = bridge(way.to_owned()).await;
    assert_eq!(phone.pair(&shown["code"]).await, 200);
    let (status, first) = phone
        .ask("GET", "/api/experimental/phone/home", json!({}))
        .await;
    assert_eq!((status, first["data"]["relay"].as_str()), (200, Some(way)));
    assert_eq!(phone.ask("GET", "/api/config", json!({})).await.0, 403);
    // An agent asks, and nobody answers on the computer.
    let push = json!({"token":"ab".repeat(32),"sandbox":true,"language":"fr"});
    assert_eq!(phone.ask("PUT", "/push", push).await.0, 200);
    let bad = json!({"token":"../x","sandbox":true,"language":"fr"});
    assert_eq!(phone.ask("PUT", "/push", bad).await.0, 400);
    let made = json!({"id":"ses_far","location":{"directory":home.path().canonicalize().unwrap()}});
    let made = phone.ask("POST", "/api/session", made).await.1;
    let sid = made["data"]["id"].as_str().unwrap();
    service.question(sid).await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(told.lock().unwrap().len(), 0, "too early");
    tokio::time::sleep(Duration::from_secs(8)).await;
    let expected = json!([{"token":"ab".repeat(32),"sandbox":true,"language":"fr",
        "sentence":"question","session":sid}]);
    assert_eq!(json!(*told.lock().unwrap()), expected);
    // Apple does not know this phone any more.
    let kept = std::fs::read_to_string(&file).unwrap();
    assert!(!kept.contains(&"ab".repeat(32)));
    // Its lock screen follows the same conversation, which the relay cannot read.
    let live = json!({"session":sid,"token":"cd".repeat(40),"key":STANDARD.encode([7; 32]),"sandbox":true});
    assert_eq!(phone.ask("PUT", "/live", live).await.0, 200);
    let bad = json!({"session":sid,"token":"cd".repeat(40),"key":"short"});
    assert_eq!(phone.ask("PUT", "/live", bad).await.0, 400);
    for _ in 0..300 {
        if told.lock().unwrap().len() > 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let live = told.lock().unwrap()[1].clone();
    assert_eq!(live["live"], "update");
    assert_eq!(live["state"]["phase"], "question");
    let line = STANDARD.decode(live["state"]["line"].as_str().unwrap());
    assert!(line.unwrap().len() > 28);
    assert!(
        !live.to_string().contains(sid),
        "the relay learns which one"
    );
    let kept = std::fs::read_to_string(&file).unwrap();
    assert!(!kept.contains("cdcd"), "Apple does not know it any more");
    // The relay cannot pass for this computer.
    let mut other = Phone::new(&shown);
    (other.port, other.key) = (phone.port, "A".repeat(43));
    assert!(other.line().await.is_err());

    let listed = service.ask("GET", "experimental/phone").await;
    assert_eq!(listed["away"], true);
    let mut line = phone.line().await.unwrap();
    phone.say(&mut line, "GET", "/api/event", "").await;
    line.read_exact(&mut [0; 12]).await.unwrap();
    service.away(false).await;
    let mut rest = Vec::new();
    let ended = line.read_to_end(&mut rest);
    let ended = tokio::time::timeout(Duration::from_secs(5), ended).await;
    assert!(ended.is_ok(), "what it followed goes on");
    let shown = service.shown().await;
    assert_eq!(shown["relay"], json!(null));
    service.away(true).await;
    for _ in 0..300 {
        if came.load(Ordering::SeqCst) > 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(phone.ask("GET", "/api/project", json!({})).await.0, 200);
}
