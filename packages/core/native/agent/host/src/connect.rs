//! Connecting providers: keys, the ChatGPT sign-in and the accounts they save.
use super::{
    Failure, Host, Reply, Shared,
    api::Api,
    catalog::Loaded,
    chatgpt::{self, Issuer, Method, Renewal, SignIn},
    claude,
    cloud::{self, Cloud, Pass},
    copilot, failure,
    generate::Endpoint,
    invalid,
    loopback::{self, Outcome},
    mcp::oauth::{self, Target},
    openrouter,
    policies::{Action, BLOCKED},
    remote::{Remote, Traits},
    studio::Maker,
    terminal::Scope,
    unavailable,
    websearch::{Engine, NEEDS_KEY},
};
use arccode_server::credentials::{Credential, Removed};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use opencode_ai::Secret;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{
    sync::oneshot,
    task::{AbortHandle, JoinSet},
};

const OPENCODE: &str = "opencode";
const EXPIRED: &str = "This sign-in has expired or was revoked. Connect again.";
/// How long a browser sign-in may take, and how long its result can be read.
const LIFETIME: i64 = 10 * 60 * 1000;
const KEPT: Duration = Duration::from_secs(60);
/// Tokens are renewed this long before they end.
const MARGIN: i64 = 5 * 60 * 1000;

#[derive(Default)]
pub struct Accounts {
    issuer: Issuer,
    attempts: Mutex<BTreeMap<String, Attempt>>,
    /// One per account being renewed or removed.
    turns: Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
    tasks: Mutex<JoinSet<()>>,
    /// What each ChatGPT account says it opens, with the speeds of each model.
    offers: Mutex<BTreeMap<String, Arc<Offers>>>,
    /// Told when the account of OpenAI changes.
    changed: tokio::sync::Notify,
    /// The same for the ones of Azure and of Copilot.
    pub azure: tokio::sync::Notify,
    pub copilot: tokio::sync::Notify,
    pub openrouter: tokio::sync::Notify,
    /// Whether each account of OpenRouter only has the free models.
    tiers: Mutex<BTreeMap<String, bool>>,
}

type Offers = BTreeMap<String, Vec<String>>;
/// How often an account is asked what it opens.
const EVERY: Duration = Duration::from_secs(10 * 60);

/// Keeps what the ChatGPT account opens current until the service stops. The catalog stands in until
/// it answers.
pub async fn follow(host: Shared) {
    loop {
        if let Some((key, offers)) = offers(&host).await {
            let before = lock(&host.accounts.offers).insert(key, offers.clone());
            if before != Some(offers) {
                host.listed();
            }
        }
        tokio::select! {
            () = tokio::time::sleep(EVERY) => {}
            () = host.accounts.changed.notified() => {}
        }
    }
}

async fn offers(host: &Shared) -> Option<(String, Arc<Offers>)> {
    let saved = saved(host).await.ok()?;
    let own = saved.iter().rfind(|item| item.integration == "openai")?;
    if Method::of(&own.value) != Some(Method::Sharing) || rejected(&own.value) {
        return None;
    }
    let remote = Remote::connected(Api::OPENAI, String::new(), "openai", Traits::default());
    let access = enter(host, "openai", &remote, None).await.ok()?;
    let offers = host.accounts.issuer.models(access.key.expose()).await?;
    Some((own.id.clone(), Arc::new(offers)))
}

struct Attempt {
    integration: String,
    created: i64,
    status: Status,
    callback: Option<loopback::Callback>,
    task: AbortHandle,
}

#[derive(PartialEq)]
enum Status {
    Pending,
    /// The account is being saved: too late to cancel.
    Saving,
    Complete,
    Failed(String),
    Expired,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Accounts {
    pub fn new(issuer: Issuer) -> Self {
        Self {
            issuer,
            ..Self::default()
        }
    }

    pub fn issuer(&self) -> Issuer {
        self.issuer.clone()
    }

    /// Keeps whether an account of OpenRouter only has the free models, and gives what was known.
    pub fn tier(&self, account: &str, free: bool) -> Option<bool> {
        lock(&self.tiers).insert(account.into(), free)
    }

    pub fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) -> AbortHandle {
        let mut tasks = lock(&self.tasks);
        while tasks.try_join_next().is_some() {}
        tasks.spawn(task)
    }

    /// Runs to its end even when the caller goes away, such as an interrupted session.
    pub async fn finish<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
    ) -> Result<T, Failure> {
        let (send, receive) = oneshot::channel();
        self.spawn(async move {
            let _ = send.send(work.await);
        });
        receive.await.map_err(|_| unavailable())
    }

    /// Held while an account is renewed or removed.
    pub fn turn(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        lock(&self.turns).entry(key.into()).or_default().clone()
    }

    /// Cancels sign-ins and waits for what must not be lost, such as a renewed token.
    pub async fn stop(&self) {
        for attempt in lock(&self.attempts).values() {
            if attempt.status != Status::Saving {
                attempt.task.abort();
            }
        }
        let mut tasks = std::mem::take(&mut *lock(&self.tasks));
        while tasks.join_next().await.is_some() {}
    }

    fn settle(&self, key: &str, status: Status) {
        if let Some(attempt) = lock(&self.attempts).get_mut(key) {
            attempt.status = status;
        }
    }
}

impl Host {
    pub(super) fn integration_name(&self, integration: &str) -> String {
        let listed = self.models.catalog.current();
        let name = match integration {
            claude::ID => claude::NAME,
            "openai" => "OpenAI",
            "anthropic" => "Anthropic",
            "google" => "Google",
            other => match (Engine::named(other), listed.providers.get(other)) {
                (Some(own), _) => own.name(),
                (None, own) => own.map_or(other, |own| &own.name),
            },
        };
        let own = self.setup.providers.iter().rev();
        let mut own = own.filter(|(id, _)| id == integration);
        let own = own.find_map(|(_, own)| own.name.as_deref().filter(|name| !name.is_empty()));
        own.unwrap_or(name).into()
    }

    /// The key an integration uses, saved or from the environment.
    pub async fn held(&self, integration: &str) -> Result<Option<Secret>, Failure> {
        let saved = self.read(|db| db.credentials().map_err(|_| unavailable()));
        let mut saved = saved.await?.into_iter();
        let own = saved.rfind(|item| item.integration == integration);
        let key = match own {
            Some(own) => own.value["key"].as_str().map(str::to_owned),
            None => {
                let names = self.variables(integration);
                names.iter().find_map(|name| set(name))
            }
        };
        Ok(key.filter(|key| !key.is_empty()).map(Secret::new))
    }

