//! Remote MCP servers: requests over HTTP with the user's token, and what their failures mean.
use super::{
    access::{Access, Denied},
    ask::Desk,
    client::{self, Client, End, Kind, Refused},
    oauth::{Challenge, at_home},
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, header};
use futures_util::stream::BoxStream;
use rmcp::{
    model::ClientJsonRpcMessage,
    service::{ClientLifecycleMode, RunningService},
    transport::{
        StreamableHttpClientTransport,
        streamable_http_client::{
            SseError, StreamableHttpClient, StreamableHttpClientTransportConfig,
            StreamableHttpError, StreamableHttpPostResponse, StreamableHttpResponseLimits,
        },
    },
};
use sse_stream::Sse;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, sleep, timeout},
};
use url::Url;

type Error = StreamableHttpError<reqwest::Error>;
type Headers = HashMap<HeaderName, HeaderValue>;

/// Ending a session is a courtesy: the server forgets it by itself.
const GOODBYE: Duration = Duration::from_secs(2);
/// Busy or restarting servers usually answer within a second.
const AGAIN: [Duration; 2] = [Duration::from_millis(250), Duration::from_secs(1)];

pub struct Site {
    pub name: String,
    pub url: Url,
    /// Whether to ask servers that wrap their tools in code to offer them plainly.
    pub plain: bool,
    pub headers: HeaderMap,
    pub protocol: client::Protocol,
    pub desk: Arc<Desk>,
    pub access: Option<Arc<Access>>,
}

/// How the last request failed.
#[derive(Clone)]
struct Trouble {
    status: Option<u16>,
    /// It may work in a moment.
    passing: bool,
    text: String,
}

#[derive(Clone)]
struct Web {
    http: reqwest::Client,
    access: Option<Arc<Access>>,
    trouble: Arc<Mutex<Option<Trouble>>>,
    /// Set once only a new sign-in helps.
    login: watch::Sender<bool>,
}

/// The server's answer to a missing or refused token, with what it says about signing in.
fn unauthorized(error: &Error) -> Option<Challenge> {
    match error {
        Error::AuthRequired(refusal) => Some(Challenge::read(&refusal.www_authenticate_header)),
        error if status(error) == Some(401) => Some(Challenge::default()),
        _ => None,
    }
}

fn status(error: &Error) -> Option<u16> {
    match error {
        Error::AuthRequired(_) => Some(401),
        Error::InsufficientScope(_) => Some(403),
        Error::HttpStatus(error) => Some(error.status),
        Error::Client(error) => error.status().map(|status| status.as_u16()),
        Error::UnexpectedServerResponse(text) => text.strip_prefix("HTTP ")?.get(..3)?.parse().ok(),
        _ => None,
    }
}

fn explain(error: &Error) -> String {
    let text = match error {
        // The outer text only says that a request was sent.
        Error::Client(inner) => {
            let mut cause: &dyn std::error::Error = inner;
            while let Some(deeper) = cause.source() {
                cause = deeper;
            }
            cause.to_string()
        }
        Error::InsufficientScope(refusal) => match refusal.get_required_scope() {
            Some(scope) => format!("The server requires more access: {scope}"),
            None => "The server requires more access".into(),
        },
        // A page is not an explanation.
        Error::UnexpectedServerResponse(text) => match text.split_once(": <") {
            Some((status, _)) if status.starts_with("HTTP ") => status.to_owned(),
            _ => text.trim_end_matches([':', ' ']).to_owned(),
        },
        error => error.to_string(),
    };
    text.trim().chars().take(1000).collect()
}

impl Web {
    async fn with_token<T, F: Future<Output = Result<T, Error>>>(
        &self,
        send: impl Fn(Option<String>) -> F,
    ) -> Result<T, Error> {
        let mut renewed = false;
        loop {
            let token = match &self.access {
                Some(access) => access.token().await,
                None => None,
            };
            let error = match send(token).await {
                Ok(reply) => {
                    self.note(None);
                    return Ok(reply);
                }
                // An address can hold a secret.
                Err(Error::Client(error)) => Error::Client(error.without_url()),
                Err(error) => error,
            };
            if let Some(challenge) = unauthorized(&error) {
                let denied = match &self.access {
                    Some(access) if !renewed => access.refused(challenge).await.err(),
                    _ => Some(Denied::Login),
                };
                match denied {
                    None => {
                        renewed = true;
                        continue;
                    }
                    Some(Denied::Login) => drop(self.login.send_replace(true)),
                    Some(Denied::Later(text)) => {
                        self.note(Some(Trouble {
                            status: None,
                            passing: true,
                            text: text.clone(),
                        }));
                        return Err(Error::UnexpectedServerResponse(text.into()));
                    }
                }
            }
            let status = status(&error);
            let passing = match status {
                Some(501) => false,
                Some(status) => matches!(status, 408 | 429) || status >= 500,
                None => matches!(error, Error::Client(_)),
            };
            // Not failures: the server has no stream of its own, or a new session follows.
            if !matches!(
                error,
                Error::ServerDoesNotSupportSse | Error::SessionExpired
            ) {
                self.note(Some(Trouble {
                    status,
                    passing,
                    text: explain(&error),
                }));
            }
            return Err(error);
        }
    }

