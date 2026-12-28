//! The least of HTTP a fake service needs: one request per connection, answered with JSON or nothing.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

pub struct Request {
    pub method: String,
    pub path: String,
    pub authorization: String,
}

/// A status, and a body unless the answer has none.
pub type Answer = (u16, Option<serde_json::Value>);

async fn answer<F: Future<Output = Answer>>(
    stream: TcpStream,
    handler: &(impl Fn(Request) -> F + Sync),
) -> std::io::Result<()> {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    stream.read_line(&mut line).await?;
    let mut words = line.split(' ');
    let method = words.next().unwrap_or_default().to_owned();
    let target = words.next().unwrap_or_default();
    let path = target.split('?').next().unwrap_or_default().to_owned();
    let mut request = Request { method, path, authorization: String::new() };
    let mut length = 0;
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).await? == 0 || line.trim().is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else { continue };
        match name.to_ascii_lowercase().as_str() {
            "authorization" => request.authorization = value.trim().to_owned(),
            "content-length" => length = value.trim().parse().unwrap_or(0),
            _ => {}
        }
    }
    stream.read_exact(&mut vec![0; length]).await?;
    let (status, body) = handler(request).await;
    let body = body.map(|body| body.to_string()).unwrap_or_default();
    let head = format!(
        "HTTP/1.1 {status} Fake\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    // 204 and its like carry no length; clients accept a zero one.
    stream.write_all((head + &body).as_bytes()).await?;
    stream.shutdown().await
}

/// Answers every connection on its own, so that a held request does not hold the others.
pub async fn serve<F>(listener: TcpListener, handler: impl Fn(Request) -> F + Send + Sync + 'static)
where
    F: Future<Output = Answer> + Send + 'static,
{
    let handler = Arc::new(handler);
    while let Ok((stream, _)) = listener.accept().await {
        let handler = handler.clone();
        tokio::spawn(async move {
            // The client may leave before the answer: nobody is there to tell.
            let _ = answer(stream, &*handler).await;
        });
    }
}

/// Writes a registration in one step: a reader sees all of it or nothing.
pub fn register(file: &Path, version: &str, url: &str) {
    use std::os::unix::fs::PermissionsExt;
    let pid = std::process::id();
    let mut temporary = file.as_os_str().to_owned();
    temporary.push(".tmp");
    let info = serde_json::json!({ "id": format!("fake-{pid}"), "version": version, "url": url, "pid": pid, "password": "private" });
    std::fs::write(&temporary, info.to_string()).unwrap();
    std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::rename(&temporary, file).unwrap();
}