    /// What the user configures for a provider, the last file first.
    pub fn settings(&self, provider: &str) -> serde_json::Map<String, Value> {
        let mut all = serde_json::Map::new();
        for (_, own) in self.setup.providers.iter().filter(|(id, _)| id == provider) {
            super::own::merge(&mut all, own.settings());
        }
        all
    }

    fn variables(&self, integration: &str) -> Vec<String> {
        let own = self.setup.providers.iter().rev();
        let mut own = own.filter(|(id, _)| id == integration);
        if let Some(own) = own.find_map(|(_, own)| own.env.clone()) {
            return own;
        }
        let known: &[&str] = match integration {
            "openai" => &["OPENAI_API_KEY"],
            "anthropic" => &["ANTHROPIC_API_KEY"],
            "google" => &[
                "GOOGLE_API_KEY",
                "GOOGLE_GENERATIVE_AI_API_KEY",
                "GEMINI_API_KEY",
            ],
            copilot::ID => &[copilot::VARIABLE],
            other if Engine::named(other).is_some() => {
                let own = Engine::named(other).into_iter();
                return own.map(|own| own.variable().to_owned()).collect();
            }
            other if cloud::find(other).is_some() => {
                cloud::find(other).map_or(&[], |own| own.secrets)
            }
            other => {
                let listed = self.models.catalog.current();
                let own = listed.providers.get(other);
                return own.map(|own| own.env.clone()).unwrap_or_default();
            }
        };
        known.iter().map(|name| (*name).to_owned()).collect()
    }
}

fn set(variable: &str) -> Option<String> {
    std::env::var(variable)
        .ok()
        .filter(|key| !key.trim().is_empty())
}

pub fn rejected(value: &Value) -> bool {
    value["metadata"]["rejected"] == true
}

/// An account whose sign-in ended: still the one in use, but without its tokens.
pub fn ended(value: &Value) -> Value {
    let mut value = value.clone();
    value["access"] = json!("");
    value["refresh"] = json!("");
    value["expires"] = json!(0);
    value["metadata"]["rejected"] = json!(true);
    value
}

/// The account an integration uses.
pub async fn active(host: &Host, integration: &str) -> Option<String> {
    let saved = host.persist(|db| db.credentials().map_err(|_| unavailable()));
    let mut saved = saved.await.ok()?.into_iter();
    let own = saved.rfind(|item| item.integration == integration);
    own.map(|item| item.id)
}

fn usable(integration: &str, value: &Value) -> bool {
    match value["type"].as_str() {
        Some("key") => true,
        Some("oauth") => {
            let known =
                Method::of(value).is_some() || (integration == copilot::ID && copilot::uses(value));
            known && !rejected(value)
        }
        Some("external") => {
            value["methodID"] == claude::METHOD
                || cloud::find(integration).is_some_and(|own| own.uses(value))
        }
        _ => false,
    }
}

/// Integrations the configured models connect through. The value tells if ChatGPT can sign in.
fn offered(host: &Host) -> BTreeMap<String, bool> {
    let listed = host.models.catalog.current();
    let listed = listed.providers.keys();
    let mut found: BTreeMap<_, _> = listed.map(|id| (id.clone(), id == "openai")).collect();
    for remote in host.models.entries.iter().filter_map(|e| e.remote.as_ref()) {
        if let Some(id) = remote.integration.as_deref() {
            *found.entry(id.to_owned()).or_default() |= id == "openai" && remote.responses();
        }
    }
    for (id, _) in &host.setup.providers {
        found.entry(id.clone()).or_default();
    }
    if host.tools.is_some() {
        for engine in Engine::ALL {
            found.entry(engine.id().into()).or_default();
        }
    }
    if host.models.claude.is_some() {
        found.insert(claude::ID.into(), false);
    }
    found
}

/// How an integration connects.
enum Kind {
    Provider { chatgpt: bool },
    Mcp(Arc<Target>),
}

fn known(host: &Host, integration: &str) -> Result<Kind, Failure> {
    let provider = offered(host).get(integration).copied();
    let provider = provider.map(|chatgpt| Kind::Provider { chatgpt });
    let server = || {
        let logins = host.mcp.as_ref()?.logins().into_iter();
        let mut own = logins.filter(|login| login.integration == integration);
        own.next().map(Kind::Mcp)
    };
    provider.or_else(server).ok_or_else(|| {
        Failure(
            StatusCode::NOT_FOUND,
            json!({"_tag":"IntegrationNotFoundError","integrationID":integration,"message":format!("Integration not found: {integration}")}),
        )
    })
}

fn refused(message: &str) -> Failure {
    Failure(
        StatusCode::BAD_REQUEST,
        json!({"_tag":"InvalidRequestError","message":message,"kind":"integration_authorization"}),
    )
}

pub async fn saved(host: &Host) -> Result<Vec<Credential>, Failure> {
    let saved = host
        .read(|db| db.credentials().map_err(|_| unavailable()))
        .await?;
    let own = saved.iter().rfind(|item| item.integration == "openai");
    let signed = own.and_then(|item| Method::of(&item.value));
    let known = &host.models.signed;
    *known.write().unwrap_or_else(PoisonError::into_inner) = signed;
    Ok(saved)
}

