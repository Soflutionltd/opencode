//! Supervised, loopback-only server. The parent owns a private input pipe.
#![forbid(unsafe_code)]
mod access;
mod accounts;
mod agents;
mod api;
mod aside;
mod attach;
mod attached;
mod auth;
mod automations;
mod awake;
mod binders;
mod blobs;
mod browser;
mod builtin;
mod cage;
mod catalog;
mod chatgpt;
mod claude;
mod clients;
mod cloud;
mod codemode;
mod commands;
mod compaction;
mod compare;
mod config;
mod connect;
mod copilot;
mod desktop;
mod edits;
mod events;
mod extensions;
mod files;
mod forms;
mod generate;
mod goals;
mod guidance;
mod hinted;
mod identity;
mod inputs;
mod interactive;
mod jobs;
mod library;
mod limits;
mod live;
mod lives;
mod loopback;
mod mcp;
mod media;
mod message;
mod moves;
mod nearby;
mod notices;
mod openrouter;
mod operations;
mod own;
mod passing;
mod peers;
mod permissions;
mod persistent;
mod phones;
mod plans;
mod pocket;
mod points;
mod policies;
mod previews;
mod projects;
mod question;
mod reach;
mod read;
mod recall;
mod relay;
mod remarks;
mod remote;
mod revert;
mod service;
mod shell;
mod skills;
mod snapshots;
mod spent;
mod statistics;
mod studio;
mod suggestion;
mod tasks;
mod terminal;
mod titles;
mod transcripts;
mod usage;
mod variants;
mod vcs;
mod watches;
mod websearch;
mod weight;
mod workspace;
mod worktrees;

use arccode_server::Store;
use auth::Auth;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use shell::locked;
use std::{
    io::{self, BufRead, Read, Write},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
};

type Reply = Result<Json<Value>, Failure>;
type Task = Box<dyn FnOnce(&mut Store) + Send>;
struct Host {
    auth: Arc<Auth>,
    phones: Arc<phones::Phones>,
    statistics: Arc<statistics::Statistics>,
    limits: Arc<limits::Limits>,
    project: String,
    /// Where the folder is in its project, when any folder can be opened.
    checkout: Option<projects::Checkout>,
    /// The other folders. Only the first one has them.
    places: projects::Places,
    feed: events::Feed,
    forms: forms::Forms,
    terminals: Arc<terminal::Terminals>,
    /// Those that outlast this service. Only the first folder has them.
    persistent: Option<Arc<persistent::Terminals>>,
    models: Arc<generate::Models>,
    accounts: Arc<connect::Accounts>,
    interactive: Option<Arc<tokio::sync::Mutex<interactive::StateMap>>>,
    sources: Vec<extensions::Source>,
    /// Set when the built-in tools are on.
    tools: Option<arccode_tools::Root>,
    access: access::Settings,
    /// What its configuration files set.
    setup: config::Setup,
    /// Set with the tools.
    mcp: Option<Arc<mcp::Servers>>,
    shells: Arc<shell::Shells>,
    timers: Arc<automations::Timers>,
    works: Arc<studio::Works>,
    searches: Arc<websearch::Searches>,
    library: Arc<library::Library>,
    browsers: Arc<browser::Browsers>,
    snapshots: Arc<snapshots::Snapshots>,
    /// Of its files, for searches.
    names: Arc<files::Index>,
    plugins: tokio::sync::OnceCell<Vec<Value>>,
    /// The variables that commands of a session run with, when a client gave them.
    surroundings: Arc<shell::Surroundings>,
    epoch: String,
    reach: reach::Reach,
    jobs: mpsc::Sender<Task>,
}
type Shared = Arc<Host>;
struct Failure(StatusCode, Value);
impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}
fn failure(status: StatusCode, tag: &str, message: &str) -> Failure {
    Failure(status, json!({"_tag":tag,"message":message}))
}
fn page_response(messages: Vec<Value>, cursor: Value) -> Json<Value> {
    Json(Value::Object(serde_json::Map::from_iter([
        ("data".into(), Value::Array(messages)),
        ("cursor".into(), cursor),
    ])))
}
fn unavailable() -> Failure {
    failure(
        StatusCode::SERVICE_UNAVAILABLE,
        "ServiceUnavailableError",
        "Storage unavailable",
    )
}
fn invalid() -> Failure {
    failure(
        StatusCode::BAD_REQUEST,
        "InvalidRequestError",
        "Invalid request",
    )
}
fn denied() -> Failure {
    failure(
        StatusCode::UNAUTHORIZED,
        "UnauthorizedError",
        "Authentication required",
    )
}

impl Host {
    // A saturated read queue must never discard an admitted step or its result.
    async fn persist<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut Store) -> Result<T, Failure> + Send + 'static,
    ) -> Result<T, Failure> {
        let (reply, rx) = oneshot::channel();
        self.jobs
            .send(Box::new(move |store| {
                let _ = reply.send(action(store));
            }))
            .await
            .map_err(|_| unavailable())?;
        rx.await.map_err(|_| unavailable())?
    }

    async fn read<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut Store) -> Result<T, Failure> + Send + 'static,
    ) -> Result<T, Failure> {
        let (reply, rx) = oneshot::channel();
        // A busy disk makes the queue long for a moment, which must not end a reply under way.
        self.jobs
            .send(Box::new(move |store| {
                if !reply.is_closed() {
                    let _ = reply.send(action(store));
                }
            }))
            .await
            .map_err(|_| unavailable())?;
        rx.await.map_err(|_| unavailable())?
    }
}

