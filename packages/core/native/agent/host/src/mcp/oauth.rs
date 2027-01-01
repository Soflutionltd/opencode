//! Signing in to a remote MCP server: finding who issues its tokens, the browser sign-in and renewals.
//! Behaves as `packages/core/src/mcp/oauth.ts` does.
use crate::{
    chatgpt::now,
    loopback::{Callback, Grant, Loopback, Outcome, bind, random},
};
use axum::http::{HeaderMap, header};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use rmcp::model::ProtocolVersion;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use url::Url;

/// A description of this client that some servers accept in place of a registration.
const DOCUMENT: &str = "https://opencode.ai/oauth/opencode/client.json";
const LIMIT: Duration = Duration::from_secs(30);
const PROBE: Duration = Duration::from_secs(5);
const MAX_REPLY: usize = 1024 * 1024;
const REDIRECTS: usize = 5;

/// An empty value counts as missing, as a variable that is not set leaves one.
#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Settings {
    client_id: String,
    client_secret: String,
    scope: String,
    callback_port: Option<u16>,
    redirect_uri: String,
    auth_server_metadata_url: String,
}

/// A remote server as its accounts know it.
pub struct Target {
    pub name: String,
    /// Under which its accounts are saved. The same address under two names has separate accounts.
    pub integration: String,
    /// As configured, before parsing.
    address: String,
    pub url: Url,
    pub headers: HeaderMap,
    settings: Settings,
}

fn given(text: &str) -> Option<&str> {
    Some(text).filter(|text| !text.is_empty())
}

fn text<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value[name].as_str().and_then(given)
}

fn lists(value: &Value, wanted: &str) -> bool {
    let items = value.as_array();
    items.is_some_and(|items| items.iter().any(|item| item == wanted))
}

/// The same issuer, whether or not its address ends with a slash.
fn same(a: &str, b: &str) -> bool {
    a.strip_suffix('/').unwrap_or(a) == b.strip_suffix('/').unwrap_or(b)
}

/// Entra's shared addresses name themselves with a placeholder where the tenant would be.
fn template(expected: &str, received: &str) -> bool {
    let Ok(url) = Url::parse(expected) else {
        return false;
    };
    let plain = url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    let mut parts = url.path().split('/').collect::<Vec<_>>();
    if !plain || parts.get(1).is_none_or(|tenant| tenant.is_empty()) {
        return false;
    }
    parts[1] = "{tenantid}";
    received == format!("{}{}", url.origin().ascii_serialization(), parts.join("/"))
}

/// What a refusal says about where to sign in.
#[derive(Default, Clone)]
pub struct Challenge {
    metadata: Option<Url>,
    scope: Option<String>,
}

impl Challenge {
    pub fn read(header: &str) -> Self {
        let scheme = header.split(' ').next().unwrap_or_default();
        if !["bearer", "dpop"].contains(&scheme.to_ascii_lowercase().as_str()) {
            return Self::default();
        }
        let field = |name: &str| {
            let start = format!("{name}=");
            let at = header.match_indices(&start).find(|(at, _)| {
                // Not the end of a longer name.
                header[..*at].ends_with([' ', ',', '\t'])
            })?;
            let rest = &header[at.0 + start.len()..];
            let value = match rest.strip_prefix('"') {
                Some(quoted) => quoted.split('"').next(),
                None => rest.split([',', ' ']).next(),
            };
            value.and_then(given)
        };
        Self {
            metadata: field("resource_metadata").and_then(|url| Url::parse(url).ok()),
            scope: field("scope").map(str::to_owned),
        }
    }
}

/// Who issues the tokens of a server.
struct Found {
    server: String,
    /// What it says about itself, or `null` when it says nothing.
    about: Value,
    resource: Option<String>,
    scopes: Option<String>,
}

impl Found {
    fn issuer(&self) -> &str {
        text(&self.about, "issuer").unwrap_or(&self.server)
    }