fn describe(host: &Host, integration: &str, kind: &Kind, saved: &[Credential]) -> Value {
    let (chatgpt, server) = match kind {
        Kind::Provider { chatgpt } => (*chatgpt, None),
        Kind::Mcp(target) => (false, Some(target)),
    };
    let program = host.models.claude.as_ref();
    let program = program.filter(|_| integration == claude::ID);
    let mut methods = match server {
        _ if program.is_some() => {
            vec![json!({"type":"external","id":claude::METHOD,"label":claude::LOGIN})]
        }
        Some(server) => vec![json!({"type":"oauth","id":integration,"label":server.name})],
        None if integration == copilot::ID => vec![copilot::method()],
        None if integration == openrouter::ID => vec![openrouter::method(), json!({"type":"key"})],
        None => match cloud::find(integration) {
            Some(own) => own.methods(&host.settings(integration)),
            None => vec![json!({"type":"key"})],
        },
    };
    let names = server.map_or_else(|| host.variables(integration), |_| vec![]);
    if !names.is_empty() {
        methods.push(json!({"type":"env","names":names}));
    }
    if chatgpt {
        let offered = Method::ALL.map(|m| json!({"id":m.id(),"type":"oauth","label":m.label()}));
        methods.extend(offered);
    }
    let own = saved.iter().rev();
    let own = own.filter(|item| item.integration == integration);
    let mut connections = own
        .map(|item| {
            let mut info = json!({"type":"credential","id":item.id,"label":item.label,"method":item.value["type"]});
            if rejected(&item.value) {
                info["status"] = json!({"status":"needs_auth","message":server.map_or(chatgpt::EXPIRED, |_| EXPIRED)});
            }
            if let Some(problem) = program.and_then(|program| program.problem()) {
                info["status"] = json!({"status":"needs_auth","message":problem});
            }
            info
        })
        .collect::<Vec<_>>();
    let present = names.iter().filter(|name| set(name).is_some());
    connections.extend(present.map(|name| json!({"type":"env","name":name})));
    let name = server.map_or_else(
        || host.integration_name(integration),
        |own| own.name.clone(),
    );
    let mut info =
        json!({"id":integration,"name":name,"methods":methods,"connections":connections});
    if server.is_some() {
        info["metadata"] = json!({"source":"mcp"});
    }
    info
}

pub async fn list(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    let saved = saved(&host).await?;
    let policies = &host.setup.policies;
    let logins = host.mcp.iter().flat_map(|servers| servers.logins());
    let logins = logins.map(|login| (login.integration.clone(), Kind::Mcp(login)));
    let mut data = offered(&host)
        .into_iter()
        .map(|(id, chatgpt)| (id, Kind::Provider { chatgpt }))
        .chain(logins)
        .filter(|(id, _)| !policies.denies(Action::Connect, id))
        .map(|(id, kind)| describe(&host, &id, &kind, &saved))
        .collect::<Vec<_>>();
    data.sort_by_key(|item| item["name"].as_str().unwrap_or_default().to_lowercase());
    Ok(Json(json!({"location":host.location(),"data":data})))
}

pub async fn one(
    State(host): State<Shared>,
    Path(integration): Path<String>,
    Query(scope): Query<Scope>,
) -> Reply {
    let host = scope.select(&host).await?;
    let kind = known(&host, &integration)?;
    let data = describe(&host, &integration, &kind, &saved(&host).await?);
    Ok(Json(json!({"location":host.location(),"data":data})))
}

impl Host {
    /// Tells clients an account changed, and that models may have come or gone with it.
    pub fn connected(
        self: &Arc<Self>,
        integration: &str,
        key: &str,
        switched: Option<Option<&str>>,
    ) {
        let body = json!({"integrationID":integration,"credentialID":key});
        self.feed.send("credential.updated", &body);
        if let Some(next) = switched {
            self.switched(integration, next);
        }
    }

    fn switched(self: &Arc<Self>, integration: &str, next: Option<&str>) {
        // The user may just have signed in to the program.
        if integration == claude::ID
            && next.is_some()
            && let Some(claude) = &self.models.claude
        {
            claude.check(self);
        }
        if integration == "openai" {
            self.accounts.changed.notify_one();
        }
        if integration == "azure" {
            self.accounts.azure.notify_one();
        }
        if integration == copilot::ID {
            self.accounts.copilot.notify_one();
        }
        if integration == openrouter::ID {
            self.accounts.openrouter.notify_one();
        }
        let body = json!({"integrationID":integration,"credentialID":next});
        self.feed.send("credential.switched", &body);
        let others = self.others();
        for host in std::iter::once(self).chain(&others) {
            if integration.starts_with("mcp_") {
                if let Some(servers) = &host.mcp {
                    servers.switched(integration);
                }
                continue;
            }
            if integration == NEEDS_KEY {
                host.feed.send("websearch.updated", &json!({}));
            }
            host.feed.send("provider.updated", &json!({}));
            host.feed.send("model.updated", &json!({}));
        }
    }

    fn removed(self: &Arc<Self>, key: &str, removed: Removed) {
        let next = removed.switched.as_ref().map(Option::as_deref);
        self.connected(&removed.integration, key, next);
    }