async fn guard(State(host): State<Shared>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let redeem = req.method() == axum::http::Method::GET
        && req
            .uri()
            .path()
            .strip_prefix("/auth/connect/")
            .is_some_and(valid_code);
    let refused = if !host.reach.allows(headers) || req.uri().authority().is_some() {
        Some(failure(
            StatusCode::FORBIDDEN,
            "ForbiddenError",
            "Local client required",
        ))
    } else {
        let known = host.auth.authorized(
            headers,
            host.interactive.is_some()
                || !req.uri().path().starts_with("/api/experimental/generate"),
        );
        let ticket = || {
            terminal::ticket_request(&host, &req)
                .or_else(|| persistent::admitted(&host, &req))
                .or_else(|| mcp::hosted::admitted(&host, &req))
        };
        if redeem || ticket().unwrap_or(known.is_some()) {
            reach::refused(&host, &req, known)
        } else {
            Some(denied())
        }
    };
    let mut response = match refused {
        Some(refused) => refused.into_response(),
        None => legible(next.run(req).await).await,
    };
    let headers = response.headers_mut();
    for (name, value) in [
        ("cache-control", "no-store"),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("referrer-policy", "no-referrer"),
        (
            "permissions-policy",
            "camera=(), microphone=(), geolocation=()",
        ),
    ] {
        headers
            .entry(name)
            .or_insert(axum::http::HeaderValue::from_static(value));
    }
    response
}

/// What the framework says about a request it cannot read, as clients read errors.
async fn legible(response: Response) -> Response {
    let plain = response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|kind| kind.as_bytes().starts_with(b"text/plain"));
    let wrong = matches!(
        response.status(),
        StatusCode::BAD_REQUEST
            | StatusCode::UNPROCESSABLE_ENTITY
            | StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    if !plain || !wrong {
        return response;
    }
    let text = axum::body::to_bytes(response.into_body(), 64 * 1024).await;
    let text = text.unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    failure(StatusCode::BAD_REQUEST, "InvalidRequestError", &text).into_response()
}

