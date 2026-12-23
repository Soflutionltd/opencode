//! Pull one chunk at a time. Never replay a model request on transport failure.
use reqwest::{
    Client, Response, Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};
use tokio::sync::watch;

static CLIENT: LazyLock<Result<Client, &'static str>> = LazyLock::new(|| {
    Client::builder()
        .tls_backend_native()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| "Cannot create Responses client")
});

#[derive(Default)]
pub struct Stream {
    cancelled: watch::Sender<bool>,
    body: Mutex<Option<Response>>,
}

pub struct Head {
    pub status: u16,
    pub headers: Vec<Vec<String>>,
}

impl Stream {
    pub fn cancel(&self) {
        self.cancelled.send_replace(true);
        if let Ok(mut body) = self.body.lock() {
            *body = None;
        }
    }

    pub async fn post(
        &self,
        endpoint: String,
        headers: HashMap<String, String>,
        body: Vec<u8>,
    ) -> Result<Head, &'static str> {
        let url = Url::parse(&endpoint).map_err(|_| "Invalid Responses URL")?;
        if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
            return Err("Invalid Responses URL");
        }
        let local = matches!(
            (url.scheme(), url.host_str(), url.port(), url.path()),
            ("http", Some("127.0.0.1"), Some(_), "/v1/responses")
        );
        if !local
            && !matches!(
                (url.scheme(), url.host_str(), url.port(), url.path()),
                ("https", Some("api.openai.com"), None, "/v1/responses")
                    | (
                        "https",
                        Some("chatgpt.com"),
                        None,
                        "/backend-api/codex/responses"
                    )
            )
        {
            return Err("Unexpected Responses destination");
        }
        let mut fields = HeaderMap::new();
        for (name, value) in headers {
            let name =
                HeaderName::from_bytes(name.as_bytes()).map_err(|_| "Invalid Responses header")?;
            if matches!(
                name.as_str(),
                "host" | "content-length" | "transfer-encoding" | "accept-encoding"
            ) {
                continue;
            }
            fields.insert(
                name,
                HeaderValue::from_str(&value).map_err(|_| "Invalid Responses header")?,
            );
        }
        let client = if local {
            Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .build()
                .map_err(|_| "Cannot create local client")?
        } else {
            CLIENT.clone()?
        };
        let request = client
            .post(url)
            .headers(fields)
            .header("accept-encoding", "identity")
            .body(body);
        let mut cancel = self.cancelled.subscribe();
        let response = tokio::select! {
            biased;
            _ = cancel.wait_for(|done| *done) => return Err("Responses request cancelled"),
            response = request.send() => response.map_err(network_error)?,
        };
        let headers = response
            .headers()
            .iter()
            .map(|(name, value)| {
                vec![
                    name.to_string(),
                    value.as_bytes().iter().copied().map(char::from).collect(),
                ]
            })
            .collect();
        let head = Head {
            status: response.status().as_u16(),
            headers,
        };
        self.store(response)?;
        Ok(head)
    }

    fn store(&self, response: Response) -> Result<(), &'static str> {
        let mut body = self
            .body
            .lock()
            .map_err(|_| "Responses stream unavailable")?;
        if *self.cancelled.borrow() {
            return Err("Responses request cancelled");
        }
        *body = Some(response);
        Ok(())
    }

    pub async fn chunk(&self) -> Result<Option<Vec<u8>>, &'static str> {
        let mut cancel = self.cancelled.subscribe();
        let Some(mut response) = self
            .body
            .lock()
            .map_err(|_| "Responses stream unavailable")?
            .take()
        else {
            return Ok(None);
        };
        let chunk = tokio::select! {
            biased;
            _ = cancel.wait_for(|done| *done) => return Err("Responses request cancelled"),
            chunk = response.chunk() => chunk.map_err(network_error)?,
        };
        if let Some(bytes) = chunk {
            self.store(response)?;
            return Ok(Some(bytes.to_vec()));
        }
        Ok(None)
    }
}

fn network_error(error: reqwest::Error) -> &'static str {
    // Only classify failures before connection as unsent. Never expose the URL.
    let mut code = None;
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        let message = cause.to_string().to_ascii_lowercase();
        if message.contains("certificate") {
            return "certificate verify failed";
        }
        if error.is_connect() {
            if let Some(io) = cause.downcast_ref::<std::io::Error>() {
                use std::io::ErrorKind;
                code = match io.kind() {
                    ErrorKind::ConnectionRefused => Some("ECONNREFUSED"),
                    ErrorKind::NetworkUnreachable => Some("ENETUNREACH"),
                    ErrorKind::HostUnreachable => Some("EHOSTUNREACH"),
                    ErrorKind::NetworkDown => Some("ENETDOWN"),
                    _ => code,
                };
            }
            if message.contains("temporary failure in name resolution") {
                code = Some("EAI_AGAIN");
            } else if message.contains("failed to lookup address") || message.contains("dns error")
            {
                code.get_or_insert("ENOTFOUND");
            }
        }
        source = cause.source();
    }
    if let Some(code) = code {
        code
    } else if error.is_timeout() {
        "Responses connection timed out"
    } else if error.is_connect() {
        "Responses connection failed"
    } else {
        "Responses stream interrupted"
    }
}