    fn endpoint(&self, name: &str, usual: &str) -> Result<Url, String> {
        let wrong = |_| format!("The authorization server has an invalid {name}");
        match text(&self.about, name) {
            Some(url) => Url::parse(url).map_err(wrong),
            None => Url::parse(&self.server)
                .and_then(|server| server.join(usual))
                .map_err(wrong),
        }
    }
}

/// Why no token came back.
pub struct Denial {
    /// The authorization server's own code, when it gave one.
    code: Option<String>,
    message: String,
}

impl From<String> for Denial {
    fn from(message: String) -> Self {
        Self {
            code: None,
            message,
        }
    }
}

impl From<Denial> for String {
    fn from(denial: Denial) -> Self {
        denial.message
    }
}

struct Requests<'a> {
    target: &'a Target,
    http: reqwest::Client,
}

/// Follows a server only to itself: what is sent to it is not for others.
pub fn at_home() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let first = attempt.previous().first();
        let home = first.is_some_and(|first| first.origin() == attempt.url().origin());
        if !home {
            attempt.stop()
        } else if attempt.previous().len() > REDIRECTS {
            attempt.error("too many redirects")
        } else {
            attempt.follow()
        }
    })
}

impl<'a> Requests<'a> {
    fn new(target: &'a Target) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .redirect(at_home())
            .timeout(LIMIT)
            .build()
            .map_err(|_| "HTTPS is unavailable")?;
        Ok(Self { target, http })
    }

    /// A gateway in front of the server may want its configured headers. Nobody else gets them.
    fn headers(&self, url: &Url) -> HeaderMap {
        if url.origin() == self.target.url.origin() {
            return self.target.headers.clone();
        }
        HeaderMap::new()
    }

    async fn send(
        &self,
        request: reqwest::RequestBuilder,
        url: &Url,
    ) -> Result<(u16, Value), String> {
        let host = url.host_str().unwrap_or_default();
        let lost = |error: reqwest::Error| {
            let how = if error.is_timeout() {
                "did not answer in time"
            } else {
                "could not be reached"
            };
            format!("{host} {how}")
        };
        let mut reply = request.send().await.map_err(lost)?;
        let status = reply.status().as_u16();
        let mut body = Vec::new();
        while let Some(chunk) = reply.chunk().await.map_err(lost)? {
            if body.len() + chunk.len() > MAX_REPLY {
                return Err(format!("{host} sent too much"));
            }
            body.extend_from_slice(&chunk);
        }
        Ok((status, serde_json::from_slice(&body).unwrap_or_default()))
    }

    async fn get(&self, url: &Url) -> Result<(u16, Value), String> {
        let request = self
            .http
            .get(url.clone())
            .headers(self.headers(url))
            .header("mcp-protocol-version", version())
            .header(header::ACCEPT, "application/json");
        self.send(request, url).await
    }

    /// What the server says about its tokens. Many say nothing.
    async fn resource(&self, challenge: &Challenge) -> Result<Value, String> {
        let own = &self.target.url;
        let place = |path: &str| {
            let mut url = own.clone();
            url.set_path(&format!("/.well-known/oauth-protected-resource{path}"));
            url.set_query(None);
            url.set_fragment(None);
            url
        };
        let path = own.path().trim_end_matches('/');
        let places = match &challenge.metadata {
            Some(url) => vec![url.clone()],
            None if path.is_empty() => vec![place("")],
            None => vec![place(path), place("")],
        };
        for url in places {
            let (status, about) = self.get(&url).await?;
            if (200..300).contains(&status) && about["resource"].is_string() {
                return Ok(about);
            }
            if status >= 500 && status != 502 {
                break;
            }
        }
        Ok(Value::Null)
    }

