//! The requests of programs, each approved, as `packages/core/src/codemode/fetch.ts` makes them.
use crate::{
    Shared,
    access::{Wanted, access},
    builtin::{Halt, approve},
    edits::Effect,
    interactive::Call,
};
use base64::{Engine, prelude::BASE64_STANDARD};
use reqwest::{
    Client, Method, Url,
    header::{self, HeaderMap, HeaderName, HeaderValue},
    redirect,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    sync::LazyLock,
    time::{Duration, Instant},
};

const TIME: Duration = Duration::from_secs(30);
const REDIRECTS: usize = 20;
/// What a program can hold of one answer.
const BODY: usize = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Init {
    method: Option<String>,
    headers: Vec<(String, String)>,
    body: Option<String>,
    redirect: Option<String>,
}

impl Init {
    pub fn method(&self) -> String {
        self.method.as_deref().unwrap_or("GET").to_uppercase()
    }
}

/// What a request is shown as.
pub fn shown(url: &str, init: &Init) -> Value {
    json!({"method":init.method(),"url":url})
}

/// What "always" allows, the whole site of an address.
pub fn site(url: &str) -> Vec<String> {
    let lower = url.to_ascii_lowercase();
    let schemes = ["https://", "http://"].into_iter();
    let scheme = schemes
        .filter(|own| lower.starts_with(own))
        .map(str::len)
        .next();
    if let Some(size) = scheme {
        let rest = url.get(size..).unwrap_or_default();
        let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
        let name = rest.get(..end).unwrap_or_default();
        if !name.is_empty() && !name.contains(['@', '*']) && !name.contains(char::is_whitespace) {
            let origin = url.get(..size + end).unwrap_or(url);
            return vec![origin.into(), format!("{origin}/*")];
        }
    }
    if url.contains(['*', '?']) {
        return vec![];
    }
    vec![url.into()]
}

fn client() -> Result<&'static Client, String> {
    static CLIENT: LazyLock<Option<Client>> = LazyLock::new(|| {
        let client = Client::builder().redirect(redirect::Policy::none());
        client.build().ok()
    });
    CLIENT.as_ref().ok_or_else(|| "fetch is unavailable".into())
}

fn failed(error: &reqwest::Error) -> String {
    let mut reason = "fetch failed".to_owned();
    let mut next = std::error::Error::source(error);
    while let Some(own) = next {
        reason = format!("fetch failed: {own}");
        next = own.source();
    }
    if error.is_timeout() {
        reason = "The operation timed out.".into();
    }
    reason
}

/// What a browser sends after a redirect. Secrets stay with the site they were meant for.
fn follow(
    method: &mut Method,
    headers: &mut HeaderMap,
    body: &mut Vec<u8>,
    status: u16,
    away: bool,
) {
    let get = match status {
        303 => *method != Method::HEAD,
        301 | 302 => *method == Method::POST,
        _ => false,
    };
    if get {
        *method = Method::GET;
        body.clear();
        for name in [
            header::CONTENT_TYPE,
            header::CONTENT_LENGTH,
            header::CONTENT_ENCODING,
            header::CONTENT_LANGUAGE,
            header::CONTENT_LOCATION,
        ] {
            headers.remove(name);
        }
    }
    if away {
        for name in [
            header::AUTHORIZATION,
            header::COOKIE,
            header::PROXY_AUTHORIZATION,
        ] {
            headers.remove(name);
        }
    }
}