    fn note(&self, trouble: Option<Trouble>) {
        *self.trouble.lock().unwrap_or_else(PoisonError::into_inner) = trouble;
    }

    fn trouble(&self) -> Option<Trouble> {
        let trouble = self.trouble.lock().unwrap_or_else(PoisonError::into_inner);
        trouble.clone()
    }
}

impl StreamableHttpClient for Web {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        token: Option<String>,
        headers: Headers,
    ) -> Result<StreamableHttpPostResponse, Error> {
        let limits = StreamableHttpResponseLimits::default();
        self.post_message_with_response_limits(uri, message, session, token, headers, limits)
            .await
    }

    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        _: Option<String>,
        headers: Headers,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, Error> {
        let reply = self
            .with_token(|token| {
                self.http.post_message_with_response_limits(
                    uri.clone(),
                    message.clone(),
                    session.clone(),
                    token,
                    headers.clone(),
                    limits,
                )
            })
            .await?;
        // What some servers say instead of 404 once they have restarted.
        if session.is_some()
            && let StreamableHttpPostResponse::Json(rmcp::model::JsonRpcMessage::Error(error), _) =
                &reply
            && ["Server not initialized", "No valid session ID provided"]
                .iter()
                .any(|text| error.error.message.contains(text))
        {
            return Err(Error::SessionExpired);
        }
        Ok(reply)
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        _: Option<String>,
        headers: Headers,
    ) -> Result<(), Error> {
        let token = match &self.access {
            Some(access) => access.token().await,
            None => None,
        };
        let work = self.http.delete_session(uri, session, token, headers);
        timeout(GOODBYE, work).await.unwrap_or(Ok(()))
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        _: Option<String>,
        headers: Headers,
    ) -> Result<BoxStream<'static, Result<Sse, SseError>>, Error> {
        self.with_token(|token| {
            self.http.get_stream(
                uri.clone(),
                session.clone(),
                last.clone(),
                token,
                headers.clone(),
            )
        })
        .await
    }
}

/// These refuse an address with anything added to it, or are not the kind that wraps its tools.
fn strict(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let local = match url.host() {
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        _ => host == "localhost",
    };
    let zoho = host.starts_with("zohomcp.") || host.contains(".zohomcp.");
    let named = [
        "mcp.dropbox.com",
        "agenttools.wolfram.com",
        "mcp.launchdarkly.com",
    ];
    local || zoho || host.ends_with(".googleapis.com") || named.contains(&host)
}

type Opened = (Client, mpsc::UnboundedReceiver<Kind>);

/// Why an attempt failed, with the server's own words when there are some.
struct Failed {
    trouble: Option<Trouble>,
    text: String,
}