    /// What an authorization server says about itself, under any of the usual addresses.
    async fn describe(&self, server: &str) -> Result<Value, String> {
        let url = Url::parse(server).map_err(|_| "Invalid authorization server address")?;
        let path = url.path().trim_end_matches('/');
        let mut places = vec![
            format!("/.well-known/oauth-authorization-server{path}"),
            format!("/.well-known/openid-configuration{path}"),
        ];
        if !path.is_empty() {
            places.push(format!("{path}/.well-known/openid-configuration"));
        }
        for place in places {
            let place = url.join(&place).map_err(|_| "Invalid address")?;
            let (status, about) = self.get(&place).await?;
            if status >= 500 && status != 502 {
                return Err(format!(
                    "HTTP {status} trying to load OAuth metadata from {}",
                    place.host_str().unwrap_or_default()
                ));
            }
            // Some sites answer every address with a page.
            let Some(issuer) = text(&about, "issuer").filter(|_| (200..300).contains(&status))
            else {
                continue;
            };
            if !same(server, issuer) && !template(server, issuer) {
                return Err(format!(
                    "The authorization server {server} calls itself {issuer}"
                ));
            }
            return Ok(about);
        }
        Ok(Value::Null)
    }

    /// A configured description stands in for what the server would say.
    async fn configured(&self) -> Result<Option<Found>, String> {
        let Some(address) = given(&self.target.settings.auth_server_metadata_url) else {
            return Ok(None);
        };
        let url = Url::parse(address).map_err(|_| "Invalid auth_server_metadata_url")?;
        let (status, about) = self.get(&url).await?;
        if !(200..300).contains(&status) {
            return Err(format!(
                "HTTP {status} trying to load OAuth authorization server metadata"
            ));
        }
        let issuer = text(&about, "issuer").ok_or("Invalid OAuth authorization server metadata")?;
        Ok(Some(Found {
            server: issuer.to_owned(),
            about,
            resource: None,
            scopes: None,
        }))
    }

    async fn discover(&self, challenge: &Challenge) -> Result<Found, String> {
        if let Some(found) = self.configured().await? {
            return Ok(found);
        }
        let own = self.resource(challenge).await?;
        let server = match own["authorization_servers"][0].as_str() {
            Some(server) => server.to_owned(),
            None => format!("{}/", self.target.url.origin().ascii_serialization()),
        };
        let scopes = own["scopes_supported"].as_array().map(|scopes| {
            let scopes = scopes.iter().filter_map(Value::as_str);
            scopes.collect::<Vec<_>>().join(" ")
        });
        Ok(Found {
            about: self.describe(&server).await?,
            server,
            resource: text(&own, "resource").map(str::to_owned),
            scopes: scopes.filter(|scopes| !scopes.is_empty()),
        })
    }