pub async fn fetch(
    host: &Shared,
    sid: &str,
    mid: &str,
    call: &Call,
    address: &str,
    init: &Init,
) -> Result<Value, String> {
    // Rules match the address as written, and what follows # is never sent.
    let url = address.split('#').next().unwrap_or(address);
    let mut target =
        Url::parse(url).map_err(|_| format!("fetch received an invalid URL: {url}"))?;
    let signed = |url: &Url| !url.username().is_empty() || url.password().is_some();
    match target.scheme() {
        "file" => return Err("fetch cannot be used for filesystem access.".into()),
        "opencode" => return Err("opencode:// URLs are off.".into()),
        "http" | "https" => {}
        other => return Err(format!("fetch cannot be used with {other}: URLs.")),
    }
    // `https://user@evil.com` would slip past a rule for `https://evil.com/*`.
    if signed(&target) {
        return Err("fetch cannot be used with credentials in the URL.".into());
    }
    let method = init.method();
    let mut method =
        Method::from_bytes(method.as_bytes()).map_err(|_| format!("Invalid method: {method}"))?;
    let mut headers = HeaderMap::new();
    for (name, value) in &init.headers {
        let wrong = || format!("Invalid header: {name}");
        let key = HeaderName::try_from(name).map_err(|_| wrong())?;
        headers.append(key, HeaderValue::try_from(value).map_err(|_| wrong())?);
    }
    let body = init.body.as_deref().unwrap_or_default();
    let mut body = BASE64_STANDARD
        .decode(body)
        .map_err(|_| "Invalid fetch body")?;
    if !body.is_empty() && matches!(method, Method::GET | Method::HEAD) {
        return Err(format!(
            "fetch() request with {method} method cannot have body."
        ));
    }
    let resources = [url.to_owned()];
    let wanted = Wanted {
        action: "webfetch",
        resources: &resources,
        save: &site(url),
        metadata: &shown(url, init),
    };
    approve(host, sid, mid, call, &wanted)
        .await
        .map_err(Halt::reason)?;
    let client = client()?;
    let until = Instant::now() + TIME;
    let mut redirects = 0;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        let request = client.request(method.clone(), target.clone()).timeout(left);
        let request = request.headers(headers.clone()).body(body.clone());
        let mut response = request.send().await.map_err(|error| failed(&error))?;
        let status = response.status();
        let next = response.headers().get(header::LOCATION).cloned();
        let moved = matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308);
        let next = next.filter(|_| moved && init.redirect.as_deref() != Some("manual"));
        let Some(next) = next else {
            let mut bytes = Vec::new();
            while let Some(part) = response.chunk().await.map_err(|error| failed(&error))? {
                if bytes.len() + part.len() > BODY {
                    return Err("The response is too large to read here.".into());
                }
                bytes.extend_from_slice(&part);
            }
            let headers = response.headers().iter();
            let headers = headers.map(|(name, value)| {
                [
                    name.to_string(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                ]
            });
            return Ok(json!({"url":target.as_str(),"status":status.as_u16(),
                "statusText":status.canonical_reason().unwrap_or_default(),"redirected":redirects > 0,
                "headers":headers.collect::<Vec<_>>(),"body":BASE64_STANDARD.encode(&bytes)}));
        };
        if init.redirect.as_deref() == Some("error") {
            return Err(format!(
                "fetch got a redirect from {target} with redirect: \"error\"."
            ));
        }
        if redirects >= REDIRECTS {
            return Err(format!("Too many redirects (more than {REDIRECTS})"));
        }
        redirects += 1;
        let next = next.to_str().ok().and_then(|own| target.join(own).ok());
        let mut next = next.ok_or("fetch received a redirect to an invalid URL")?;
        if !matches!(next.scheme(), "http" | "https") {
            let scheme = next.scheme();
            return Err(format!("fetch cannot follow a redirect to {scheme}: URLs."));
        }
        if signed(&next) {
            return Err("fetch cannot follow a redirect with credentials in the URL.".into());
        }
        next.set_fragment(None);
        // The rules hold for every address on the way.
        let access = access(host, sid)
            .await
            .map_err(|failure| super::reason(&failure))?;
        let effect = access.effect("webfetch", &[next.to_string()]);
        if matches!(effect, Err(_) | Ok(Effect::Deny)) {
            return Err(format!("A rule of this session blocks webfetch on {next}."));
        }
        let away = next.origin() != target.origin();
        follow(&mut method, &mut headers, &mut body, status.as_u16(), away);
        target = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn always_means_the_site() {
        let own = |url| site(url);
        assert_eq!(
            own("https://a.b:8/c?d"),
            ["https://a.b:8", "https://a.b:8/*"]
        );
        assert_eq!(own("HTTP://a.b"), ["HTTP://a.b", "HTTP://a.b/*"]);
        assert!(own("https://*.b/c").is_empty());
        assert_eq!(own("other:thing"), ["other:thing"]);
    }

    #[test]
    fn a_redirect_elsewhere_loses_secrets_and_a_posted_body() {
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("a"));
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("b"));
        let (mut method, mut body) = (Method::POST, vec![1]);
        follow(&mut method, &mut headers, &mut body, 307, false);
        assert_eq!((method.as_str(), headers.len(), body.len()), ("POST", 2, 1));
        follow(&mut method, &mut headers, &mut body, 302, true);
        assert_eq!((method.as_str(), headers.len(), body.len()), ("GET", 0, 0));
    }
}