pub async fn open(site: &Site, limit: Duration) -> Result<Opened, Refused> {
    let until = Instant::now() + limit;
    let mut headers = site.headers.clone();
    // Configured credentials come before an account's.
    let access = site
        .access
        .clone()
        .filter(|_| !headers.contains_key(header::AUTHORIZATION));
    // These belong to the protocol.
    for name in ["accept", "mcp-session-id", "last-event-id"] {
        headers.remove(name);
    }
    let http = reqwest::Client::builder()
        .default_headers(headers)
        .redirect(at_home())
        .build()
        .map_err(|_| Refused::Failed("HTTPS is unavailable".into()))?;
    let web = Web {
        http,
        access,
        trouble: Arc::default(),
        login: watch::Sender::new(false),
    };
    let asked = site.url.query_pairs().any(|(name, _)| name == "codemode");
    let mut url = site.url.clone();
    if site.plain && !asked && !strict(&url) {
        url.query_pairs_mut().append_pair("codemode", "false");
    }
    let mut waits = AGAIN.iter();
    loop {
        let failed = match negotiate(site, &web, &url, until).await {
            Ok(opened) => return Ok(opened),
            Err(failed) => failed,
        };
        let said = if *web.login.borrow() {
            return Err(Refused::Login(format!(
                "MCP server \"{}\" requires user authorization",
                site.name
            )));
        } else {
            failed.trouble
        };
        let status = said.as_ref().and_then(|trouble| trouble.status);
        if url != site.url && matches!(status, Some(400 | 404)) {
            url = site.url.clone();
            continue;
        }
        let passing = said.as_ref().is_some_and(|trouble| trouble.passing);
        if passing
            && let Some(wait) = waits.next()
            && Instant::now() + *wait < until
        {
            sleep(*wait).await;
            continue;
        }
        let text = said.map_or(failed.text, |trouble| trouble.text);
        return Err(match status {
            Some(403) => Refused::Login(text),
            Some(404 | 410) => Refused::Missing(text),
            _ if passing => Refused::Failed(text),
            _ => Refused::Answered(text),
        });
    }
}

async fn negotiate(site: &Site, web: &Web, url: &Url, until: Instant) -> Result<Opened, Failed> {
    let (mode, probes) = client::lifecycle(site.protocol);
    if !probes {
        return attempt(site, web, url, mode).await;
    }
    // Older servers may answer the question for the newer protocol with an error, or not at all.
    let half = until.saturating_duration_since(Instant::now()) / 2;
    match timeout(half, attempt(site, web, url, mode)).await {
        Ok(Ok(opened)) => return Ok(opened),
        Ok(Err(failed))
            if !failed
                .trouble
                .as_ref()
                .is_some_and(|trouble| trouble.status.is_some_and(|status| status >= 500)) =>
        {
            return Err(failed);
        }
        _ => {}
    }
    attempt(site, web, url, ClientLifecycleMode::Initialize).await
}

async fn attempt(
    site: &Site,
    web: &Web,
    url: &Url,
    mode: ClientLifecycleMode,
) -> Result<Opened, Failed> {
    web.note(None);
    let config = StreamableHttpClientTransportConfig::with_uri(url.as_str());
    let transport = StreamableHttpClientTransport::with_client(web.clone(), config);
    let failed = |text: String| Failed {
        trouble: web.trouble(),
        text: text.chars().take(1000).collect(),
    };
    let served = client::serve(transport, site.desk.clone(), mode).await;
    let (service, changed, changes) = served.map_err(failed)?;
    let (over, ended) = watch::channel(None);
    let client = client::adopt(&service, changed, ended, web.access.clone()).map_err(failed)?;
    tokio::spawn(watch_over(service, web.clone(), over));
    Ok((client, changes))
}

/// Until this side lets go of the server, or the server of the account.
async fn watch_over(
    service: RunningService<rmcp::RoleClient, client::Handler>,
    web: Web,
    over: watch::Sender<Option<End>>,
) {
    let cancel = service.cancellation_token();
    let waiting = service.waiting();
    tokio::pin!(waiting);
    let mut refused = web.login.subscribe();
    let login = tokio::select! {
        _ = &mut waiting => false,
        _ = refused.wait_for(|refused| *refused) => true,
    };
    if login {
        if let Some(access) = &web.access {
            access.close();
        }
        cancel.cancel();
        let _ = timeout(GOODBYE, waiting).await;
    }
    let reason = match web.trouble() {
        _ if login => "the server requires user authorization".into(),
        Some(trouble) => trouble.text,
        None => "the server ended it".into(),
    };
    over.send_replace(Some(End { reason, login }));
}

/// What a failed call tells the model.
pub fn describe(error: &rmcp::transport::DynamicTransportError) -> String {
    match error.error.downcast_ref::<Error>() {
        Some(error) => explain(error),
        None => error.error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hosted_servers_are_asked_for_plain_tools() {
        let strict = |url: &str| strict(&Url::parse(url).unwrap());
        for url in [
            "http://127.0.0.1:1/mcp",
            "http://localhost/mcp",
            "http://[::1]/mcp",
            "https://gmailmcp.googleapis.com/mcp",
            "https://a.zohomcp.eu/mcp",
            "https://mcp.dropbox.com/mcp",
        ] {
            assert!(strict(url), "{url}");
        }
        assert!(!strict("https://mcp.example.com/mcp"));
    }
}