    /// Asks for tokens, identifying the client the way both sides know.
    async fn tokens(
        &self,
        found: &Found,
        client: &Value,
        mut form: Vec<(&str, &str)>,
    ) -> Result<Value, Denial> {
        let url = found.endpoint("token_endpoint", "/token")?;
        let local = match url.host() {
            Some(url::Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
            Some(url::Host::Ipv4(address)) => address.is_loopback(),
            Some(url::Host::Ipv6(address)) => address.is_loopback(),
            None => false,
        };
        if url.scheme() != "https" && !(url.scheme() == "http" && local) {
            return Err(Denial::from(
                "The authorization server takes tokens without encryption".to_owned(),
            ));
        }
        let id = text(client, "client_id").unwrap_or_default();
        let secret = client["client_secret"].as_str();
        let accepted = &found.about["token_endpoint_auth_methods_supported"];
        let open = accepted.as_array().is_none_or(Vec::is_empty);
        let known = ["client_secret_basic", "client_secret_post", "none"];
        let registered = text(client, "token_endpoint_auth_method")
            .filter(|method| known.contains(method) && (open || lists(accepted, method)));
        let method = registered.unwrap_or(match secret {
            Some(_) if open || lists(accepted, known[0]) => known[0],
            Some(_) if lists(accepted, known[1]) || !lists(accepted, known[2]) => known[1],
            _ => known[2],
        });
        let mut request = self
            .http
            .post(url.clone())
            .headers(self.headers(&url))
            .header(header::ACCEPT, "application/json")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if method == known[0] {
            let pair = STANDARD.encode(format!("{id}:{}", secret.unwrap_or_default()));
            request = request.header(header::AUTHORIZATION, format!("Basic {pair}"));
        } else {
            form.push(("client_id", id));
            if let Some(secret) = secret.filter(|_| method == known[1]) {
                form.push(("client_secret", secret));
            }
        }
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let (status, reply) = self.send(request.body(body), &url).await?;
        if status == 429 || status >= 500 {
            return Err(format!("HTTP {status}").into());
        }
        if (200..300).contains(&status) && text(&reply, "access_token").is_some() {
            return Ok(reply);
        }
        // Some servers name the error `code`.
        let code = text(&reply, "error").or_else(|| text(&reply, "code"));
        let why = text(&reply, "error_description").or_else(|| text(&reply, "description"));
        Err(Denial {
            message: match (code, why) {
                (Some(code), Some(why)) => format!("{code}: {why}"),
                (Some(code), None) => code.to_owned(),
                _ => format!("HTTP {status} without a token"),
            },
            code: code.map(str::to_owned),
        })
    }

    /// Asks the server without a token, for the refusal that says where to sign in.
    async fn challenge(&self) -> Challenge {
        let url = &self.target.url;
        let hello = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
            "protocolVersion":version(),"capabilities":{},"clientInfo":{"name":"opencode","version":env!("CARGO_PKG_VERSION")}}});
        let request = self
            .http
            .post(url.clone())
            .headers(self.headers(url))
            .timeout(PROBE)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .body(hello.to_string());
        let Ok(reply) = request.send().await else {
            return Challenge::default();
        };
        let header = reply.headers().get(header::WWW_AUTHENTICATE);
        let header = header.and_then(|header| header.to_str().ok());
        header.map(Challenge::read).unwrap_or_default()
    }

    async fn register(
        &self,
        found: &Found,
        redirects: &[String],
        scope: Option<&str>,
    ) -> Result<Value, String> {
        let known = found.about.is_null() || text(&found.about, "registration_endpoint").is_some();
        if !known {
            return Err("This server does not register new clients. Set \"oauth.client_id\" in its configuration.".into());
        }
        let url = found.endpoint("registration_endpoint", "/register")?;
        let mut about = json!({"redirect_uris":redirects,"client_name":"opencode","client_uri":"https://opencode.ai",
            "logo_uri":"https://opencode.ai/web-app-manifest-512x512.png","grant_types":["authorization_code","refresh_token"],
            "response_types":["code"],"token_endpoint_auth_method":"none","application_type":"native"});
        if let Some(scope) = scope {
            about["scope"] = json!(scope);
        }
        if !redirects.iter().any(|url| url.starts_with("http://")) {
            about["application_type"] = json!("web");
        }
        let request = self
            .http
            .post(url.clone())
            .headers(self.headers(&url))
            .header(header::CONTENT_TYPE, "application/json")
            .body(about.to_string());
        let (status, mut client) = self.send(request, &url).await?;
        if !(200..300).contains(&status) || text(&client, "client_id").is_none() {
            let why = text(&client, "error_description").or_else(|| text(&client, "error"));
            let why = why.map_or(String::new(), |why| format!(": {why}"));
            return Err(format!("The server refused to register ArcCode{why}"));
        }
        client["issuer"] = json!(found.issuer());
        Ok(client)
    }
}

fn version() -> &'static str {
    ProtocolVersion::LATEST_WITH_INITIALIZE.as_str()
}

/// Whose account it is, when the server says so. Only shown, so nothing relies on it.
fn address(tokens: &Value) -> Option<String> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let body = text(tokens, "id_token")?.split('.').nth(1)?;
    let body = URL_SAFE_NO_PAD.decode(body.trim_end_matches('=')).ok()?;
    let claims = serde_json::from_slice::<Value>(&body).ok()?;
    let email = text(&claims, "email").filter(|own| own.len() <= 254 && own.contains('@'));
    email.map(str::to_owned)
}

