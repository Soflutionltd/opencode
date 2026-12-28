//! What a paired phone can reach, and how it knows this computer.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::rustls::{
    self,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, ServerName, UnixTime},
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

    async fn ask(&self, method: &str, path: &str) -> Value {
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let asked = http.request(method.parse().unwrap(), format!("{}/{path}", self.base));
        let answer = asked.basic_auth("opencode", Some(PASSWORD)).send().await;
        answer.unwrap().json().await.unwrap()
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
        ("DELETE", "/api/session/ses_1"),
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
}
