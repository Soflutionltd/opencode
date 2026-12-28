//! `fake-server <registration> <log>`: a service that logs what it is asked. `fake-server standalone`: one that ends
//! with its input. An example target, so that Cargo builds it
//! with the tests and nothing ships it.

#[path = "../../../service/tests/fixture/http.rs"]
mod http;

use serde_json::json;
use std::io::Write;
use std::sync::Arc;
use tokio::signal::unix::{SignalKind, signal};

fn log(file: &str, line: &str) {
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(file).unwrap();
    // One write, so that lines of two services never mix.
    file.write_all(format!("{} {line}\n", std::process::id()).as_bytes()).unwrap();
}

/// Prints where it listens, and ends with its input.
async fn standalone() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    println!("{}", json!({ "url": url }));
    let info = json!({ "version": "test", "pid": std::process::id(), "urls": [url], "paths": { "tmp": "/tmp" } });
    tokio::spawn(http::serve(listener, move |request| {
        let answer = if request.path == "/api/info" { (200, Some(info.clone())) } else { (404, None) };
        std::future::ready(answer)
    }));
    let read = tokio::task::spawn_blocking(|| std::io::copy(&mut std::io::stdin(), &mut std::io::sink()));
    read.await.unwrap().unwrap();
}

#[tokio::main]
pub async fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.first().is_some_and(|mode| mode == "standalone") {
        return standalone().await;
    }
    let [registration, file] = args.as_slice() else { panic!("missing arguments") };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let given = std::env::var("FAKE_URLS").unwrap_or_default();
    let urls = given.split(',').filter(|url| !url.is_empty()).chain([url.as_str()]);
    let info = json!({
        "version": "fake", "pid": std::process::id(), "urls": urls.collect::<Vec<_>>(), "paths": { "tmp": "/tmp" },
    });

    let mut term = signal(SignalKind::terminate()).unwrap();
    let own = file.clone();
    tokio::spawn(async move {
        term.recv().await;
        log(&own, "SIGTERM");
        std::process::exit(0);
    });
    http::register(registration.as_ref(), "fake", &url);
    let known = Arc::new((file.clone(), info));
    http::serve(listener, move |request| {
        let known = known.clone();
        async move {
            let (file, info) = &*known;
            log(file, &format!("{} {}", request.method, request.path));
            match request.path.as_str() {
                "/api/info" => (200, Some(info.clone())),
                "/api/experimental/persistent-pty/shutdown" => (204, None),
                "/api/pair" => (200, Some(json!({ "code": "CODE7", "expires_in": 300 }))),
                "/api/config" => (200, Some(json!([]))),
                _ => (404, None),
            }
        }
    })
    .await;
}