impl Target {
    pub fn new(
        name: &str,
        address: &str,
        headers: HeaderMap,
        settings: Settings,
    ) -> Result<Self, String> {
        let url = Url::parse(address)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
            .ok_or("Invalid MCP server URL")?;
        for (field, value) in [
            ("redirect_uri", &settings.redirect_uri),
            (
                "auth_server_metadata_url",
                &settings.auth_server_metadata_url,
            ),
        ] {
            if given(value).is_some_and(|value| Url::parse(value).is_err()) {
                return Err(format!("Invalid MCP OAuth {field}"));
            }
        }
        let identity = format!("{name}\0{address}");
        // The main server's name for it, so accounts can move over.
        let digest =
            ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, identity.as_bytes());
        let digest = digest.as_ref()[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"));
        Ok(Self {
            name: name.into(),
            integration: format!("mcp_{}", digest.collect::<String>()),
            address: address.into(),
            url,
            headers,
            settings,
        })
    }

    /// The resource tokens are for: what the server says, when it covers its own address.
    fn resource(&self, claimed: Option<&str>) -> Result<String, String> {
        let mut own = self.url.clone();
        own.set_fragment(None);
        let Some(claimed) = claimed else {
            return Ok(own.into());
        };
        let mut url = Url::parse(claimed).map_err(|_| "Invalid protected resource")?;
        let folder = |path: &str| format!("{}/", path.trim_end_matches('/'));
        if url.origin() != own.origin() || !folder(own.path()).starts_with(&folder(url.path())) {
            return Err(format!("Protected resource {claimed} does not cover {own}"));
        }
        // Some servers repeat what this client adds to their address.
        let codemode = |url: &Url| url.query_pairs().any(|(name, _)| name == "codemode");
        if url.path() == own.path() && codemode(&url) && !codemode(&own) {
            let pairs = url.query_pairs().into_owned();
            let kept = pairs.filter(|(name, _)| name != "codemode");
            let kept = kept.collect::<Vec<_>>();
            url.set_query(None);
            if !kept.is_empty() {
                url.query_pairs_mut().extend_pairs(kept);
            }
        }
        Ok(url.into())
    }

    /// The client the configuration names.
    fn client(&self) -> Option<Value> {
        let id = given(&self.settings.client_id)?;
        let mut client = json!({"client_id":id});
        if let Some(secret) = given(&self.settings.client_secret) {
            client["client_secret"] = json!(secret);
        }
        Some(client)
    }

    fn account(
        &self,
        tokens: &Value,
        scope: Option<&str>,
        refresh: &str,
        mut metadata: Value,
    ) -> Value {
        let lifetime = tokens["expires_in"]
            .as_f64()
            .or_else(|| tokens["expires_in"].as_str()?.parse().ok());
        // Without a lifetime, the token is used until the server refuses it.
        let expires = lifetime
            .filter(|seconds| *seconds > 0.0)
            .map_or(0, |seconds| now() + (seconds * 1000.0) as i64);
        metadata["serverUrl"] = json!(self.address);
        metadata["tokenType"] = json!(text(tokens, "token_type").unwrap_or("Bearer"));
        // What was asked for was granted, unless the answer says otherwise.
        if let Some(scope) = text(tokens, "scope").or(scope) {
            metadata["scope"] = json!(scope);
        }
        if let Some(email) = address(tokens) {
            metadata["email"] = json!(email);
        }
        json!({"type":"oauth","methodID":self.integration,"access":tokens["access_token"],
            "refresh":text(tokens, "refresh_token").unwrap_or(refresh),"expires":expires,"metadata":metadata})
    }
}

/// A sign-in waiting for the user.
pub struct SignIn {
    pub url: String,
    pub instructions: String,
    loopback: Loopback,
    pending: Pending,
}

struct Pending {
    target: Arc<Target>,
    found: Found,
    client: Value,
    port: u16,
    path: String,
    verifier: String,
    scope: Option<String>,
    resource: String,
}

