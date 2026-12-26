//! The page of this computer a browser sign-in comes back to.
use axum::{
    Router,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{net::TcpListener, sync::oneshot};

pub fn random() -> Result<String, String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| "Random numbers are unavailable")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub async fn bind(port: u16) -> Result<TcpListener, std::io::Error> {
    TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await
}

pub enum Outcome {
    Account(Value),
    Failed(String),
    Expired,
}

pub fn judge(result: Result<Value, String>) -> Outcome {
    match result {
        Ok(value) => Outcome::Account(value),
        Err(reason) => Outcome::Failed(reason),
    }
}

#[derive(Clone)]
struct Site {
    path: Arc<str>,
    /// What the page says was connected.
    service: Arc<str>,
    callback: Callback,
}

pub struct Loopback {
    listener: TcpListener,
    site: Site,
    pub received: oneshot::Receiver<Received>,
}

impl Loopback {
    pub fn new(listener: TcpListener, path: &str, service: &str, state: &str) -> Self {
        let (send, received) = oneshot::channel();
        let callback = Callback {
            state: state.into(),
            send: Arc::new(Mutex::new(Some(send))),
        };
        Self {
            listener,
            site: Site {
                path: path.into(),
                service: service.into(),
                callback,
            },
            received,
        }
    }

    pub fn callback(&self) -> Callback {
        self.site.callback.clone()
    }

    /// Waits for the browser, trades what it brings for an account, gives that to `save` and shows
    /// the result in the browser.
    pub async fn run(
        self,
        limit: Duration,
        trade: impl AsyncFnOnce(Grant) -> Result<Value, String>,
        save: impl AsyncFnOnce(Outcome) -> Result<(), String>,
    ) {
        let received = self.received;
        let app = Router::new().fallback(redirected).with_state(self.site);
        let (done, stop) = oneshot::channel::<()>();
        let serving = std::future::IntoFuture::into_future(
            axum::serve(self.listener, app).with_graceful_shutdown(async move {
                let _ = stop.await;
            }),
        );
        let settle = async move {
            match tokio::time::timeout(limit, received).await {
                Ok(Ok(Received { answer, page })) => {
                    let value = match answer {
                        Ok(grant) => trade(grant).await,
                        Err(reason) => Err(reason),
                    };
                    let result = save(judge(value)).await;
                    if let Some(page) = page {
                        let _ = page.send(result);
                    }
                }
                Ok(Err(_)) => {
                    let _ = save(Outcome::Failed("Authorization failed".into())).await;
                }
                Err(_) => {
                    let _ = save(Outcome::Expired).await;
                }
            }
            let _ = done.send(());
            // Time for the page to reach the browser.
            tokio::time::sleep(Duration::from_secs(5)).await;
        };
        tokio::select! { _=serving=>{}, ()=settle=>{} }
    }
}

/// What the browser brought back, and where its page waits for the outcome.
pub struct Received {
    pub answer: Result<Grant, String>,
    page: Option<oneshot::Sender<Result<(), String>>>,
}

pub struct Grant {
    pub code: String,
    pub client: Option<String>,
    /// The server that says it issued the code.
    pub issuer: Option<String>,
    /// The address the browser was sent to.
    pub host: Option<String>,
}

/// Takes one redirect, from the browser or pasted by the user.
#[derive(Clone)]
pub struct Callback {
    state: Arc<str>,
    send: Arc<Mutex<Option<oneshot::Sender<Received>>>>,
}

impl Callback {
    /// A redirect of another sign-in is refused without ending this one.
    fn read(&self, query: &str) -> Result<Result<Grant, String>, &'static str> {
        let mut fields: HashMap<_, _> = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        if fields.remove("state").as_deref() != Some(&*self.state) {
            return Err("This URL belongs to a different sign-in");
        }
        let error = fields.remove("error");
        if let Some(error) = fields.remove("error_description").or(error) {
            return Ok(Err(error));
        }
        let code = fields.remove("code").filter(|code| !code.is_empty());
        Ok(Ok(Grant {
            code: code.ok_or("The URL does not contain an authorization code")?,
            client: fields.remove("client_id"),
            issuer: fields.remove("iss"),
            host: None,
        }))
    }

    fn deliver(&self, received: Received) -> bool {
        let sender = self
            .send
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        sender.is_some_and(|sender| sender.send(received).is_ok())
    }

    pub fn paste(&self, text: &str) -> Result<(), &'static str> {
        let url = url::Url::parse(text.trim())
            .map_err(|_| "Paste the full URL from the browser's address bar")?;
        let mut answer = self.read(url.query().unwrap_or_default())?;
        if let Ok(grant) = &mut answer {
            grant.host = Some(url[url::Position::BeforeHost..url::Position::AfterPort].to_owned());
        }
        self.deliver(Received { answer, page: None });
        Ok(())
    }
}

async fn redirected(State(site): State<Site>, request: Request) -> Response {
    if request.uri().path() != &*site.path || request.method() != Method::GET {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    }
    let page = |error: Option<&str>| page(&site.service, error);
    let mut answer = match site
        .callback
        .read(request.uri().query().unwrap_or_default())
    {
        Ok(answer) => answer,
        Err(reason) => return page(Some(reason)),
    };
    if let Ok(grant) = &mut answer {
        let host = request.headers().get(header::HOST);
        grant.host = host.and_then(|host| Some(host.to_str().ok()?.to_owned()));
    }
    let (page_sender, outcome) = oneshot::channel();
    if !site.callback.deliver(Received {
        answer,
        page: Some(page_sender),
    }) {
        return (StatusCode::CONFLICT, "Sign-in already received").into_response();
    }
    match outcome.await {
        Ok(Ok(())) => page(None),
        Ok(Err(reason)) => page(Some(&reason)),
        Err(_) => page(Some("The sign-in was cancelled")),
    }
}

fn page(service: &str, error: Option<&str>) -> Response {
    let (status, title, text) = match error {
        None => (
            StatusCode::OK,
            "Signed in",
            format!("ArcCode is now connected to {service}. You can close this window."),
        ),
        Some(reason) => (
            StatusCode::BAD_REQUEST,
            "Sign-in failed",
            format!("{reason}. Close this window and try again from ArcCode."),
        ),
    };
    let text = text
        .replace("..", ".")
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let body = format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>{title} · ArcCode</title>
<style>:root{{color-scheme:light dark}}body{{font:16px/1.5 system-ui;margin:0;min-height:100vh;display:grid;place-items:center;text-align:center}}main{{max-width:28rem;padding:2rem}}h1{{font-size:1.25rem;font-weight:600}}p{{opacity:.7}}</style>
<main role="status"><h1>{title}</h1><p>{text}</p></main></html>"#
    );
    let headers = [
        (
            "content-security-policy",
            "default-src 'none'; style-src 'unsafe-inline'",
        ),
        ("cache-control", "no-store"),
        ("referrer-policy", "no-referrer"),
    ];
    (status, headers, Html(body)).into_response()
}
