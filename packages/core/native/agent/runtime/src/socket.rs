//! A single Responses connection. No redirects, reconnection or replay here.
//! The caller owns pooling, the handshake timeout and request-level recovery.
use futures_util::{SinkExt, StreamExt};
use std::{collections::HashMap, time::Duration};
use tokio::{
    net::TcpStream,
    sync::{Mutex, mpsc, watch},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        http::{HeaderName, HeaderValue},
        protocol::{CloseFrame, WebSocketConfig},
    },
};

type Wire = WebSocketStream<MaybeTlsStream<TcpStream>>;
pub enum Event {
    Text(String),
    Binary(Vec<u8>),
    Closed(u16, String),
}

struct Reader {
    wire: Option<Wire>,
    outbound: mpsc::Receiver<Message>,
}

pub struct Socket {
    writer: mpsc::Sender<Message>,
    reader: Mutex<Reader>,
    close: watch::Sender<Option<CloseFrame>>,
}

impl Default for Socket {
    fn default() -> Self {
        let (writer, outbound) = mpsc::channel(16);
        Self {
            writer,
            reader: Mutex::new(Reader {
                wire: None,
                outbound,
            }),
            close: watch::Sender::default(),
        }
    }
}

impl Socket {
    pub async fn connect(
        &self,
        url: String,
        headers: HashMap<String, String>,
    ) -> Result<(), &'static str> {
        let mut request = url
            .into_client_request()
            .map_err(|_| "Invalid WebSocket URL")?;
        let uri = request.uri();
        if !matches!(
            (uri.scheme_str(), uri.host(), uri.port_u16()),
            (
                Some("wss"),
                Some("chatgpt.com" | "api.openai.com"),
                None | Some(443)
            ) | (Some("ws"), Some("127.0.0.1"), Some(_))
        ) {
            return Err("Unexpected WebSocket destination");
        }
        for (name, value) in headers {
            let name =
                HeaderName::from_bytes(name.as_bytes()).map_err(|_| "Invalid WebSocket header")?;
            if request.headers().contains_key(&name) || name.as_str().starts_with("sec-websocket-")
            {
                return Err("Reserved WebSocket header");
            }
            request.headers_mut().insert(
                name,
                HeaderValue::from_str(&value).map_err(|_| "Invalid WebSocket header")?,
            );
        }
        let config = WebSocketConfig::default().max_message_size(Some(16 * 1024 * 1024));
        let mut closing = self.close.subscribe();
        let mut reader = self.reader.lock().await;
        tokio::select! {
            biased;
            _ = closing.wait_for(Option::is_some) => Err("Connection cancelled"),
            response = connect_async_with_config(request,Some(config),true) => {
                let (wire,_) = response.map_err(|_| "WebSocket handshake failed")?;
                reader.wire = Some(wire);
                Ok(())
            }
        }
    }

    pub fn send_text(&self, text: String) -> Result<(), &'static str> {
        self.writer
            .try_send(Message::text(text))
            .map_err(|_| "WebSocket send queue unavailable")
    }

    pub fn send_bytes(&self, bytes: &[u8]) -> Result<(), &'static str> {
        self.writer
            .try_send(Message::binary(bytes.to_vec()))
            .map_err(|_| "WebSocket send queue unavailable")
    }

    pub fn close(&self, code: u16, reason: String) {
        self.close.send_replace(Some(CloseFrame {
            code: code.into(),
            reason: reason.into(),
        }));
    }

    pub async fn read(&self) -> Result<Event, &'static str> {
        let mut reader = self.reader.lock().await;
        let Reader { wire, outbound } = &mut *reader;
        let stream = wire.as_mut().ok_or("WebSocket not open")?;
        let mut closing = self.close.subscribe();
        let event = tokio::select! {
            biased;
            requested = async {
                closing.wait_for(Option::is_some).await.ok().and_then(|frame| frame.clone())
            } => {
                let frame = requested.ok_or("Missing close frame")?;
                let _ = tokio::time::timeout(Duration::from_secs(1),stream.close(Some(frame.clone()))).await;
                Ok(Event::Closed(frame.code.into(),frame.reason.to_string()))
            }
            event = receive(stream,outbound) => event,
        };
        if matches!(event, Err(_) | Ok(Event::Closed(..))) {
            *wire = None;
        }
        event
    }
}

async fn receive(
    wire: &mut Wire,
    outbound: &mut mpsc::Receiver<Message>,
) -> Result<Event, &'static str> {
    loop {
        tokio::select! {
            Some(message) = outbound.recv() => {
                wire.send(message).await.map_err(|_|"WebSocket write failed")?;
            }
            incoming = wire.next() => match incoming {
                Some(Ok(Message::Text(text))) => return Ok(Event::Text(text.to_string())),
                Some(Ok(Message::Binary(bytes))) => return Ok(Event::Binary(bytes.to_vec())),
                Some(Ok(Message::Close(frame))) => {
                    let _ = tokio::time::timeout(Duration::from_secs(1),wire.flush()).await;
                    return Ok(match frame {
                        Some(frame)=> Event::Closed(frame.code.into(),frame.reason.to_string()),
                        None=> Event::Closed(1005,String::new()),
                    });
                }
                Some(Ok(Message::Ping(_))) => wire.flush().await.map_err(|_|"WebSocket pong failed")?,
                Some(Ok(_)) => (),
                Some(Err(_)) | None => return Err("WebSocket connection lost"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    #[tokio::test]
    async fn duplex_preserves_frame_types_and_close_reason() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("ws://{}/responses", listener.local_addr().unwrap());
        let serve = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut wire = accept_async(stream).await.unwrap();
            assert_eq!(wire.next().await.unwrap().unwrap(), Message::text("hello"));
            wire.send(Message::Ping(vec![1].into())).await.unwrap();
            assert_eq!(
                wire.next().await.unwrap().unwrap(),
                Message::Pong(vec![1].into())
            );
            wire.send(Message::text("été")).await.unwrap();
            assert_eq!(
                wire.next().await.unwrap().unwrap(),
                Message::binary(vec![42])
            );
            wire.send(Message::binary(vec![255])).await.unwrap();
            wire.close(Some(CloseFrame {
                code: 1000.into(),
                reason: "done".into(),
            }))
            .await
            .unwrap();
        };
        let consume = async {
            let socket = Socket::default();
            socket.connect(endpoint, HashMap::new()).await.unwrap();
            socket.send_text("hello".into()).unwrap();
            assert!(matches!(socket.read().await.unwrap(),Event::Text(text) if text=="été"));
            socket.send_bytes(&[42]).unwrap();
            assert!(matches!(socket.read().await.unwrap(),Event::Binary(bytes) if bytes==[255]));
            assert!(
                matches!(socket.read().await.unwrap(),Event::Closed(1000,reason) if reason=="done")
            );
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(serve, consume)
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn cancellation_interrupts_an_idle_reader() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let socket = Socket::default();
        let endpoint = format!("ws://{}/responses", listener.local_addr().unwrap());
        let serve = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut wire = accept_async(stream).await.unwrap();
            assert_eq!(wire.next().await.unwrap().unwrap(), Message::text("ready"));
            socket.close(1000, "".into());
            assert!(matches!(wire.next().await, Some(Ok(Message::Close(_)))));
        };
        let consume = async {
            socket.connect(endpoint, HashMap::new()).await.unwrap();
            socket.send_text("ready".into()).unwrap();
            assert!(matches!(
                socket.read().await.unwrap(),
                Event::Closed(1000, _)
            ));
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(serve, consume)
        })
        .await
        .unwrap();
    }
}