fn local(host: &str, port: u16, path: &str) -> String {
    format!("http://{host}:{port}{path}")
}

impl SignIn {
    /// `previous` is the account of an earlier sign-in, whose registration can serve again.
    pub async fn start(target: Arc<Target>, previous: Option<&Value>) -> Result<Self, String> {
        let settings = &target.settings;
        let fixed = given(&settings.redirect_uri).map(str::to_owned);
        let redirect = fixed.as_deref().and_then(|url| Url::parse(url).ok());
        let path = redirect.as_ref().map_or("/callback", |url| url.path());
        let path = path.to_owned();
        let previous = previous
            .map(|account| &account["metadata"]["client"])
            .filter(|client| text(client, "client_id").is_some());
        let pinned = settings
            .callback_port
            .or(redirect.as_ref().and_then(Url::port));
        // Servers compare addresses exactly, so the port of the earlier registration is worth having.
        let earlier = previous.and_then(|client| {
            let mut urls = client["redirect_uris"].as_array()?.iter();
            urls.find_map(|url| {
                let url = Url::parse(url.as_str()?).ok()?;
                let ours = url.host_str() == Some("127.0.0.1") && url.path() == path;
                url.port().filter(|_| ours)
            })
        });
        let listener = match (pinned, earlier) {
            (Some(port), _) => bind(port).await.map_err(|_| {
                format!("Port {port} of this computer, needed for this sign-in, is in use")
            })?,
            (None, earlier) => match bind(earlier.unwrap_or(0)).await {
                Ok(listener) => listener,
                Err(_) => bind(0).await.map_err(|_| "Cannot listen for the browser")?,
            },
        };
        let port = listener.local_addr().map_err(|_| "Cannot listen")?.port();

        let requests = Requests::new(&target)?;
        let challenge = requests.challenge().await;
        let found = requests.discover(&challenge).await?;
        let about = &found.about;
        let resource = target.resource(found.resource.as_deref())?;
        let scope = given(&settings.scope).map(str::to_owned);
        let scope = scope.or(challenge.scope).or(found.scopes.clone());
        let scope = scope.map(|scope| {
            let wanted = "offline_access";
            if lists(&about["scopes_supported"], wanted) && !scope.split(' ').any(|s| s == wanted) {
                return format!("{scope} {wanted}");
            }
            scope
        });

        // Some servers send the browser back to one name when asked for the other.
        let redirects = match &fixed {
            Some(fixed) => vec![fixed.clone()],
            None => ["127.0.0.1", "localhost"]
                .map(|host| local(host, port, &path))
                .into(),
        };
        let reusable = previous.filter(|client| {
            let urls = &client["redirect_uris"];
            let covers = urls.is_null() || redirects.iter().all(|url| lists(urls, url));
            covers && text(client, "issuer").is_none_or(|issuer| same(issuer, found.issuer()))
        });
        let documented = fixed.is_none()
            && about["client_id_metadata_document_supported"] == true
            && lists(&about["token_endpoint_auth_methods_supported"], "none");
        let client = match (target.client(), reusable) {
            (Some(client), _) => client,
            (None, Some(client)) => client.clone(),
            (None, None) if documented => json!({"client_id":DOCUMENT,"issuer":found.issuer()}),
            _ => {
                requests
                    .register(&found, &redirects, scope.as_deref())
                    .await?
            }
        };

        let refuses =
            |name: &str, wanted: &str| about[name].is_array() && !lists(&about[name], wanted);
        if refuses("response_types_supported", "code")
            || refuses("code_challenge_methods_supported", "S256")
        {
            return Err("The authorization server does not support this kind of sign-in".into());
        }
        let mut url = found.endpoint("authorization_endpoint", "/authorize")?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err("The authorization server has an invalid sign-in address".into());
        }
        let (state, verifier) = (random()?, random()?);
        let proof = URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
        // Google only gives a lasting sign-in when asked its own way.
        let google = url.host_str() == Some("accounts.google.com")
            && !url.query_pairs().any(|(name, _)| name == "access_type");
        url.query_pairs_mut()
            .extend_pairs([
                ("response_type", "code"),
                ("client_id", text(&client, "client_id").unwrap_or_default()),
                ("code_challenge", &proof),
                ("code_challenge_method", "S256"),
                ("redirect_uri", &redirects[0]),
                ("state", &state),
                ("resource", &resource),
            ])
            .extend_pairs(scope.as_ref().map(|scope| ("scope", scope)))
            .extend_pairs(google.then_some(("access_type", "offline")));
        Ok(Self {
            url: url.into(),
            instructions: format!(
                "Authorize {} in your browser. This window will close automatically.",
                target.name
            ),
            loopback: Loopback::new(listener, &path, &target.name, &state),
            pending: Pending {
                target,
                found,
                client,
                port,
                path,
                verifier,
                scope,
                resource,
            },
        })
    }

    pub fn callback(&self) -> Callback {
        self.loopback.callback()
    }

    pub async fn run(self, limit: Duration, save: impl AsyncFnOnce(Outcome) -> Result<(), String>) {
        let pending = self.pending;
        let trade = async |grant| pending.exchange(grant).await;
        self.loopback.run(limit, trade, save).await;
    }
}

