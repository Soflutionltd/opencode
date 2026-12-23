//! A single cancellable grant, refresh, device-code poll or revocation.
//! Never forward a credential across redirects or replay a consumed grant.
use reqwest::{Client, Url, header::CONTENT_TYPE};
use std::time::Duration;
use tokio::sync::watch;

const MAX_REPLY: usize = 1024 * 1024;

#[derive(Default)]
pub struct Exchange {
    cancelled: watch::Sender<bool>,
}

pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Exchange {
    pub fn cancel(&self) {
        self.cancelled.send_replace(true);
    }

    pub async fn post(
        &self,
        endpoint: &str,
        agent: &str,
        content_type: &str,
        body: String,
    ) -> Result<Reply, &'static str> {
        let url = Url::parse(endpoint).map_err(|_| "Invalid authorization endpoint")?;
        if !allowed(&url) {
            return Err("Unexpected authorization endpoint");
        }
        let mut cancelled = self.cancelled.subscribe();
        tokio::select! {
            biased;
            _ = cancelled.wait_for(|done| *done) => Err("Authorization request cancelled"),
            response = send(url, agent, content_type, body) => response,
        }
    }
}

fn allowed(url: &Url) -> bool {
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return false;
    }
    // Local provider fixtures use an explicit loopback port.
    if url.scheme() == "http" && url.host_str() == Some("127.0.0.1") && url.port().is_some() {
        return true;
    }
    url.scheme() == "https"
        && url.host_str() == Some("auth.openai.com")
        && url.port().is_none()
        && url.query().is_none()
        && matches!(
            url.path(),
            "/oauth/token"
                | "/api/accounts/oauth/token"
                | "/api/accounts/oauth/revoke"
                | "/api/accounts/deviceauth/usercode"
                | "/api/accounts/deviceauth/token"
        )
}

async fn send(
    url: Url,
    agent: &str,
    content_type: &str,
    body: String,
) -> Result<Reply, &'static str> {
    let builder = Client::builder()
        .tls_backend_native()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(60))
        .user_agent(agent);
    let builder = if url.host_str() == Some("127.0.0.1") {
        builder.no_proxy()
    } else {
        builder
    };
    let mut response = builder
        .build()
        .map_err(|_| "Cannot initialize authorization client")?
        .post(url)
        .header(CONTENT_TYPE, content_type)
        .body(body)
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                "Authorization request timed out"
            } else {
                "Authorization connection failed"
            }
        })?;
    let status = response.status().as_u16();
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Incomplete authorization response")?
    {
        if chunk.len() > MAX_REPLY - body.len() {
            return Err("Authorization response too large");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Reply { status, body })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    #[test]
    fn restrict_destinations() {
        for endpoint in [
            "https://auth.openai.com/oauth/token",
            "https://auth.openai.com/api/accounts/oauth/token",
        ] {
            assert!(allowed(&Url::parse(endpoint).unwrap()));
        }
        for endpoint in [
            "http://auth.openai.com/oauth/token",
            "https://auth.openai.com.invalid/oauth/token",
            "https://auth.openai.com/other",
            "https://auth.openai.com:444/oauth/token",
            "https://user@auth.openai.com/oauth/token",
        ] {
            assert!(!allowed(&Url::parse(endpoint).unwrap()));
        }
    }

    #[tokio::test]
    async fn cancellation_stops_a_pending_reply() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/token", server.local_addr().unwrap());
        let exchange = Exchange::default();
        let wait = async {
            let (mut socket, _) = server.accept().await.unwrap();
            socket.read_u8().await.unwrap();
            exchange.cancel();
        };
        let request = exchange.post(&endpoint, "test", "application/json", "{}".into());
        let (_, reply) = tokio::join!(wait, request);
        assert!(matches!(reply, Err("Authorization request cancelled")));
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/token", server.local_addr().unwrap());
        let exchange = Exchange::default();
        let serve = async {
            let (mut socket, _) = server.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n{}") {
                request.push(socket.read_u8().await.unwrap());
            }
            socket.write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /next\r\nContent-Length: 0\r\n\r\n").await.unwrap();
        };
        let (_, reply) = tokio::join!(
            serve,
            exchange.post(&endpoint, "test", "application/json", "{}".into())
        );
        assert_eq!(reply.unwrap().status, 307);
    }
}