    /// Saves an account. Without a label it takes the integration's name, numbered from the second on.
    async fn save(
        self: &Arc<Self>,
        integration: String,
        name: Option<String>,
        label: Option<String>,
        value: Value,
        replace: bool,
    ) -> Result<(), Failure> {
        let base = name.unwrap_or_else(|| self.integration_name(&integration));
        let (added, removed) = self
            .persist(move |db| {
                let own = db.credentials().map_err(|_| unavailable())?;
                let own = own
                    .into_iter()
                    .filter(|item| item.integration == integration);
                let own = own.collect::<Vec<_>>();
                // All Claude Code connections use the same local program and profile.
                if integration == claude::ID
                    && value["methodID"] == claude::METHOD
                    && let Some(index) = own.iter().rposition(|item| item.value == value)
                {
                    let mut own = own;
                    let existing = own.swap_remove(index);
                    db.activate_credential(&existing.id)
                        .map_err(|_| unavailable())?;
                    return Ok((existing, Vec::new()));
                }
                let expired = own.iter().filter(|item| replace && rejected(&item.value));
                let expired = expired.collect::<Vec<_>>();
                let label = label
                    .or_else(|| expired.first().map(|item| item.label.clone()))
                    .unwrap_or_else(|| {
                        (1..)
                            .map(|n| {
                                if n == 1 {
                                    base.clone()
                                } else {
                                    format!("{base} {n}")
                                }
                            })
                            .find(|label| own.iter().all(|item| item.label != *label))
                            .unwrap_or_default()
                    });
                let added = db
                    .add_credential(None, &integration, &label, value, true)
                    .map_err(|_| unavailable())?;
                let mut removed = Vec::new();
                for item in expired {
                    let gone = db.remove_credential(&item.id).map_err(|_| unavailable())?;
                    removed.extend(gone.map(|gone| (item.id.clone(), gone)));
                }
                Ok((added.credential, removed))
            })
            .await?;
        self.connected(&added.integration, &added.id, Some(Some(&added.id)));
        for (key, gone) in removed {
            self.removed(&key, gone);
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyInput {
    key: String,
    #[serde(default)]
    answer: serde_json::Map<String, Value>,
    label: Option<String>,
}

pub async fn key(
    State(host): State<Shared>,
    Path(integration): Path<String>,
    Query(scope): Query<Scope>,
    Json(input): Json<KeyInput>,
) -> Result<StatusCode, Failure> {
    let project = scope.select(&host).await?;
    let kind = known(&project, &integration)?;
    if matches!(kind, Kind::Mcp(_)) || [claude::ID, copilot::ID].contains(&&*integration) {
        return Err(refused("This server does not take a key"));
    }
    host.first().setup.policies.connect(&integration)?;
    let own = cloud::find(&integration);
    if !input.answer.is_empty() && own.is_none() {
        return Err(refused("Key method does not accept a form answer"));
    }
    let key = input.key.trim();
    if key.is_empty() || key.chars().any(char::is_control) {
        return Err(refused("The key is empty or contains invalid characters"));
    }
    let mut value = json!({"type":"key","key":key});
    if let Some(own) = own {
        value["metadata"] = answers(&project, own, &input.answer, false)?;
    }
    host.save(integration, None, input.label, value, false)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn answers(
    host: &Host,
    own: &Cloud,
    answer: &serde_json::Map<String, Value>,
    external: bool,
) -> Result<Value, Failure> {
    let settings = host.settings(own.id);
    own.answered(answer, &settings, external)
        .map_err(|reason| refused(&reason))
}

/// Uses the account of a program the user signed in to.
pub async fn external(
    State(host): State<Shared>,
    Path(integration): Path<String>,
    Query(scope): Query<Scope>,
    Json(input): Json<SignInInput>,
) -> Result<StatusCode, Failure> {
    let project = scope.select(&host).await?;
    known(&project, &integration)?;
    project.setup.policies.connect(&integration)?;
    let own = cloud::find(&integration);
    if let Some(own) = own.filter(|own| own.method() == Some(input.method.as_str())) {
        let answer = input.answer.as_object().cloned().unwrap_or_default();
        let metadata = answers(&project, own, &answer, true)?;
        let value = json!({"type":"external","methodID":input.method,"metadata":metadata});
        host.save(integration, None, input.label, value, false)
            .await?;
        return Ok(StatusCode::NO_CONTENT);
    }
    if integration != claude::ID || input.method != claude::METHOD {
        let message = format!("External method not found: {}", input.method);
        return Err(refused(&message));
    }
    let value = json!({"type":"external","methodID":claude::METHOD});
    host.save(integration, None, input.label, value, false)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignInInput {
    #[serde(rename = "methodID")]
    method: String,
    // A method without a form ignores its answers, as on the main server.
    #[serde(default)]
    answer: Value,
    label: Option<String>,
}

impl SignInInput {
    /// The one way a connector signs in.
    pub fn to(integration: &str) -> Self {
        Self {
            method: integration.into(),
            answer: Value::Null,
            label: None,
        }
    }
}

pub async fn sign_in(
    State(host): State<Shared>,
    Path(integration): Path<String>,
    Query(scope): Query<Scope>,
    Json(input): Json<SignInInput>,
) -> Reply {
    let project = scope.select(&host).await?;
    let directory = project.feed.directory.clone();
    let kind = known(&project, &integration)?;
    project.setup.policies.connect(&integration)?;
    let unknown = || refused("Unknown sign-in method");
    let (started, name) = match kind {
        Kind::Mcp(target) => {
            if input.method != integration {
                return Err(unknown());
            }
            let name = target.name.clone();
            let mut saved = saved(&host).await?.into_iter();
            let previous = saved.rfind(|item| item.integration == integration);
            let previous = previous.as_ref().map(|item| &item.value);
            let started = oauth::SignIn::start(target, previous).await;
            (started.map(|own| Started::Mcp(Box::new(own))), Some(name))
        }
        Kind::Provider { .. } if integration == copilot::ID => {
            if input.method != copilot::METHOD {
                return Err(unknown());
            }
            let started = copilot::SignIn::start(host.accounts.issuer(), &input.answer).await;
            (started.map(Started::Copilot), None)
        }
        Kind::Provider { .. } if integration == openrouter::ID => {
            if input.method != openrouter::METHOD {
                return Err(unknown());
            }
            let started = openrouter::SignIn::start(host.accounts.issuer()).await;
            (started.map(Started::OpenRouter), None)
        }
        Kind::Provider { chatgpt } => {
            let method = Method::find(&input.method).filter(|_| chatgpt);
            let started = openai(&host, &integration, method.ok_or_else(unknown)?).await?;
            (started.map(Started::ChatGpt), None)
        }
    };
    let started = started.map_err(|reason| refused(&reason))?;
    let (url, instructions, callback) = started.shown();
    let key = super::interactive::key(None, "con")?;
    let created = chatgpt::now();
    let mut data = json!({"attemptID":key,"url":url,"mode":"auto","instructions":instructions,
        "time":{"created":created,"expires":created+LIFETIME}});
    if callback.is_some() {
        data["paste"] = json!(true);
    }
    // The attempt is listed before its task can look for it.
    let mut attempts = lock(&host.accounts.attempts);
    let task = host.accounts.spawn(attempt(
        host.clone(),
        key.clone(),
        integration.clone(),
        input.label,
        name,
        started,
    ));
    attempts.insert(
        key,
        Attempt {
            integration,
            created,
            status: Status::Pending,
            callback,
            task,
        },
    );
    drop(attempts);
    Ok(Json(
        json!({"location":{"directory":directory},"data":data}),
    ))
}

enum Started {
    ChatGpt(SignIn),
    Copilot(copilot::SignIn),
    Mcp(Box<oauth::SignIn>),
    OpenRouter(openrouter::SignIn),
}

impl Started {
    /// Where to send the user, what to tell them, and what takes the final address.
    fn shown(&self) -> (String, String, Option<loopback::Callback>) {
        match self {
            Self::ChatGpt(own) => (
                own.url.clone(),
                own.instructions.clone(),
                own.callback.clone(),
            ),
            Self::Copilot(own) => (own.url.clone(), own.instructions.clone(), None),
            Self::OpenRouter(own) => (
                own.url.clone(),
                own.instructions.clone(),
                Some(own.callback()),
            ),
            Self::Mcp(own) => (
                own.url.clone(),
                own.instructions.clone(),
                Some(own.callback()),
            ),
        }
    }

    async fn run(self, limit: Duration, save: impl AsyncFnOnce(Outcome) -> Result<(), String>) {
        match self {
            Self::ChatGpt(own) => own.run(limit, save).await,
            Self::Copilot(own) => own.run(limit, save).await,
            Self::Mcp(own) => own.run(limit, save).await,
            Self::OpenRouter(own) => own.run(limit, save).await,
        }
    }
}

/// A random version 4 UUID.
pub fn uuid() -> Result<String, Failure> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| unavailable())?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex = format!("{:032x}", u128::from_be_bytes(bytes));
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// Starts one of the ChatGPT sign-ins. The inner error is for the user.
async fn openai(
    host: &Shared,
    integration: &str,
    method: Method,
) -> Result<Result<SignIn, String>, Failure> {
    let integration = integration.to_owned();
    // Kept so OpenAI recognizes this computer.
    let fresh = format!("urn:uuid:{}", uuid()?);
    let (computer, active) = host
        .persist(move |db| {
            let computer = db.native_setting("native:chatgpt-computer", &fresh);
            let saved = db.credentials().map_err(|_| unavailable())?;
            let active = saved
                .into_iter()
                .rfind(|item| item.integration == integration);
            Ok((computer.map_err(|_| unavailable())?, active))
        })
        .await?;
    let expired = active.map(|item| item.value).filter(rejected);
    let issuer = host.accounts.issuer.clone();
    Ok(SignIn::start(issuer, method, &computer, expired.as_ref()).await)
}
async fn attempt(
    host: Shared,
    key: String,
    integration: String,
    label: Option<String>,
    name: Option<String>,
    started: Started,
) {
    let accounts = &host.accounts;
    let limit = Duration::from_millis(LIFETIME as u64);
    started
        .run(limit, async |outcome| {
            let result = match outcome {
                Outcome::Account(value) => {
                    accounts.settle(&key, Status::Saving);
                    let saving = host.save(integration, name, label, value, true).await;
                    saving.map_err(|_| "The account could not be saved".to_owned())
                }
                Outcome::Failed(reason) => Err(reason),
                Outcome::Expired => {
                    accounts.settle(&key, Status::Expired);
                    return Err("The sign-in expired".into());
                }
            };
            let status = match &result {
                Ok(()) => Status::Complete,
                Err(reason) => Status::Failed(reason.clone()),
            };
            accounts.settle(&key, status);
            result
        })
        .await;
    tokio::time::sleep(KEPT).await;
    lock(&accounts.attempts).remove(&key);
}

fn attempt_missing(integration: &str, key: &str) -> Failure {
    Failure(
        StatusCode::NOT_FOUND,
        json!({"_tag":"IntegrationAttemptNotFoundError","integrationID":integration,"attemptID":key,"message":format!("OAuth attempt not found: {key}")}),
    )
}

pub async fn status(
    State(host): State<Shared>,
    Path((integration, key)): Path<(String, String)>,
    Query(scope): Query<Scope>,
) -> Reply {
    let directory = scope.select(&host).await?.feed.directory.clone();
    let attempts = lock(&host.accounts.attempts);
    let found = attempts
        .get(&key)
        .filter(|item| item.integration == integration)
        .ok_or_else(|| attempt_missing(&integration, &key))?;
    let mut data = json!({"time":{"created":found.created,"expires":found.created+LIFETIME}});
    data["status"] = json!(match &found.status {
        Status::Pending | Status::Saving => "pending",
        Status::Complete => "complete",
        Status::Failed(_) => "failed",
        Status::Expired => "expired",
    });
    if let Status::Failed(reason) = &found.status {
        data["message"] = json!(reason);
    }
    Ok(Json(
        json!({"location":{"directory":directory},"data":data}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Paste {
    code: Option<String>,
}

pub async fn complete(
    State(host): State<Shared>,
    Path((integration, key)): Path<(String, String)>,
    Query(scope): Query<Scope>,
    Json(input): Json<Paste>,
) -> Result<StatusCode, Failure> {
    scope.select(&host).await?;
    let attempts = lock(&host.accounts.attempts);
    let found = attempts
        .get(&key)
        .filter(|item| item.integration == integration)
        .ok_or_else(|| attempt_missing(&integration, &key))?;
    if let (Status::Pending, Some(callback)) = (&found.status, &found.callback) {
        let text = input.code.ok_or_else(|| {
            Failure(
                StatusCode::BAD_REQUEST,
                json!({"_tag":"InvalidRequestError","message":"Authorization code is required","kind":"integration_code_required"}),
            )
        })?;
        callback.paste(&text).map_err(refused)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn cancel(
    State(host): State<Shared>,
    Path((integration, key)): Path<(String, String)>,
    Query(scope): Query<Scope>,
) -> Result<StatusCode, Failure> {
    scope.select(&host).await?;
    let mut attempts = lock(&host.accounts.attempts);
    let pending = attempts
        .get(&key)
        .is_some_and(|item| item.integration == integration && item.status == Status::Pending);
    if pending && let Some(attempt) = attempts.remove(&key) {
        attempt.task.abort();
    }
    Ok(StatusCode::NO_CONTENT)
}

fn entry(item: &Credential, active: bool) -> Value {
    json!({"id":item.id,"integrationID":item.integration,"label":item.label,"active":active,"value":item.value})
}

/// Every account with its secret, for clients that move accounts, as on the main server.
pub async fn credentials(State(host): State<Shared>) -> Reply {
    let saved = saved(&host).await?;
    let used = saved
        .iter()
        .map(|item| (&item.integration, &item.id))
        .collect::<BTreeMap<_, _>>();
    let data = saved
        .iter()
        .map(|item| entry(item, used[&item.integration] == &item.id))
        .collect::<Vec<_>>();
    Ok(Json(json!({"data":data})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    id: Option<String>,
    #[serde(rename = "integrationID")]
    integration: String,
    label: Option<String>,
    value: Value,
    activate: Option<bool>,
}

fn well_formed(value: &Value) -> bool {
    let text = |name: &str| value[name].is_string();
    let metadata = value["metadata"].is_null() || value["metadata"].is_object();
    metadata
        && match value["type"].as_str() {
            Some("key") => text("key"),
            Some("external") => text("methodID"),
            Some("oauth") => {
                text("methodID")
                    && text("access")
                    && text("refresh")
                    && value["expires"].as_i64().is_some_and(|at| at >= 0)
            }
            _ => false,
        }
}

pub async fn create(State(host): State<Shared>, Json(input): Json<Create>) -> Reply {
    if input.integration.trim().is_empty() || !well_formed(&input.value) {
        return Err(invalid());
    }
    host.first().setup.policies.connect(&input.integration)?;
    let key = super::interactive::key(input.id, "cred")?;
    let activate = input.activate.unwrap_or(true);
    let added = host
        .persist(move |db| {
            if db.credential(&key).map_err(|_| unavailable())?.is_some() {
                let message = format!("Credential already exists: {key}");
                return Err(Failure(
                    StatusCode::CONFLICT,
                    json!({"_tag":"ConflictError","resource":key,"message":message}),
                ));
            }
            let label = input.label.as_deref().unwrap_or("default");
            db.add_credential(Some(key), &input.integration, label, input.value, activate)
                .map_err(|_| unavailable())
        })
        .await?;
    let item = &added.credential;
    let switched = added.activated.then_some(Some(item.id.as_str()));
    host.connected(&item.integration, &item.id, switched);
    Ok(Json(json!({"data":entry(item, added.activated)})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rename {
    label: String,
}

pub async fn rename(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Json(input): Json<Rename>,
) -> Result<StatusCode, Failure> {
    let id = key.clone();
    let changed = host
        .persist(move |db| {
            db.label_credential(&id, &input.label)
                .map_err(|_| unavailable())
        })
        .await?;
    if let Some(integration) = changed {
        host.connected(&integration, &key, None);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn activate(
    State(host): State<Shared>,
    Path(key): Path<String>,
) -> Result<StatusCode, Failure> {
    let id = key.clone();
    let changed = host
        .persist(move |db| db.activate_credential(&id).map_err(|_| unavailable()))
        .await?;
    if let Some(integration) = changed {
        host.switched(&integration, Some(&key));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Signs out at the provider first, then forgets the account.
pub async fn remove(
    State(host): State<Shared>,
    Path(key): Path<String>,
) -> Result<StatusCode, Failure> {
    let owner = host.clone();
    let work = async move {
        // A renewal under way would make the token to revoke obsolete.
        let turn = owner.accounts.turn(&key);
        let _turn = turn.lock().await;
        let id = key.clone();
        let found = owner
            .persist(move |db| db.credential(&id).map_err(|_| unavailable()))
            .await?;
        let Some(found) = found else {
            return Ok::<_, Failure>(());
        };
        if Method::of(&found.value) == Some(Method::Sharing) {
            chatgpt::revoke(&owner.accounts.issuer, &found.value).await;
        }
        let id = key.clone();
        let gone = owner
            .persist(move |db| db.remove_credential(&id).map_err(|_| unavailable()))
            .await?;
        if let Some(gone) = gone {
            owner.removed(&key, gone);
        }
        Ok(())
    };
    host.accounts.finish(work).await??;
    Ok(StatusCode::NO_CONTENT)
}

pub enum Plan {
    Sharing,
    /// Codex requests name the workspace they are for.
    Codex(Option<String>),
}

/// What a model request authenticates with.
pub struct Access {
    pub key: Secret,
    /// Set when the key is a ChatGPT account's token rather than an API key.
    pub plan: Option<Plan>,
    /// The conversation asking, unless the request stands alone.
    pub session: Option<Asking>,
    /// The address of the model with what the account says of it.
    pub base: Option<String>,
    /// How to ask without a key.
    pub pass: Option<Pass>,
    gateway: Option<(&'static str, String)>,
}

/// A conversation that asks a model.
#[derive(Clone)]
pub struct Asking {
    id: String,
    /// The one it works for.
    parent: Option<String>,
    /// The one whose prompts start as its own do, for the caches of providers.
    group: String,
}

impl Asking {
    async fn read(host: &Host, id: &str) -> Result<Self, Failure> {
        let own = id.to_owned();
        let origin = host.read(move |db| db.origin(&own).map_err(|_| unavailable()));
        let (parent, fork) = origin.await?;
        let id = id.to_owned();
        Ok(Self {
            group: parent.clone().or(fork).unwrap_or_else(|| id.clone()),
            parent,
            id,
        })
    }

    /// Whether it works for another one.
    pub fn child(&self) -> bool {
        self.parent.is_some()
    }

    /// What providers find their prompt cache with. They only take 64 letters.
    pub fn affinity(&self) -> &str {
        let bare = self
            .group
            .strip_prefix("ses_")
            .filter(|own| own.len() == 64);
        bare.unwrap_or(&self.group)
    }
}

impl Access {
    /// What goes with each request besides the key.
    pub fn headers(&self, provider: &str) -> Vec<(&'static str, String)> {
        let mut headers = Vec::new();
        headers.extend(self.gateway.clone());
        if let Some(own) = &self.session {
            headers.push(("x-opencode-session-id", own.id.clone()));
            for name in ["x-session-affinity", "x-session-id", "x-opencode-session"] {
                headers.push((name, own.group.clone()));
            }
            if let Some(parent) = &own.parent {
                headers.push(("x-opencode-parent-session-id", parent.clone()));
                headers.push(("x-parent-session-id", parent.clone()));
            }
            // ChatGPT finds its prompt cache with these, as with its own client.
            if self.plan.is_some() {
                headers.push(("session-id", own.group.clone()));
            }
            if matches!(self.plan, Some(Plan::Sharing)) {
                headers.push(("thread-id", own.id.clone()));
                headers.push(("x-client-request-id", own.id.clone()));
            }
        }
        match &self.plan {
            None if provider.starts_with(OPENCODE) => {
                headers.push(("x-opencode-client", "arccode".into()));
            }
            Some(Plan::Codex(workspace)) => {
                headers.push(("originator", OPENCODE.into()));
                let workspace = workspace.clone();
                headers.extend(workspace.map(|own| ("chatgpt-account-id", own)));
            }
            _ => {}
        }
        headers
    }
}

pub async fn access(
    host: &Shared,
    endpoint: &Endpoint,
    remote: &Remote,
    session: Option<&str>,
) -> Result<Access, Failure> {
    enter(host, &endpoint.provider, remote, session).await
}

/// The same for any model.
pub async fn enter(
    host: &Shared,
    provider: &str,
    remote: &Remote,
    session: Option<&str>,
) -> Result<Access, Failure> {
    let asking = match session.filter(|own| !own.is_empty()) {
        Some(id) => Some(Asking::read(host, id).await?),
        None => None,
    };
    let ready = |key: &str, plan| Access {
        key: Secret::new(key),
        plan,
        session: asking.clone(),
        base: None,
        pass: None,
        gateway: None,
    };
    let fail = |message: &str| {
        Failure(
            StatusCode::BAD_GATEWAY,
            json!({"_tag":"ProviderRequestError","providerID":provider,"reason":"authentication","message":message}),
        )
    };
    let Some(integration) = &remote.integration else {
        let key = remote.key.as_ref().ok_or_else(unavailable)?;
        return Ok(ready(key.expose(), None));
    };
    let saved = saved(host).await?;
    let account = saved
        .into_iter()
        .rfind(|item| item.integration == *integration);
    let value = account.as_ref().map(|item| &item.value);
    if host.setup.policies.integration(integration, value) {
        return Err(fail(BLOCKED));
    }
    let (api, base) = remote.reach();
    let settings = &remote.traits.settings;
    // Where to ask, and with what, once the account is known.
    let complete = |mut access: Access| {
        if let Some(base) = base.filter(|base| base.contains("${")) {
            let filled = cloud::address(api, base, value, settings);
            let filled = filled.map_err(|reason| fail(&reason))?;
            access.base = Some(filled);
        }
        let base = access.base.as_deref().or(base).unwrap_or_default();
        access.gateway = cloud::gateway(api, base, value, settings);
        Ok(access)
    };
    let program = cloud::find(integration).filter(|own| match value {
        Some(value) => own.uses(value),
        None => {
            let named = host.variables(integration);
            let key = remote.key.is_some() || named.iter().any(|name| set(name).is_some());
            !key && (own.configured(settings) || own.ambient())
        }
    });
    if let Some(own) = program {
        let mut access = complete(ready("", None))?;
        let base = access.base.as_deref().or(base).unwrap_or_default();
        let pass = own.pass(base, value, settings).await;
        access.pass = pass.map_err(|reason| fail(&reason))?;
        return Ok(access);
    }
    if integration == copilot::ID {
        let own = match value {
            Some(value) if usable(integration, value) => copilot::token(value).map(str::to_owned),
            Some(_) => return Err(fail(EXPIRED)),
            None => {
                let named = host.variables(integration);
                named.iter().find_map(|name| set(name))
            }
        };
        let token = own.ok_or_else(|| fail("Connect GitHub Copilot first"))?;
        let mut access = ready("", None);
        access.base = base.and_then(|base| copilot::address(&host.accounts.issuer, base, value));
        access.pass = Some(Pass::Bearer(Secret::new(token)));
        return Ok(access);
    }
    let Some(account) = &account else {
        return host
            .variables(integration)
            .iter()
            .find_map(|name| set(name))
            .or_else(|| remote.key.as_ref().map(|key| key.expose().to_owned()))
            .or_else(|| remote.open.then(String::new))
            .map(|key| ready(&key, None))
            .ok_or_else(|| {
                fail(&format!(
                    "Connect {} first",
                    host.integration_name(integration)
                ))
            })
            .and_then(complete);
    };
    let value = &account.value;
    let method = Method::of(value).filter(|_| remote.responses());
    match (value["type"].as_str(), method) {
        (Some("key"), _) => complete(ready(value["key"].as_str().unwrap_or_default(), None)),
        (Some("oauth"), Some(method)) => {
            let value = if due(value) {
                let worker = host.clone();
                let work = renew(worker, account.id.clone());
                host.accounts.finish(work).await??
            } else {
                Ok(account.value.clone())
            };
            let value = value.map_err(|reason| fail(&reason))?;
            if rejected(&value) {
                return Err(fail(chatgpt::EXPIRED));
            }
            let plan = if method == Method::Sharing {
                Plan::Sharing
            } else {
                Plan::Codex(value["metadata"]["accountID"].as_str().map(str::to_owned))
            };
            Ok(ready(
                value["access"].as_str().unwrap_or_default(),
                Some(plan),
            ))
        }
        _ => Err(fail("This kind of account is not supported yet")),
    }
}

fn due(value: &Value) -> bool {
    let end = value["expires"].as_i64().unwrap_or_default();
    end != 0 && end <= chatgpt::now() + MARGIN
}

/// Renews an account once for everyone waiting. The inner error is for the user.
async fn renew(host: Shared, key: String) -> Result<Result<Value, String>, Failure> {
    let turn = host.accounts.turn(&key);
    let _turn = turn.lock().await;
    let id = key.clone();
    let found = host
        .persist(move |db| db.credential(&id).map_err(|_| unavailable()))
        .await?;
    let Some(found) = found else {
        return Ok(Err(
            "This account was removed. Send your message again.".into()
        ));
    };
    let before = found.value;
    if !due(&before) {
        return Ok(Ok(before));
    }
    let Some(method) = Method::of(&before) else {
        return Ok(Err("This account changed. Send your message again.".into()));
    };
    let after = match chatgpt::renew(&host.accounts.issuer, method, &before).await {
        Renewal::Renewed(value) => value,
        // Kept without its tokens, so no other account takes over unnoticed.
        Renewal::Refused => ended(&before),
        // The current token still works for a few minutes.
        Renewal::Failed(_) if before["expires"].as_i64() > Some(chatgpt::now()) => {
            return Ok(Ok(before));
        }
        Renewal::Failed(reason) => {
            return Ok(Err(format!(
                "ChatGPT sign-in could not be renewed: {reason}"
            )));
        }
    };
    let id = key.clone();
    let value = host
        .persist(move |db| {
            db.renew_credential(&id, &before, &after)
                .map_err(|_| unavailable())
        })
        .await?;
    let Some(value) = value else {
        return Ok(Err(
            "This account was removed. Send your message again.".into()
        ));
    };
    if rejected(&value) {
        host.connected(&found.integration, &key, Some(Some(&key)));
    }
    Ok(Ok(value))
}

/// What the accounts of the user open.
struct Opened {
    connected: BTreeSet<String>,
    /// The kind of ChatGPT account, and what it says it opens when that is known.
    plan: Option<(Method, Option<Arc<Offers>>)>,
    /// Whether the account of OpenRouter only has the free models.
    limited: bool,
    /// The accounts that say where models are.
    clouds: BTreeMap<String, Value>,
}

impl Opened {
    async fn read(host: &Host) -> Result<Self, Failure> {
        let saved = saved(host).await?;
        let active = |id: &str| saved.iter().rfind(|item| item.integration == id);
        let mut connected = BTreeSet::new();
        let mut clouds = BTreeMap::new();
        for id in offered(host).into_keys() {
            let account = active(&id);
            if host
                .setup
                .policies
                .integration(&id, account.map(|item| &item.value))
            {
                continue;
            }
            let open = match account {
                Some(item) => usable(&id, &item.value),
                None => {
                    let own = cloud::find(&id);
                    host.variables(&id).iter().any(|name| set(name).is_some())
                        || own
                            .is_some_and(|own| own.ambient() || own.configured(&host.settings(&id)))
                }
            };
            if let Some(item) = account.filter(|_| cloud::find(&id).is_some()) {
                clouds.insert(id.clone(), item.value.clone());
            }
            if open {
                connected.insert(id);
            }
        }
        let plan = active("openai").and_then(|item| {
            let offers = lock(&host.accounts.offers).get(&item.id).cloned();
            Some((Method::of(&item.value)?, offers))
        });
        let limited = active(openrouter::ID).is_some_and(|item| {
            let known = lock(&host.accounts.tiers).get(&item.id).copied();
            known.unwrap_or_else(|| openrouter::told(&item.value))
        });
        Ok(Self {
            connected,
            limited,
            plan,
            clouds,
        })
    }

    /// Whether the ChatGPT account opens a model of OpenAI, whose name for it can be another one.
    fn covers(&self, listed: &Loaded, id: &str, model: &str) -> bool {
        let Some((method, offers)) = &self.plan else {
            return true;
        };
        let Some(offers) = offers else {
            // Token sharing refuses the longest thinking.
            let pro = *method == Method::Sharing && id.ends_with("-pro");
            return !pro && listed.plans.get(method).is_none_or(|plan| plan.opens(id));
        };
        let Some(speeds) = offers.get(model) else {
            return false;
        };
        let speed = id.strip_prefix(model).map(|rest| match rest {
            "-fast" => "priority",
            "-ultrafast" => "ultrafast",
            _ => rest,
        });
        speed.is_some_and(|speed| speed.is_empty() || speeds.iter().any(|own| own == speed))
    }

    fn has(&self, integration: &str) -> bool {
        self.connected.contains(integration)
    }
}

/// Models that can answer now: those without an account of their own, and those connected.
pub async fn ready(host: &Host) -> Result<Vec<Arc<Endpoint>>, Failure> {
    if offered(host).is_empty() {
        return Ok(host.models.all(&host.setup));
    }
    let opened = Opened::read(host).await?;
    let mut entries = host.models.all(&host.setup);
    let listed = host.models.catalog.current();
    let configured = host.models.configured(&host.setup.policies).len();
    let mut position = 0;
    entries.retain(|entry| {
        position += 1;
        if entry.claude {
            return opened.connected.contains(claude::ID);
        }
        let remote = entry.remote.as_ref();
        let account = remote.and_then(|remote| remote.integration.as_deref());
        let allowed = position <= configured
            || account != Some("openai")
            || remote.is_none_or(|own| opened.covers(&listed, &entry.id, own.name(entry)));
        let open = remote.is_some_and(|remote| remote.open);
        // Without credit the others are refused.
        let given = !(opened.limited && account == Some(openrouter::ID))
            || entry
                .catalog
                .as_ref()
                .is_some_and(|own| own.free && own.tools);
        // A model is only shown when its whole address is known.
        let reached = remote.is_none_or(|own| {
            let (api, base) = own.reach();
            base.is_none_or(|base| {
                let account = account.and_then(|id| opened.clouds.get(id));
                !base.contains("${")
                    || cloud::address(api, base, account, &own.traits.settings).is_ok()
            })
        });
        allowed && given && reached && (open || account.is_none_or(|id| opened.has(id)))
    });
    Ok(entries)
}

/// Those that make images and videos or sort content, that can be used now. Newest first.
pub async fn makers(host: &Host) -> Result<Vec<Arc<Maker>>, Failure> {
    let listed = host.models.catalog.current();
    if listed.makers.is_empty() {
        return Ok(vec![]);
    }
    let opened = Opened::read(host).await?;
    let usable = |own: &&Arc<Maker>| {
        let plan = match &opened.plan {
            Some((method, _)) if own.provider == "openai" => match listed.plans.get(method) {
                Some(plan) if !plan.listed.is_empty() => plan.listed.contains(&own.id),
                // What Codex draws with.
                _ => *method != Method::Sharing && own.id == "gpt-image-2",
            },
            _ => true,
        };
        let given = !opened.limited || own.provider != openrouter::ID || own.free;
        plan && given
            && opened.has(&own.provider)
            && !host.setup.policies.denies(Action::Provider, &own.provider)
    };
    Ok(listed.makers.iter().filter(usable).cloned().collect())
}

/// The model of a new conversation when none is chosen.
pub async fn preferred(host: &Host) -> Result<Arc<Endpoint>, Failure> {
    usual(host).await?.ok_or_else(|| {
        failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "ServiceUnavailableError",
            "Connect a provider first",
        )
    })
}

/// The configured model or the last one used when it works, or the first that does.
pub async fn usual(host: &Host) -> Result<Option<Arc<Endpoint>>, Failure> {
    let ready = ready(host).await?;
    if let Some((provider, id)) = &host.setup.model {
        let chosen = ready
            .iter()
            .find(|entry| entry.provider == *provider && entry.id == *id);
        if chosen.is_some() {
            return Ok(chosen.cloned());
        }
    }
    let recent = if host.models.catalog.enabled() {
        host.read(|db| db.recent_model().map_err(|_| unavailable()))
            .await?
    } else {
        None
    };
    let recent = recent.and_then(|model| {
        let same = |entry: &&Arc<Endpoint>| {
            model["providerID"] == entry.provider.as_str() && model["id"] == entry.id.as_str()
        };
        ready.iter().find(same)
    });
    // What the user pays for comes before what is given away.
    let paid = |entry: &&Arc<Endpoint>| !entry.catalog.as_ref().is_some_and(|own| own.free);
    let first = ready.iter().find(paid).or(ready.first());
    Ok(recent.or(first).cloned())
}