impl Pending {
    async fn exchange(&self, grant: Grant) -> Result<Value, String> {
        let (target, about) = (&self.target, &self.found.about);
        let promised = about["authorization_response_iss_parameter_supported"] == true;
        // A code that another server issued must not be sent to this one.
        let mixed = text(about, "issuer").is_some_and(|issuer| match &grant.issuer {
            Some(given) => given != issuer,
            None => promised,
        });
        if mixed {
            return Err("The sign-in came back from another authorization server".into());
        }
        let redirect = match given(&target.settings.redirect_uri) {
            Some(fixed) => fixed.to_owned(),
            None => {
                let other = format!("localhost:{}", self.port);
                let moved = grant.host.as_deref() == Some(&other);
                let host = if moved { "localhost" } else { "127.0.0.1" };
                local(host, self.port, &self.path)
            }
        };
        let form = vec![
            ("grant_type", "authorization_code"),
            ("code", &grant.code),
            ("code_verifier", &self.verifier),
            ("redirect_uri", &redirect),
            ("resource", &self.resource),
        ];
        let requests = Requests::new(target)?;
        let tokens = requests.tokens(&self.found, &self.client, form).await?;
        let mut metadata = json!({"issuer":self.found.issuer(),"client":self.client});
        // A configured description is read again each time, so a change of it counts at once.
        if given(&target.settings.auth_server_metadata_url).is_none() {
            metadata["discovery"] =
                json!({"authorizationServer":self.found.server,"resource":self.resource});
        }
        Ok(target.account(&tokens, self.scope.as_deref(), "", metadata))
    }
}

pub enum Renewal {
    Renewed(Value),
    /// The sign-in ended: only a new one helps.
    Refused,
    /// Another server issues the tokens now. This account stays for the one it came from.
    Elsewhere,
    Failed(String),
}