fn valid_code(code: &str) -> bool {
    code.len() == 22
        && code
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

async fn connect(
    State(host): State<Shared>,
    Path(code): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Failure> {
    if !valid_code(&code) {
        return Err(denied());
    }
    if let Some(refused) = reach::denied(&host) {
        return Err(refused);
    }
    if headers
        .get(header::ACCEPT)
        .is_some_and(|a| a.to_str().is_ok_and(|s| s.contains("text/html")))
    {
        // There is no page to show. Do not consume a pairing code on navigation.
        return Err(failure(
            StatusCode::NOT_ACCEPTABLE,
            "InvalidRequestError",
            "JSON client required",
        ));
    }
    let token = host.auth.redeem(&code, Instant::now()).ok_or_else(denied)?;
    Ok(Json(json!({"token":token})).into_response())
}

async fn pair(State(host): State<Shared>) -> Reply {
    if let Some(refused) = reach::denied(&host) {
        return Err(refused);
    }
    let code = host.auth.issue(Instant::now()).ok_or_else(unavailable)?;
    Ok(Json(json!({"code":code,"expires_in":auth::LIFETIME})))
}
async fn info(State(host): State<Shared>) -> Json<Value> {
    Json(
        json!({"version":env!("CARGO_PKG_VERSION"),"pid":std::process::id(),
      "hostname":rustix::system::uname().nodename().to_str().ok().filter(|own| !own.is_empty()),
      "urls":host.reach.urls(),"paths":{"tmp":std::env::temp_dir()},
      "capabilities":{"persistentPty":host.persistent.is_some(),"readOnly":host.interactive.is_none()}}),
    )
}

async fn unsupported(method: axum::http::Method, uri: axum::http::Uri) -> Failure {
    failure(
        StatusCode::NOT_IMPLEMENTED,
        "UnsupportedOperation",
        &format!("ArcCode does not support {method} {}", uri.path()),
    )
}

fn terminal_routes() -> Router<Shared> {
    Router::new()
        .route("/api/pty", get(terminal::list).post(terminal::create))
        .route(
            "/api/pty/{key}",
            get(terminal::get)
                .put(terminal::update)
                .delete(terminal::remove),
        )
        .route("/api/pty/{key}/connect-token", post(terminal::token))
        .route("/api/pty/{key}/connect", get(terminal::connect))
}

fn persistent_routes() -> Router<Shared> {
    Router::new()
        .route(
            "/api/experimental/session/{session}/terminal",
            get(persistent::list).post(persistent::create),
        )
        .route(
            "/api/experimental/session/{session}/terminal/read",
            get(persistent::read),
        )
        .route(
            "/api/experimental/persistent-pty/shutdown",
            post(persistent::shutdown),
        )
        .route(
            "/api/experimental/persistent-pty/handoff",
            post(persistent::handoff),
        )
        .route(
            "/api/experimental/persistent-pty/{key}",
            get(persistent::get)
                .put(persistent::update)
                .delete(persistent::remove),
        )
        .route(
            "/api/experimental/persistent-pty/{key}/snapshot",
            get(persistent::snapshot),
        )
        .route(
            "/api/experimental/persistent-pty/{key}/connect-token",
            post(persistent::token),
        )
        .route(
            "/api/experimental/persistent-pty/{key}/connect",
            get(persistent::connect),
        )
}

fn router(host: Shared) -> Router {
    routes(&host)
        .layer(middleware::from_fn_with_state(host.clone(), guard))
        .with_state(host)
}

/// Everything the service does, for who already signed in.
fn routes(host: &Shared) -> Router<Shared> {
    let router =
        if host.terminals.enabled || host.others().iter().any(|item| item.terminals.enabled) {
            terminal_routes()
        } else {
            Router::new()
        };
    let router = if host.persistent.is_some() {
        router.merge(persistent_routes())
    } else {
        router
    };
    let router = if host.interactive.is_some() {
        router
            .route("/api/shell", get(shell::list))
            .route("/api/shell/{id}", get(shell::get).delete(shell::remove))
            .route("/api/shell/{id}/output", get(shell::output))
            .route("/api/event", get(events::subscribe))
            .route("/api/experimental/phone", get(phones::list))
            .route("/api/experimental/phone/home", get(phones::home))
            .route(
                "/api/experimental/phone/session/{session}/btw",
                post(aside::btw),
            )
            .route("/api/experimental/phone/setup", get(pocket::setup))
            .route("/api/experimental/phone/code", post(phones::code))
            .route(
                "/api/experimental/phone/session/{session}",
                axum::routing::patch(edits::tidy),
            )
            .route(
                "/api/experimental/phone/session/{session}/guard",
                post(pocket::guard),
            )
            .route(
                "/api/experimental/phone/session/{session}/project",
                post(pocket::rehome),
            )
            .route(
                "/api/experimental/phone/project/{project}/files",
                get(pocket::files),
            )
            .route(
                "/api/experimental/phone/project/{project}/branch",
                get(pocket::branch),
            )
            .route(
                "/api/experimental/phone/project/{project}/copy",
                post(pocket::copy),
            )
            .route(
                "/api/experimental/phone/away",
                axum::routing::put(phones::away),
            )
            .route(
                "/api/experimental/phone/{id}",
                axum::routing::delete(phones::remove),
            )
            .route(
                "/api/experimental/statistics",
                get(statistics::show)
                    .put(statistics::choose)
                    .delete(statistics::erase),
            )
            .route("/api/plugin", get(extensions::list))
            .route("/api/plugin/gui", get(extensions::gui))
            .route("/api/plugin/check", post(extensions::check))
            .route("/api/plugin/update", post(extensions::update))
            .route(
                "/api/rpc/{rpc}/{method}",
                post(extensions::call).layer(DefaultBodyLimit::max(browser::BODY)),
            )
            .route("/api/experimental/job", get(jobs::list))
            .route("/api/experimental/job/{id}/cancel", post(jobs::cancel))
            .route("/api/experimental/flag", get(jobs::flags))
            .route(
                "/api/experimental/automation",
                get(automations::list).post(automations::make),
            )
            .route(
                "/api/experimental/automation/{automation}",
                get(automations::get)
                    .patch(automations::edit)
                    .delete(automations::remove),
            )
            .route(
                "/api/experimental/automation/{automation}/{order}",
                post(automations::order),
            )
            .route("/api/experimental/usage/limits", get(jobs::limits))
            .route("/api/experimental/location/scratch", post(jobs::scratch))
            .route("/api/config/shell", get(jobs::shells))
            .route(
                "/api/project/{project}",
                axum::routing::patch(read::update_project),
            )
            .route("/api/model", get(desktop::models))
            .route("/api/model/default", get(desktop::preferred))
            .route("/api/config", get(config::shown::get))
            .route(
                "/api/experimental/config",
                axum::routing::patch(config::shown::update),
            )
            .route("/api/reference", get(config::shown::references))
            .route(
                "/api/experimental/migration/v1",
                get(config::shown::migration),
            )
            .route("/api/agent", get(agents::list))
            .route("/api/agent/{id}", get(agents::one))
            .route("/api/command", get(commands::list))
            .route("/api/skill", get(skills::list))
            .route(
                "/api/experimental/skill/{skill}/file/{*file}",
                get(skills::file),
            )
            .route(
                "/api/experimental/session/{session}/skill",
                post(skills::activate),
            )
            .route("/api/location", get(files::location))
            .route("/api/location/reload", post(projects::reload))
            .route(
                "/api/worktree",
                get(worktrees::list)
                    .post(worktrees::create)
                    .delete(worktrees::remove),
            )
            .route("/api/worktree/refresh", post(worktrees::refresh))
            .route("/api/fs/list", get(files::list))
            .route("/api/fs/find", get(files::find))
            .route("/api/fs/read/{*path}", get(files::read))
            .route(
                "/api/experimental/fs/write",
                post(files::write).layer(DefaultBodyLimit::disable()),
            )
            .route(
                "/api/experimental/fs/watch",
                post(files::watch).delete(files::unwatch),
            )
            .route("/api/vcs", get(vcs::info))
            .route("/api/vcs/init", post(vcs::init))
            .route("/api/vcs/base", get(vcs::base))
            .route("/api/vcs/status", get(vcs::status))
            .route("/api/vcs/branch", get(vcs::branches))
            .route("/api/vcs/diff", get(vcs::diff))
            .route("/api/experimental/vcs/change", post(vcs::blocks::change))
            .route(
                "/api/experimental/vcs/bring",
                get(vcs::bring::state).post(vcs::bring::act),
            )
            .route("/api/experimental/vcs/pull", get(vcs::pull::state))
            .route(
                "/api/experimental/session/{session}/pull/fix",
                post(vcs::pull::fix),
            )
            .route("/api/experimental/library", get(library::home))
            .route("/api/experimental/library/items", get(library::list))
            .route("/api/experimental/library/item", get(library::item))
            .route(
                "/api/experimental/library/figures",
                get(library::figures::show),
            )
            .route(
                "/api/experimental/library/folders",
                post(library::folders::change),
            )
            .route(
                "/api/experimental/library/installed",
                get(library::installed::list)
                    .post(library::installed::add)
                    .patch(library::installed::switch)
                    .delete(library::installed::remove),
            )
            .route(
                "/api/experimental/library/installed/files",
                get(library::files::show),
            )
            .route("/api/mcp", get(mcp::list))
            .route("/api/experimental/mcp-looks", get(mcp::known::list))
            .route(
                "/api/experimental/connections",
                get(mcp::accounts::list).post(mcp::accounts::create),
            )
            .route(
                "/api/experimental/connections/services",
                get(mcp::accounts::services),
            )
            .route(
                "/api/experimental/connections/{account}",
                axum::routing::patch(mcp::accounts::edit).delete(mcp::accounts::delete),
            )
            .route(
                "/api/experimental/connections/{account}/sign-in",
                post(mcp::accounts::sign_in),
            )
            .route(
                "/api/experimental/connectors/{connector}",
                get(mcp::details::show).patch(mcp::details::choose),
            )
            .route(
                "/api/experimental/connectors/{connector}/used",
                get(mcp::details::used),
            )
            .route(mcp::hosted::PATH, get(mcp::hosted::connect))
            .route(
                "/api/experimental/client-mcp/token",
                post(mcp::hosted::token),
            )
            .route("/api/mcp/resource", get(mcp::catalog))
            .route(
                "/api/experimental/mcp/{server}",
                axum::routing::put(mcp::add).delete(mcp::remove),
            )
            .route("/api/experimental/mcp/{server}/connect", post(mcp::connect))
            .route(
                "/api/experimental/mcp/{server}/disconnect",
                post(mcp::disconnect),
            )
            .route("/api/permission/request", get(permissions::waiting))
            .route("/api/permission/saved", get(access::list))
            .route("/api/form", get(forms::waiting))
            .route(
                "/api/session/{session}/form",
                get(forms::list).post(forms::create),
            )
            .route(
                "/api/session/{session}/form/{form}",
                get(forms::get).delete(forms::cancel),
            )
            .route(
                "/api/session/{session}/form/{form}/reply",
                post(forms::reply),
            )
            .route(
                "/api/permission/saved/{id}",
                axum::routing::patch(access::update).delete(access::remove),
            )
            .route("/api/websearch", post(websearch::query))
            .route("/api/websearch/provider", get(websearch::providers))
            .route("/api/integration", get(connect::list))
            .route("/api/integration/{integration}", get(connect::one))
            .route(
                "/api/integration/{integration}/connect/key",
                post(connect::key),
            )
            .route(
                "/api/integration/{integration}/connect/external",
                post(connect::external),
            )
            .route(
                "/api/integration/{integration}/connect/oauth",
                post(connect::sign_in),
            )
            .route(
                "/api/integration/{integration}/connect/oauth/{attempt}",
                get(connect::status).delete(connect::cancel),
            )
            .route(
                "/api/integration/{integration}/connect/oauth/{attempt}/complete",
                post(connect::complete),
            )
            .route(
                "/api/credential",
                get(connect::credentials).post(connect::create),
            )
            .route(
                "/api/credential/{id}",
                axum::routing::patch(connect::rename).delete(connect::remove),
            )
            .route("/api/credential/{id}/activate", post(connect::activate))
            .route("/api/provider", get(accounts::list))
            .route("/api/provider/{provider}", get(accounts::one))
            .route(
                "/api/session",
                get(read::sessions).post(interactive::create),
            )
            .route("/api/session/active", get(interactive::active))
            .route(
                "/api/experimental/session/{session}/instructions/entries",
                get(attached::list),
            )
            .route(
                "/api/experimental/session/{session}/instructions/entries/{key}",
                axum::routing::put(attached::put).delete(attached::remove),
            )
            .route(
                "/api/experimental/session/{session}/skills",
                get(attached::pinned).put(attached::pin),
            )
            .route("/api/experimental/session/finished", get(read::finished))
            .route("/api/experimental/session/previews", get(previews::list))
            .route("/api/experimental/session/pulls", get(vcs::pull::opened))
            .route(
                "/api/experimental/session/{session}/pulls/settled",
                post(vcs::pull::settle),
            )
            .route(
                "/api/experimental/binder",
                get(binders::list).post(binders::create).put(binders::place),
            )
            .route(
                "/api/experimental/binder/{binder}",
                axum::routing::patch(binders::edit).delete(binders::remove),
            )
            .route(
                "/api/experimental/point",
                get(points::list).post(points::answers),
            )
            .route(
                "/api/experimental/point/{point}",
                axum::routing::put(points::put_aside).delete(points::dismiss),
            )
            .route(
                "/api/experimental/point/{point}/answer",
                post(points::answer),
            )
            .route(
                "/api/session/{session}",
                axum::routing::patch(edits::update).delete(operations::remove),
            )
            .route("/api/session/{session}/view", post(edits::view))
            .route("/api/session/{session}/agent", post(agents::change))
            .route("/api/session/{session}/model", post(agents::change_model))
            .route(
                "/api/experimental/session/{session}/plan",
                get(plans::state).put(plans::change).delete(plans::discard),
            )
            .route(
                "/api/experimental/session/{session}/plan/start",
                post(plans::start),
            )
            .route(
                "/api/experimental/session/{session}/suggestion",
                get(suggestion::next).post(suggestion::next),
            )
            .route(
                "/api/experimental/session/{session}/access",
                axum::routing::put(access::accept),
            )
            .route(
                "/api/experimental/session/{session}/tasks",
                get(tasks::state).delete(tasks::clear),
            )
            .route(
                "/api/experimental/session/{session}/compare",
                get(compare::state)
                    .post(compare::start)
                    .delete(compare::clear)
                    .layer(DefaultBodyLimit::max(attach::BODY)),
            )
            .route(
                "/api/experimental/session/{session}/compare/keep",
                post(compare::choose),
            )
            .route(
                "/api/experimental/session/{session}/review",
                get(remarks::state)
                    .post(remarks::start)
                    .delete(remarks::clear),
            )
            .route(
                "/api/experimental/session/{session}/review/fix",
                post(remarks::fix),
            )
            .route(
                "/api/experimental/session/{session}/review/{remark}",
                axum::routing::delete(remarks::dismiss),
            )
            .route(
                "/api/session/{session}/prompt",
                post(interactive::prompt).layer(DefaultBodyLimit::max(attach::BODY)),
            )
            .route(
                "/api/session/{session}/command",
                post(commands::run).layer(DefaultBodyLimit::max(attach::BODY)),
            )
            .route("/api/session/{session}/compact", post(interactive::compact))
            .route("/api/session/{session}/fork", post(operations::fork))
            .route(
                "/api/session/{session}/environment",
                axum::routing::put(aside::environment),
            )
            .route("/api/session/{session}/context", get(aside::context))
            .route(
                "/api/experimental/session/{session}/context/usage",
                get(weight::usage),
            )
            .route(
                "/api/experimental/session/{session}/context/raw",
                get(weight::raw),
            )
            .route("/api/session/{session}/synthetic", post(aside::synthetic))
            .route(
                "/api/session/{session}/generate",
                post(aside::generate).layer(DefaultBodyLimit::max(attach::BODY)),
            )
            .route("/api/experimental/session/stats", get(aside::stats))
            .route("/api/experimental/spent", get(spent::show))
            .route("/api/experimental/limits", get(limits::show))
            .route(
                "/api/experimental/session/import",
                post(transcripts::import).layer(DefaultBodyLimit::max(transcripts::BODY)),
            )
            .route(
                "/api/experimental/session/{session}/export",
                get(transcripts::export),
            )
            .route(
                "/api/experimental/session/{session}/asset",
                get(transcripts::assets),
            )
            .route("/api/session/{session}/move", post(moves::ask))
            .route("/api/session/{session}/diff", get(revert::diff))
            .route(
                "/api/session/{session}/revert",
                axum::routing::delete(revert::clear),
            )
            .route("/api/session/{session}/revert/stage", post(revert::stage))
            .route("/api/session/{session}/revert/commit", post(revert::commit))
            .route("/api/session/{session}/shell", post(shell::typed))
            .route("/api/session/{session}/background", post(shell::background))
            .route(
                "/api/session/{session}/inbox/{message}",
                axum::routing::patch(operations::redeliver).delete(operations::cancel),
            )
            .route(
                "/api/session/{session}/interrupt",
                post(interactive::interrupt),
            )
            .route(
                "/api/experimental/session/{session}/wait",
                post(interactive::wait),
            )
            .route(
                "/api/session/{session}/permission",
                get(permissions::list).post(permissions::create),
            )
            .route(
                "/api/session/{session}/permission/{request}",
                get(permissions::get),
            )
            .route(
                "/api/session/{session}/permission/{request}/reply",
                post(permissions::reply),
            )
    } else {
        Router::new()
            .route("/api/session", get(read::sessions))
            .route("/api/session/active", get(unsupported))
    };
    router
        .route("/api/info", get(info))
        .route("/api/pair", post(pair))
        .route(
            "/auth/connect/{code}",
            get(connect).head(|| async { StatusCode::METHOD_NOT_ALLOWED }),
        )
        .route("/api/experimental/space/sync", post(read::sync))
        .route("/api/experimental/generate/text", post(generate::text))
        .route("/api/experimental/generate", post(generate::text))
        .route("/api/project", get(read::projects))
        .route("/api/experimental/media/{hash}", get(media::get))
        .route("/api/experimental/blob", get(blobs::list))
        .route("/api/experimental/blob/{id}", get(blobs::one))
        .route("/api/experimental/blob/{id}/content", get(blobs::content))
        .route("/api/session/{session}", get(read::session))
        .route("/api/session/{session}/inbox", get(message::inbox))
        .route("/api/session/{session}/message", get(message::list))
        .route(
            "/api/session/{session}/message/{message}",
            get(message::one),
        )
        .fallback(unsupported)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    database: PathBuf,
    #[serde(rename = "dataDir")]
    data_dir: PathBuf,
    /// Where the folders it makes for conversations go, by default with its data.
    #[serde(rename = "foldersDir")]
    folders_dir: Option<PathBuf>,
    password: String,
    #[serde(default, rename = "localModels")]
    local_models: Vec<generate::Endpoint>,
    /// Adds the models of models.dev, used through the accounts the user connects.
    catalog: Option<catalog::Launch>,
    /// Offers skills and MCP servers to install.
    library: Option<library::Launch>,
    /// Adds the models of the Claude Code program the user signed in to.
    claude: Option<claude::Launch>,
    /// Runs the terminals of the conversations in a program of their own.
    terminals: Option<persistent::Launch>,
    interactive: Option<interactive::Profile>,
    /// A port of this computer that stands in for OpenAI's sign-in, for fixtures.
    #[serde(rename = "signInPort")]
    sign_in_port: Option<std::num::NonZeroU16>,
    /// The same for the services that search the web.
    #[serde(rename = "searchPort")]
    search_port: Option<std::num::NonZeroU16>,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    if let Err(stage) = run().await {
        eprintln!("ArcCode server failed at {stage}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Import {
    /// The database and the files of the main server.
    database: PathBuf,
    files: PathBuf,
    /// The folder of the new profile.
    data_dir: PathBuf,
    /// Whether the main server will not run on this data again.
    #[serde(default)]
    take_over: bool,
}

/// Copies the conversations of the main server, says what came, and ends.
fn import(input: &str) -> Result<(), &'static str> {
    let asked: Import = serde_json::from_str(input).map_err(|_| "configuration")?;
    let done = arccode_server::import::import(
        &asked.database,
        &asked.files,
        &asked.data_dir,
        asked.take_over,
    );
    let answer = match &done {
        Ok(imported) => json!({"imported":imported}),
        Err(refused) => json!({"error":refused.to_string()}),
    };
    println!("{answer}");
    done.map(|_| ()).map_err(|_| "import")
}

/// An application of macOS starts with 256 open files. Each connection, conversation and command
/// takes a few, so several projects would run out of them.
#[cfg(unix)]
fn widen() {
    use rustix::process::{Resource, getrlimit, setrlimit};
    const WANTED: u64 = 10_240;
    let mut limit = getrlimit(Resource::Nofile);
    if limit.current.is_none_or(|own| own >= WANTED) {
        return;
    }
    limit.current = Some(limit.maximum.map_or(WANTED, |most| most.min(WANTED)));
    if let Err(error) = setrlimit(Resource::Nofile, limit) {
        eprintln!("ArcCode could not raise its limit of open files: {error}");
    }
}

async fn run() -> Result<(), &'static str> {
    #[cfg(unix)]
    widen();
    let mode = std::env::args_os().nth(1);
    if mode.as_deref() == Some(std::ffi::OsStr::new("--workspace")) {
        return workspace::supervise();
    }
    if mode.as_deref() == Some(std::ffi::OsStr::new("--version")) {
        return writeln!(io::stdout(), "{}", env!("CARGO_PKG_VERSION")).map_err(|_| "output");
    }
    let mut service = None;
    let mut input = String::new();
    if mode.as_deref() == Some(std::ffi::OsStr::new("serve")) {
        let given = std::env::args().skip(2).collect::<Vec<_>>();
        let Some(("--service", options)) = given.split_first().map(|(a, b)| (a.as_str(), b)) else {
            return Err("unknown mode");
        };
        let Some(mut own) = service::begin(options).await? else {
            return Ok(());
        };
        input = std::mem::take(&mut own.launch);
        input.push('\n');
        service = Some(own);
    } else {
        // No implicit database discovery, password in process arguments or credentials on stdout.
        io::stdin()
            .lock()
            .take(16385)
            .read_line(&mut input)
            .map_err(|_| "input")?;
    }
    if !input.ends_with('\n') || input.len() > 16384 {
        return Err("configuration");
    }
    if mode.as_deref() == Some(std::ffi::OsStr::new("--terminal-service")) {
        return workspace::terminals(input).await;
    }
    if mode.as_deref() == Some(std::ffi::OsStr::new("--import")) {
        return import(&input);
    }
    let inspect = mode.as_deref() == Some(std::ffi::OsStr::new("--inspect"));
    if mode.is_some() && !inspect && service.is_none() {
        return Err("unknown mode");
    }
    let mut start: Start = serde_json::from_str(&input).map_err(|_| "configuration")?;
    // A diagnostic must never resume queued prompts, spawn tools or touch a project database.
    let _scratch = if inspect {
        let directory = tempfile::tempdir().map_err(|_| "diagnostic storage")?;
        start.data_dir = directory
            .path()
            .canonicalize()
            .map_err(|_| "diagnostic storage")?;
        start.database = start.data_dir.join("interactive.sqlite");
        start.folders_dir = None;
        let project = start
            .interactive
            .as_mut()
            .ok_or("interactive diagnostic required")?;
        project.terminal = false;
        Some(directory)
    } else {
        None
    };
    drop(input);
    if !start.database.is_absolute()
        || (start.interactive.is_none() && !start.database.is_file())
        || start.password.len() < 32
        || start.password.len() > 256
        || start.password.chars().any(char::is_control)
    {
        return Err("configuration");
    }
    let auth = Auth::new(&start.password);
    let live = start.interactive.is_some();
    let listed = start
        .catalog
        .filter(|_| live)
        .map(|launch| catalog::Catalog::open(&launch, &start.data_dir));
    if start
        .claude
        .as_ref()
        .is_some_and(|own| !live || !own.valid())
    {
        return Err("Claude Code");
    }
    let mut models = generate::Models::new(start.local_models, listed.unwrap_or_default())?;
    if !live
        && models
            .entries
            .iter()
            .any(|entry| entry.client.is_some() || entry.remote.is_some() || entry.stream)
    {
        return Err("interactive profile required");
    }
    let mut group = std::collections::BTreeMap::new();
    let mut sources = Vec::new();
    let mut tools = None;
    let mut settings = mcp::Settings::default();
    let mut access = access::Settings::default();
    let mut setup = config::Setup::default();
    let mut outputs = PathBuf::new();
    let mut directory = PathBuf::new();
    let mut terminals = terminal::Terminals::default();
    let mut opener = None;
    let mut place = None;
    let mut store = if let Some(profile) = start.interactive {
        if models.entries.is_empty() && !models.catalog.enabled() && start.claude.is_none() {
            return Err("no configured models");
        }
        terminals.enabled = profile.terminal;
        directory = profile.directory.canonicalize().map_err(|_| "project")?;
        outputs = start.data_dir.join("shell");
        tools = profile
            .tools
            .then(|| builtin::root(&directory, &start.data_dir, outputs.join("global")));
        if !profile.tools && !profile.mcp.is_empty() {
            return Err("MCP servers require the built-in tools");
        }
        if profile.open && !profile.projects.is_empty() {
            return Err("projects are either listed or opened");
        }
        let shared = projects::Common {
            launch: profile.config,
            control: profile.control,
            policies: profile.policies,
            inspect,
        };
        let (permissions, servers) = (profile.permissions.clone(), profile.mcp.clone());
        let loaded = shared.load(&directory, permissions, servers)?;
        setup = loaded.setup;
        // Any folder is opened as the others, this one too.
        if !inspect
            && (!profile.open
                || shared
                    .control
                    .as_ref()
                    .is_some_and(|control| control.direct.is_some()))
        {
            settings = loaded.mcp;
        }
        if !inspect && !profile.open {
            sources = extensions::sources(&profile.extensions, &setup.policies)?;
        }
        if (!profile.extensions.is_empty()
            || profile
                .projects
                .iter()
                .any(|project| !project.extensions.is_empty()))
            && !models.catalog.enabled()
            && start.claude.is_none()
            && !models
                .entries
                .iter()
                .any(|endpoint| endpoint.client.is_none() && !endpoint.stream)
        {
            return Err("plugins require a tool-capable local model");
        }
        group = projects::prepare(profile.projects, &directory, &start.data_dir, &shared)?;
        let policies = setup.policies.clone();
        access = access::Settings::new(loaded.permissions, shared.control.clone(), policies)?;
        let bindings = accounts::bindings(&models);
        if profile.open {
            let data = &start.data_dir;
            let store = Store::interactive_open(&start.database, data, &bindings);
            let mut store = store.map_err(|_| "native project database or account binding")?;
            let real = data.canonicalize().map_err(|_| "project storage")?;
            let folders = match &start.folders_dir {
                Some(folders) => folders.canonicalize().map_err(|_| "folders")?,
                None => real.clone(),
            };
            let found = identity::find(&directory, &folders).await;
            // Nobody listens yet to what this changes.
            store.resolve_project(&found).map_err(|_| "project")?;
            let checkout = projects::Checkout::new(&directory, &found);
            place = Some((found.id, checkout));
            opener = Some(Arc::new(projects::Opener {
                common: shared,
                extensions: profile.extensions,
                terminal: profile.terminal,
                tools: profile.tools,
                mcp: profile.mcp,
                permissions: profile.permissions,
                data: real,
                folders,
                outputs: outputs.clone(),
            }));
            store
        } else {
            projects::open(
                &group,
                &start.database,
                &start.data_dir,
                &profile.directory,
                &bindings,
            )?
        }
    } else {
        Store::reader(&start.database, &start.data_dir).map_err(|_| "database")?
    };
    if live && !inspect {
        store.forget_passing().map_err(|_| "passing chats")?;
        if let Some(opener) = &opener {
            passing::clear(opener).map_err(|_| "passing chats")?;
        }
    }
    let waiting = if live {
        store.recover_native().map_err(|_| "session recovery")?
    } else {
        vec![]
    };
    let asked = if live && !inspect {
        store.questions().map_err(|_| "kept questions")?
    } else {
        vec![]
    };
    if let Some(launch) = start.claude {
        let saved = store.setting(&arccode_server::claude::models());
        let saved = saved.map_err(|_| "Claude Code models")?;
        models.claude = Some(Arc::new(claude::Claude::new(launch, saved)));
    }
    let persistent = match start.terminals {
        Some(_) if !live => return Err("interactive profile required"),
        // A diagnostic takes nothing over.
        Some(launch) if !inspect => Some(Arc::new(
            persistent::Terminals::open(launch, &start.data_dir).await?,
        )),
        _ => None,
    };
    drop(start.password);
    let listener = match &service {
        Some(own) => own.listener.try_clone().and_then(|listener| {
            listener.set_nonblocking(true)?;
            TcpListener::from_std(listener)
        }),
        None => TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await,
    };
    let listener = listener.map_err(|_| "listener")?;
    let reach = reach::Reach::new(listener.local_addr().map_err(|_| "address")?);
    let (jobs, mut queue) = mpsc::channel::<Task>(32);
    let worker = std::thread::Builder::new()
        .name("catalog".into())
        .spawn(move || {
            while let Some(task) = queue.blocking_recv() {
                task(&mut store);
            }
        })
        .map_err(|_| "catalog thread")?;
    let mut epoch = [0; 16];
    getrandom::fill(&mut epoch).map_err(|_| "space epoch")?;
    let feed = events::Feed::new(directory);
    let home = tools.as_ref().map(|root| root.home.clone());
    let forms = forms::Forms::new(feed.clone());
    let mcp = home.map(|home| {
        mcp::Servers::new(
            settings,
            &setup.policies,
            forms.clone(),
            feed.clone(),
            home,
            Default::default(),
            access.control(),
        )
    });
    let snapshots = tools.is_some() && setup.snapshots;
    let open = opener.is_some();
    let (project, checkout) = match place {
        Some((project, checkout)) => (project, Some(checkout)),
        None => ("global".into(), None),
    };
    if let Some(root) = &mut tools {
        // Where its commands write.
        root.outputs = Some(outputs.join(&project));
    }
    let snapshots = snapshots::Snapshots::new(snapshots, start.data_dir.clone(), &project);
    let user = opener.as_ref().and_then(|own| own.common.launch.as_ref());
    let user = user.and_then(config::shown::own);
    let offered = start.library.filter(|_| open);
    let library = library::Library::new(offered, &start.data_dir, user);
    let mut host = Host {
        places: projects::Places::new(opener),
        checkout,
        interactive: live.then(Default::default),
        terminals: Arc::new(terminals),
        persistent,
        feed,
        forms,
        sources,
        tools,
        access,
        setup,
        mcp,
        shells: Arc::new(shell::Shells::new(outputs.join(&project))),
        timers: Default::default(),
        works: Default::default(),
        searches: Arc::new(websearch::Searches::new(start.search_port)),
        library: Arc::new(library),
        browsers: Arc::new(browser::Browsers::new(start.data_dir.join("browser"))),
        project,
        snapshots: Arc::new(snapshots),
        names: Default::default(),
        plugins: Default::default(),
        surroundings: Default::default(),
        auth: Arc::new(auth),
        phones: Arc::new(phones::Phones::new(&start.data_dir)),
        statistics: Arc::new(statistics::Statistics::new(&start.data_dir)),
        limits: Arc::new(limits::Limits::new(&start.data_dir)),
        accounts: Arc::new(connect::Accounts::new(chatgpt::Issuer(start.sign_in_port))),
        models: Arc::new(models),
        epoch: format!("{:032x}", u128::from_be_bytes(epoch)),
        reach: reach.clone(),
        jobs,
    };
    host.attach(group, &start.data_dir, &outputs);
    let host = Arc::new(host);
    if live && !inspect {
        let boot = host.epoch.clone();
        let left = host.persist(move |db| {
            db.pause_goals(&boot, goals::RESTARTED)
                .map_err(|_| unavailable())
        });
        left.await.map_err(|_| "goals")?;
    }
    if let Some(lock) = &host.interactive {
        lock.lock().await.main = Arc::downgrade(&host);
    }
    if let Some(claude) = &host.models.claude {
        claude.attach(&host);
    }
    if open {
        let first = host.at(None).await;
        first.map_err(|_| "project")?;
    } else {
        host.active().await;
        host.begin(&host);
    }
    for item in host.others().into_iter().filter(|_| !open) {
        item.begin(&host);
    }
    let mut following = Vec::new();
    if open {
        // The folders of these conversations are opened again, which must not hold up the others.
        following.push(tokio::spawn(resume(host.clone(), waiting)));
        following.push(tokio::spawn(projects::sweep(host.clone())));
        following.push(tokio::spawn(projects::follow(host.clone())));
        following.push(tokio::spawn(passing::follow(host.clone())));
    } else if let Some(lock) = &host.interactive {
        let mut recovery = Vec::with_capacity(waiting.len());
        for sid in waiting {
            let owner = host
                .owner(&sid)
                .await
                .map_err(|_| "session project unavailable")?;
            recovery.push((sid, owner));
        }
        let mut state = lock.lock().await;
        for (sid, owner) in recovery {
            interactive::wake(&mut state, &owner, sid);
        }
    }
    if live && !inspect {
        following.push(tokio::spawn(question::reopen(host.clone(), asked)));
        following.push(tokio::spawn(automations::follow(host.clone())));
        following.push(tokio::spawn(watches::follow(host.clone())));
        following.push(tokio::spawn(studio::recover(host.clone())));
    }
    if let Some(claude) = host.models.claude.as_ref().filter(|_| !inspect) {
        claude.begin(&host).await;
    }
    if host.models.catalog.enabled() && !inspect {
        following.push(tokio::spawn(catalog::follow(host.clone())));
        following.push(tokio::spawn(nearby::follow(host.clone())));
        following.push(tokio::spawn(connect::follow(host.clone())));
        following.push(tokio::spawn(cloud::follow(host.clone())));
        following.push(tokio::spawn(copilot::follow(host.clone())));
        following.push(tokio::spawn(openrouter::follow(host.clone())));
    }
    if live && !inspect {
        phones::begin(&host);
        following.push(tokio::spawn(statistics::follow(Arc::downgrade(&host))));
    }
    // One that a program started for itself lets that program decide.
    if live && !inspect && service.is_some() {
        following.push(tokio::spawn(awake::follow(host.clone())));
    }
    let app = router(host.clone());
    let mut registered = None;
    let shutdown = match service {
        Some(own) => {
            let own = own.register().map_err(|_| "registration")?;
            let own = registered.insert(own);
            std::mem::replace(&mut own.over, oneshot::channel().1)
        }
        None => {
            let ready = json!({"url":format!("http://{}", reach.local()),"readOnly":!live});
            writeln!(io::stdout(), "{ready}").map_err(|_| "ready")?;
            io::stdout().flush().map_err(|_| "flush")?;
            supervisor_shutdown()?
        }
    };
    let (draining, drain) = oneshot::channel();
    {
        let stopping = host.clone();
        let serving = std::future::IntoFuture::into_future(
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = shutdown.await;
                stopping.feed.stop.send_replace(true);
                stopping.phones.stop();
                stopping.terminals.stop();
                let others = stopping.others();
                for child in &others {
                    child.terminals.stop();
                }
                interactive::stop(&stopping).await;
                let servers = others.iter().chain([&stopping]);
                for servers in servers.filter_map(|item| item.mcp.as_ref()) {
                    servers.close();
                }
                let _ = draining.send(());
            }),
        );
        tokio::pin!(serving);
        tokio::select! {
            status=&mut serving=>status.map_err(|_| "HTTP")?,
            _=drain=>tokio::time::timeout(Duration::from_secs(5),&mut serving).await.map_err(|_| "shutdown deadline")?.map_err(|_| "HTTP shutdown")?,
        }
    }
    if let Some(lock) = &host.interactive {
        interactive::drained(lock).await;
    }
    host.timers.stop();
    host.left().await;
    for task in following {
        task.abort();
        let _ = task.await;
    }
    host.works.stop().await;
    host.accounts.stop().await;
    if let Some(claude) = &host.models.claude {
        claude.stop().await;
    }
    let mut all = host.others();
    all.push(host.clone());
    let servers = all.iter().filter_map(|item| item.mcp.as_ref());
    futures_util::future::join_all(servers.map(|servers| servers.stop())).await;
    for item in &all {
        item.shells.stop().await;
    }
    host.dismiss().await?;
    drop(all);
    // Joining below stops everything else, so what still uses the storage must be over.
    let until = Instant::now() + Duration::from_secs(5);
    while Arc::strong_count(&host) > 1 {
        if Instant::now() > until {
            return Err("shutdown deadline");
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    drop(host);
    worker.join().map_err(|_| "catalog shutdown")?;
    drop(registered);
    Ok(())
}

/// Goes on with what waited when the service stopped.
async fn resume(host: Shared, waiting: Vec<String>) {
    for sid in waiting {
        match host.owner(&sid).await {
            Ok(owner) => {
                if let Some(lock) = &host.interactive {
                    interactive::wake(&mut *lock.lock().await, &owner, sid);
                }
            }
            // Its folder may be on a disk that is not connected. The message goes on waiting.
            Err(Failure(_, reason)) => eprintln!(
                "ArcCode cannot go on with a conversation: {}",
                reason["message"].as_str().unwrap_or_default()
            ),
        }
    }
}

fn supervisor_shutdown() -> Result<oneshot::Receiver<()>, &'static str> {
    let (stop, shutdown) = oneshot::channel();
    std::thread::Builder::new()
        .name("supervisor".into())
        .spawn(move || {
            let mut byte = [0];
            let _ = io::stdin().lock().read(&mut byte);
            let _ = stop.send(());
        })
        .map_err(|_| "supervisor thread")?;
    Ok(shutdown)
}
