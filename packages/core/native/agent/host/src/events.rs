use super::{Failure, Shared, invalid, unavailable};
use arccode_server::conversation::id;
use axum::{
    extract::{RawQuery, State},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    convert::Infallible,
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{broadcast, watch};

#[derive(Clone)]
pub struct Feed {
    pub directory: PathBuf,
    tx: broadcast::Sender<(&'static str, Arc<str>)>,
    pub stop: watch::Sender<bool>,
    pub replies: super::live::Replies,
}

impl Feed {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            tx: broadcast::channel(1024).0,
            stop: watch::channel(false).0,
            replies: Default::default(),
        }
    }

    pub fn scoped(&self, directory: PathBuf) -> Self {
        Self {
            directory,
            ..self.clone()
        }
    }

    pub fn events(&self) -> broadcast::Receiver<(&'static str, Arc<str>)> {
        self.tx.subscribe()
    }

    pub fn send(&self, kind: &'static str, body: &Value) {
        if self.tx.receiver_count() == 0 {
            return;
        }
        let Ok(key) = id("evt") else { return };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let envelope = json!({"id":key,"type":kind,"created":now,"location":{"directory":self.directory},"data":body});
        let _ = self.tx.send((kind, envelope.to_string().into()));
    }

    pub fn committed(
        &self,
        sid: &str,
        record: arccode_server::conversation::Recorded,
        body: Value,
    ) {
        if self.tx.receiver_count() == 0 {
            return;
        }
        // The main server's version of each event.
        let version = match record.kind {
            "session.instructions.updated" | "session.forked" | "session.deleted" => 2,
            _ => 1,
        };
        let frame = json!({"id":record.id,"created":record.created,"type":record.kind,
            "location":{"directory":self.directory},"durable":{"aggregateID":sid,"version":version,"seq":record.seq},"data":body});
        let _ = self.tx.send((record.kind, frame.to_string().into()));
    }

    pub fn status(&self, sid: &str, kind: &str) {
        self.send(
            "session.status",
            &json!({"sessionID":sid,"status":{"type":kind}}),
        );
    }
}

pub async fn subscribe(
    State(host): State<Shared>,
    RawQuery(query): RawQuery,
    device: Option<axum::Extension<super::phones::Device>>,
) -> Result<Response, Failure> {
    let mut types = HashSet::new();
    for (name, value) in
        url::form_urlencoded::parse(query.as_deref().unwrap_or_default().as_bytes())
    {
        if name != "types" || value.is_empty() || types.len() >= 256 {
            return Err(invalid());
        }
        types.insert(value.into_owned());
    }
    let connected=json!({"type":"server.connected","id":id("evt").map_err(|_|unavailable())?,"data":{"stream":id("stream").map_err(|_|unavailable())?}}).to_string();
    let state = (
        Some(connected),
        host.feed.tx.subscribe(),
        host.feed.stop.subscribe(),
        types,
        host,
        device,
    );
    let output = futures_util::stream::unfold(
        state,
        |(first, mut rx, mut stop, types, host, device)| async move {
            let payload = if let Some(frame) = first {
                frame
            } else {
                loop {
                    // A slow client must reconnect and refresh its snapshot after a gap.
                    let (kind, frame) = tokio::select! {
                        biased;
                        _=stop.wait_for(|done|*done)=>return None,
                        next=rx.recv()=>next.ok()?,
                    };
                    if types.is_empty() || types.contains(kind) {
                        if frame.contains("/passing/")
                            && let Some(opener) = &host.places.open
                        {
                            let event: Value = serde_json::from_str(&frame).ok()?;
                            let directory =
                                std::path::Path::new(event["location"]["directory"].as_str()?);
                            if directory.starts_with(opener.folders.join(super::passing::FOLDER)) {
                                let Some(axum::Extension(phone)) = &device else {
                                    continue;
                                };
                                if super::locked(&host.phones.temporary).get(directory)
                                    != Some(&phone.0)
                                {
                                    continue;
                                }
                            }
                        }
                        break frame.to_string();
                    }
                }
            };
            Some((
                Ok::<_, Infallible>(Event::default().data(payload)),
                (None, rx, stop, types, host, device),
            ))
        },
    );
    let mut response = Sse::new(output)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("heartbeat"),
        )
        .into_response();
    response.headers_mut().insert(
        "x-accel-buffering",
        axum::http::HeaderValue::from_static("no"),
    );
    response.headers_mut().insert(
        "cache-control",
        axum::http::HeaderValue::from_static("no-store, no-transform"),
    );
    Ok(response)
}