/// Sends the renewal once: its token may work a single time.
pub async fn renew(target: &Target, account: &Value, challenge: &Challenge) -> Renewal {
    let work = async {
        let metadata = &account["metadata"];
        let saved = &metadata["client"];
        let own = Some(saved).filter(|client| text(client, "client_id").is_some());
        let Some(client) = target.client().or(own.cloned()) else {
            return Ok(Renewal::Refused);
        };
        let requests = Requests::new(target)?;
        let discovery = &metadata["discovery"];
        let known = text(discovery, "authorizationServer").zip(text(discovery, "resource"));
        let configured = requests.configured().await?;
        let lasting = configured.is_none();
        let (found, resource) = match (configured, known) {
            (Some(found), _) => (found, target.resource(None)?),
            (None, Some((server, resource))) => {
                let found = Found {
                    server: server.into(),
                    about: requests.describe(server).await?,
                    resource: None,
                    scopes: None,
                };
                (found, resource.to_owned())
            }
            (None, None) => {
                let found = requests.discover(challenge).await?;
                let resource = target.resource(found.resource.as_deref())?;
                (found, resource)
            }
        };
        if text(metadata, "issuer").is_some_and(|issuer| !same(issuer, found.issuer())) {
            return Ok(Renewal::Elsewhere);
        }
        let refresh = account["refresh"].as_str().unwrap_or_default();
        let scope = text(metadata, "scope").or(given(&target.settings.scope));
        let form = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("resource", &resource),
        ];
        let mut scoped = form.clone();
        scoped.extend(scope.map(|scope| ("scope", scope)));
        let mut reply = requests.tokens(&found, &client, scoped).await;
        // Some servers want the scope named again and others refuse it.
        if scope.is_some()
            && let Err(denial) = &reply
            && denial.code.as_deref() == Some("invalid_scope")
        {
            reply = requests.tokens(&found, &client, form).await;
        }
        let tokens = match reply {
            Ok(tokens) => tokens,
            Err(denial) => {
                let ended = ["invalid_grant", "invalid_client", "unauthorized_client"];
                let code = denial.code.as_deref();
                if code.is_some_and(|code| ended.contains(&code)) {
                    return Ok(Renewal::Refused);
                }
                // The rest of an answer can quote anything.
                return Err(denial.code.unwrap_or(denial.message));
            }
        };
        let mut metadata = json!({"issuer":found.issuer()});
        if !saved.is_null() {
            metadata["client"] = saved.clone();
        }
        if lasting {
            metadata["discovery"] = json!({"authorizationServer":found.server,"resource":resource});
        }
        Ok(Renewal::Renewed(
            target.account(&tokens, scope, refresh, metadata),
        ))
    };
    work.await.unwrap_or_else(Renewal::Failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(address: &str) -> Target {
        Target::new("a", address, HeaderMap::new(), Settings::default()).unwrap()
    }

    #[test]
    fn accounts_have_the_name_the_main_server_gives_them() {
        // createHash("sha1").update("a\0https://b.example/mcp"), as there.
        let known = target("https://b.example/mcp").integration;
        assert_eq!(known, "mcp_71de0242664c1b55");
        assert_ne!(known, target("https://b.example/mcp/").integration);
        assert!(Target::new("a", "file:///x", HeaderMap::new(), Settings::default()).is_err());
    }

    #[test]
    fn a_refusal_names_its_metadata_and_scope() {
        let read = Challenge::read(
            r#"Bearer error="x", resource_metadata="https://a.example/m", scope="one two""#,
        );
        assert_eq!(read.metadata.unwrap().as_str(), "https://a.example/m");
        assert_eq!(read.scope.as_deref(), Some("one two"));
        let read = Challenge::read("bearer x_scope=no, scope=yes, realm=a");
        assert_eq!(read.scope.as_deref(), Some("yes"));
        assert!(Challenge::read(r#"Basic scope="a""#).scope.is_none());
    }

    #[test]
    fn issuers_and_resources_must_belong_to_the_server() {
        assert!(same("https://a.example/", "https://a.example"));
        assert!(!same("https://a.example", "https://b.example"));
        let common = "https://login.example/common/v2.0";
        assert!(template(common, "https://login.example/{tenantid}/v2.0"));
        assert!(!template(common, "https://other.example/{tenantid}/v2.0"));

        let own = target("https://a.example/team/mcp");
        let claim = |url: &str| own.resource(Some(url));
        assert_eq!(own.resource(None).unwrap(), "https://a.example/team/mcp");
        assert_eq!(claim("https://a.example").unwrap(), "https://a.example/");
        assert!(claim("https://a.example/te").is_err());
        assert!(claim("https://b.example/team/mcp").is_err());
        assert_eq!(
            claim("https://a.example/team/mcp?codemode=false&x=1").unwrap(),
            "https://a.example/team/mcp?x=1"
        );
    }
}
