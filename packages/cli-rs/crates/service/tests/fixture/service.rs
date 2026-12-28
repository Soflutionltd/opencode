//! `fake-service <registration> <mode> [milliseconds]`: a service that behaves, or fails, as `mode` says. An example
//! target, so that Cargo builds it with the tests and nothing ships it.

#[path = "http.rs"]
mod http;

use http::{Answer, Request};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::exit;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::sleep;

struct Fake {
    registration: String,
    mode: String,
    /// What a `controlled` service was told to do.
    told: String,
    version: &'static str,
    url: String,
    handoff: Value,
    requests: AtomicUsize,
}

fn beside(registration: &str, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{registration}{suffix}"))
}

impl Fake {
    fn file(&self, suffix: &str) -> PathBuf {
        beside(&self.registration, suffix)
    }

    fn note(&self, suffix: &str, text: &str) {
        fs::write(self.file(suffix), text).unwrap();
    }

    async fn answer(&self, request: Request) -> Answer {
        let mode = self.mode.as_str();
        if request.path == "/api/experimental/persistent-pty/handoff" {
            match mode {
                "handoff" | "slow-handoff" => {
                    // `opencode:private`
                    if request.method != "POST" || request.authorization != "Basic b3BlbmNvZGU6cHJpdmF0ZQ==" {
                        return (401, None);
                    }
                    // A handoff suspends running Code Mode scripts before answering, past the old 2-second request
                    // timeout.
                    if mode == "slow-handoff" {
                        sleep(Duration::from_millis(2_200)).await;
                    }
                    self.note(".prepared", &self.handoff.to_string());
                    return (200, Some(json!({ "handoff": self.handoff })));
                }
                _ => return (404, None),
            }
        }
        if request.path != "/api/info" {
            return (404, None);
        }
        let first = self.requests.fetch_add(1, Ordering::SeqCst) == 0;
        let info = json!({
            "version": self.version, "pid": std::process::id(), "urls": [self.url], "paths": { "tmp": "/tmp/opencode" },
        });
        match mode {
            "starting" => {
                self.note(".status-request", "");
                let ready = self.file(".release").exists();
                (if ready { 200 } else { 503 }, Some(info))
            }
            "modern" if first => {
                self.note(".first-request", "");
                while !self.file(".release").exists() {
                    sleep(Duration::from_millis(5)).await;
                }
                (503, None)
            }
            "failed-owner" => (500, Some(info)),
            _ if mode == "hanging" || self.told == "hang" => {
                append(&self.file(".requests"));
                std::future::pending().await
            }
            _ => (200, Some(info)),
        }
    }
}

/// Adds this process to a list.
fn append(file: &std::path::Path) {
    let mut file = fs::OpenOptions::new().create(true).append(true).open(file).unwrap();
    writeln!(file, "{}", std::process::id()).unwrap();
}

/// Prints where it listens, and ends with its input.
async fn standalone(record: &str) -> ! {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    fs::write(record, std::env::var("OPENCODE_PASSWORD").unwrap_or_default()).unwrap();
    println!("{}", json!({ "url": format!("http://{}/", listener.local_addr().unwrap()) }));
    let read = tokio::task::spawn_blocking(|| std::io::copy(&mut std::io::stdin(), &mut std::io::sink()));
    read.await.unwrap().unwrap();
    exit(0)
}

#[tokio::main]
pub async fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args == ["--version"] {
        // A binary that never tells its version.
        std::future::pending::<()>().await;
    }
    let [registration, mode, rest @ ..] = args.as_slice() else { panic!("missing arguments") };
    let wait = || Duration::from_millis(rest.first().map_or(1_500, |own| own.parse().unwrap()));
    let file = |suffix: &str| beside(registration, suffix);
    let mut told = String::new();
    match mode.as_str() {
        "standalone" => standalone(registration).await,
        "failed" => exit(1),
        "stderr-failed" => {
            eprintln!("{}\nactionable startup failure", "x".repeat(16_384));
            exit(1);
        }
        "environment" => {
            let read = |name: &str, none: &str| std::env::var(name).unwrap_or_else(|_| none.to_owned());
            fs::write(file(".environment"), read("OPENCODE_SERVICE_ENV_TEST", "")).unwrap();
            fs::write(file(".handoff"), read("OPENCODE_PTY_HANDOFF", "null")).unwrap();
        }
        "signal" => {
            rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::KILL).unwrap();
        }
        "controlled" => {
            append(&file(".starts"));
            let release = file(&format!(".release-{}", std::process::id()));
            while !release.exists() {
                sleep(Duration::from_millis(5)).await;
            }
            told = fs::read_to_string(&release).unwrap();
            if told == "fail" {
                eprintln!("actionable startup failure: storage initialization denied");
                exit(23);
            }
        }
        "delayed" | "delayed-failed" | "coordinated" | "coordinated-failed-loser" => {
            append(&file(".starts"));
            let owner = fs::OpenOptions::new().write(true).create_new(true).open(file(".owner"));
            if owner.is_err() {
                exit(i32::from(mode == "coordinated-failed-loser"));
            }
            if mode.starts_with("coordinated") {
                while fs::read_to_string(file(".starts")).unwrap().lines().count() < 2 {
                    sleep(Duration::from_millis(10)).await;
                }
            }
            if mode != "coordinated" {
                sleep(wait()).await;
            }
            if mode == "delayed-failed" {
                exit(1);
            }
        }
        _ => {}
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let version = match mode.as_str() {
        "old" | "handoff" | "slow-handoff" => "old",
        "incompatible" => "1.9.0",
        "compatible" | "delayed-compatible" => "2.1.0-next.1",
        _ => "test",
    };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let handoff = json!({
        "directory": file(".daemon"), "instanceID": format!("instance-{now}"), "ticket": format!("ticket-{now}"),
        "expiresAt": now + 30_000,
    });
    let fake = Arc::new(Fake {
        registration: registration.clone(),
        mode: mode.clone(),
        told,
        version,
        url: url.clone(),
        handoff,
        requests: AtomicUsize::new(0),
    });

    // Installed before publishing: a test may signal as soon as the registration appears.
    if fake.told != "hang" {
        let mut term = signal(SignalKind::terminate()).unwrap();
        let mut interrupt = signal(SignalKind::interrupt()).unwrap();
        let (fake, wait) = (fake.clone(), (mode == "lingering").then(wait));
        tokio::spawn(async move {
            let name = tokio::select! {
                _ = term.recv() => "SIGTERM",
                _ = interrupt.recv() => "SIGINT",
            };
            fake.note(".signal", name);
            // It unregisters but keeps running, and holds its port, until killed.
            if let Some(wait) = wait {
                fs::remove_file(&fake.registration).unwrap();
                fake.note(".unregistered", "");
                sleep(wait).await;
            }
            exit(0);
        });
    }
    http::register(registration.as_ref(), version, &url);
    http::serve(listener, move |request| {
        let fake = fake.clone();
        async move { fake.answer(request).await }
    })
    .await;
}
