use arccode_agent_runtime::socket::{Event, Socket};
use arccode_agent_runtime::{auth::Exchange, files, frames::Frames};
use napi::bindgen_prelude::{AsyncTask, Buffer, Error, Result};
use napi::{Env, Task};
use napi_derive::napi;
use std::collections::HashMap;
use std::{io::ErrorKind, path::PathBuf};

#[napi]
#[derive(Default)]
pub struct GrantRequest {
    exchange: Exchange,
}

#[napi(object)]
pub struct GrantResponse {
    pub status: u16,
    pub body: Buffer,
}

#[napi]
impl GrantRequest {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    #[napi]
    pub fn cancel(&self) {
        self.exchange.cancel();
    }

    #[napi]
    pub async fn post(
        &self,
        url: String,
        agent: String,
        mime: String,
        body: String,
    ) -> Result<GrantResponse> {
        let reply = self
            .exchange
            .post(&url, &agent, &mime, body)
            .await
            .map_err(Error::from_reason)?;
        Ok(GrantResponse {
            status: reply.status,
            body: reply.body.into(),
        })
    }
}

#[napi]
#[derive(Default)]
pub struct MessageFrames {
    frames: Frames,
}

#[napi(object)]
pub struct FrameBatch {
    pub lines: Vec<Buffer>,
    pub oversized: bool,
}

#[napi]
impl MessageFrames {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    #[napi]
    pub fn push(&mut self, input: &[u8], limit: u32) -> FrameBatch {
        let (lines, oversized) = self.frames.push(input, limit as usize);
        #[cfg(debug_assertions)]
        if !lines.is_empty() {
            static RECEIVED: std::sync::Once = std::sync::Once::new();
            RECEIVED.call_once(|| {
                if std::env::var_os("ARCCODE_TRACE_TRANSPORT").is_some() {
                    eprintln!("ArcCode: native MCP frame received");
                }
            });
        }
        FrameBatch {
            lines: lines.into_iter().map(Buffer::from).collect(),
            oversized,
        }
    }
}

pub struct LocalRead {
    path: PathBuf,
    offset: u64,
    length: Option<u64>,
}

impl Task for LocalRead {
    type Output = Option<Vec<u8>>;
    type JsValue = Option<Buffer>;

    fn compute(&mut self) -> Result<Self::Output> {
        match files::read(&self.path, self.offset, self.length) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                Ok(None)
            }
            Err(error) => Err(Error::from_reason(error.to_string())),
        }
    }

    fn resolve(&mut self, _: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output.map(Buffer::from))
    }
}

#[napi]
pub fn read_local(path: String, offset: f64, length: Option<f64>) -> AsyncTask<LocalRead> {
    AsyncTask::new(LocalRead {
        path: path.into(),
        offset: offset as u64,
        length: length.map(|count| count as u64),
    })
}

#[napi]
#[derive(Default)]
pub struct ResponseSocket {
    socket: Socket,
}

#[napi(object)]
pub struct SocketEvent {
    pub text: String,
    pub binary: Option<Buffer>,
    pub code: Option<u16>,
}

#[napi]
impl ResponseSocket {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    #[napi]
    pub async fn connect(&self, url: String, headers: HashMap<String, String>) -> Result<()> {
        let connection = self.socket.connect(url, headers).await;
        #[cfg(debug_assertions)]
        if std::env::var_os("ARCCODE_TRACE_TRANSPORT").is_some() {
            eprintln!(
                "ArcCode: native socket {}",
                connection.as_ref().err().copied().unwrap_or("connected")
            );
        }
        connection.map_err(Error::from_reason)
    }

    #[napi]
    pub fn send_text(&self, text: String) -> Result<()> {
        self.socket.send_text(text).map_err(Error::from_reason)
    }

    #[napi]
    pub fn send_bytes(&self, bytes: &[u8]) -> Result<()> {
        self.socket.send_bytes(bytes).map_err(Error::from_reason)
    }

    #[napi]
    pub fn close(&self, code: u16, reason: String) {
        self.socket.close(code, reason);
    }

    #[napi]
    pub async fn read(&self) -> Result<SocketEvent> {
        let (text, binary, code) = match self.socket.read().await.map_err(Error::from_reason)? {
            Event::Text(text) => (text, None, None),
            Event::Binary(bytes) => (String::new(), Some(bytes.into()), None),
            Event::Closed(code, reason) => (reason, None, Some(code)),
        };
        #[cfg(debug_assertions)]
        if code.is_none() {
            static RECEIVED: std::sync::Once = std::sync::Once::new();
            RECEIVED.call_once(|| {
                if std::env::var_os("ARCCODE_TRACE_TRANSPORT").is_some() {
                    eprintln!("ArcCode: native Responses frame received");
                }
            });
        }
        Ok(SocketEvent { text, binary, code })
    }
}

#[napi]
#[derive(Default)]
pub struct ResponseStream {
    stream: arccode_agent_runtime::responses::Stream,
}

#[napi(object)]
pub struct ResponseHead {
    pub status: u16,
    pub headers: Vec<Vec<String>>,
}

#[napi]
impl ResponseStream {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    #[napi]
    pub fn cancel(&self) {
        self.stream.cancel();
    }

    #[napi]
    pub async fn post(
        &self,
        endpoint: String,
        headers: HashMap<String, String>,
        body: Buffer,
    ) -> Result<ResponseHead> {
        let head = self
            .stream
            .post(endpoint, headers, body.to_vec())
            .await
            .map_err(Error::from_reason)?;
        Ok(ResponseHead {
            status: head.status,
            headers: head.headers,
        })
    }

    #[napi]
    pub async fn chunk(&self) -> Result<Option<Buffer>> {
        let chunk = self.stream.chunk().await.map_err(Error::from_reason)?;
        #[cfg(debug_assertions)]
        if chunk.is_some() {
            static RECEIVED: std::sync::Once = std::sync::Once::new();
            RECEIVED.call_once(|| {
                if std::env::var_os("ARCCODE_TRACE_TRANSPORT").is_some() {
                    eprintln!("ArcCode: native HTTP chunk received");
                }
            });
        }
        Ok(chunk.map(Buffer::from))
    }
}
