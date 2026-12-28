//! Lets the paired phones in when they are not on the network of this computer. It keeps one
//! connection to a relay, which says when a phone comes. Each phone then gets a connection of its
//! own, that carries the same TLS as on the network: the relay only sees what is encrypted for the
//! certificate of this computer, and cannot take its place (`packages/relay`).
use super::{Shared, phones};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::{sync::Weak, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{Instant, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest, http::HeaderValue},
};

type Wire = WebSocketStream<MaybeTlsStream<TcpStream>>;

const PATIENCE: Duration = Duration::from_secs(15);
/// The relay answers "pong" without waking what keeps the connection.
const BEAT: Duration = Duration::from_secs(30);
/// The longest wait before it tries again.
const LATER: Duration = Duration::from_secs(30);
const PIECE: usize = 64 * 1024;

#[derive(Clone)]
pub struct Way {
    pub url: String,
    /// Only this computer has it. The relay knows the place of a phone by its digest.
    pub secret: String,
}

impl Way {
    async fn open(&self, link: &str) -> Option<Wire> {
        let mut request = format!("{}/mac{link}", self.url)
            .into_client_request()
            .ok()?;
        let mut secret = HeaderValue::from_str(&format!("Bearer {}", self.secret)).ok()?;
        secret.set_sensitive(true);
        request.headers_mut().insert("authorization", secret);
        let opened = timeout(PATIENCE, connect_async(request)).await;
        opened.ok()?.ok().map(|(wire, _)| wire)
    }
}

pub async fn keep(host: Weak<super::Host>, way: Way) {
    let mut wait = Duration::from_secs(1);
    loop {
        if let Some(wire) = way.open("").await {
            let since = Instant::now();
            follow(&host, &way, wire).await;
            if since.elapsed() > LATER {
                wait = Duration::from_secs(1);
            }
        }
        if host.strong_count() == 0 {
            return;
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(LATER);
    }
}

async fn follow(host: &Weak<super::Host>, way: &Way, mut wire: Wire) {
    let mut beat = tokio::time::interval(BEAT);
    let mut heard = Instant::now();
    loop {
        let said = tokio::select! {
            said = wire.next() => said,
            _ = beat.tick() => {
                // A computer that slept, or changed network, finds out here.
                if heard.elapsed() > BEAT * 2 || wire.send(Message::text("ping")).await.is_err() {
                    return;
                }
                continue;
            }
        };
        let Some(Ok(said)) = said else { return };
        heard = Instant::now();
        let Message::Text(text) = said else { continue };
        let said = serde_json::from_str::<Value>(&text).unwrap_or_default();
        let Some(link) = said["open"].as_str() else {
            continue;
        };
        let known = |own: char| own.is_ascii_hexdigit() || own == '-';
        if !link.chars().all(known) {
            continue;
        }
        let (host, way, link) = (host.clone(), way.clone(), format!("/{link}"));
        tokio::spawn(async move {
            // The service may end while this opens.
            if let Some(wire) = way.open(&link).await
                && let Some(host) = host.upgrade()
            {
                carry(host, wire).await;
            }
        });
    }
}

/// Serves a phone over its connection to the relay.
async fn carry(host: Shared, wire: Wire) {
    let (near, far) = tokio::io::duplex(PIECE);
    let (mut send, mut receive) = wire.split();
    let (mut from, mut to) = tokio::io::split(far);
    let out = async {
        let mut piece = vec![0; PIECE];
        while let Ok(size @ 1..) = from.read(&mut piece).await {
            let own = Message::binary(piece[..size].to_vec());
            if send.send(own).await.is_err() {
                return;
            }
        }
        let _ = send.close().await;
    };
    let back = async {
        while let Some(Ok(said)) = receive.next().await {
            if let Message::Binary(bytes) = said
                && to.write_all(&bytes).await.is_err()
            {
                return;
            }
        }
    };
    // What was answered last still has to leave.
    let served = async { tokio::join!(phones::welcome(host, near), out) };
    tokio::select! { _ = served => {}, () = back => {} }
}
