//! The connection to an MCP server, and the servers run as child processes.
use super::{access::Access, ask::Desk, web};
use futures_util::future::try_join_all;
use rmcp::{
    ClientServiceExt, Peer, RoleClient, Service,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ClientConfig, ClientRequest,
        ClientResult, CustomRequest, CustomResult, ErrorData, GetPromptRequestParams,
        GetPromptResponse, InputRequiredResult, InputResponses, ProtocolVersion,
        ReadResourceRequestParams, ReadResourceResponse, SKILLS_EXTENSION_ID, ServerNotification,
        ServerRequest, SubscriptionFilter,
    },
    service::{
        ClientLifecycleMode, NotificationContext, PeerRequestOptions, QuitReason, RequestContext,
        RunningService, RunningServiceCancellationToken, ServiceError,
    },
    transport::{IntoTransport, streamable_http_client::StreamableHttpError},
};
use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    io::ErrorKind,
    path::PathBuf,
    process::{ExitStatus, Stdio},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    sync::{mpsc, watch},
    time::{Instant, sleep, timeout},
};

/// For a server to end by itself once its input closes, then again once it is asked to.
const GRACE: Duration = Duration::from_secs(2);
/// An unexpected end is reported with its exit code and the end of stderr, which usually names the cause.
const EXIT_WAIT: Duration = Duration::from_secs(1);
const LAST_WORDS: Duration = Duration::from_millis(200);
const STDERR_TAIL: usize = 1000;
const PAGES: usize = 100;
/// How often a server can ask for more before it answers.
const ROUNDS: usize = 10;
const TOO_MANY: &str = "The server kept asking for input";
const REOPEN: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq, Deserialize)]
pub enum Protocol {
    #[serde(rename = "legacy")]
    Legacy,
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "2026-07-28")]
    Modern,
}

/// A list the server says has changed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Tools,
    Resources,
    Prompts,
}

pub struct Launch {
    pub isolated: bool,
    pub program: String,
    pub arguments: Vec<String>,
    pub directory: PathBuf,
    pub environment: BTreeMap<String, String>,
    pub protocol: Protocol,
    pub desk: Arc<Desk>,
}

pub enum Refused {
    /// The program, its folder or the address does not exist, so trying again would not help.
    Missing(String),
    /// A remote server answered, and would say the same again.
    Answered(String),
    /// Only signing in helps.
    Login(String),
    Failed(String),
}

/// How a connection ended.
#[derive(Clone)]
pub struct End {
    pub reason: String,
    /// The server no longer accepts the account.
    pub login: bool,
}

pub struct Client {
    peer: Peer<RoleClient>,
    cancel: Mutex<Option<RunningServiceCancellationToken>>,
    /// Set once the connection ended, and the process with it.
    ended: watch::Receiver<Option<End>>,
    /// Set for a remote server with accounts.
    access: Option<Arc<Access>>,
    pub title: Option<String>,
    /// Where its pictures are, the best first.
    pub icons: Vec<String>,
    pub instructions: Option<String>,
    pub resources: bool,
    /// Whether it serves skills, whose files are resources.
    pub skills: bool,
    pub prompts: bool,
    tools: bool,
    desk: Arc<Desk>,
}

pub struct Handler {
    config: ClientConfig,
    desk: Arc<Desk>,
    changed: mpsc::UnboundedSender<Kind>,
}

impl Service<RoleClient> for Handler {
    async fn handle_request(
        &self,
        request: ServerRequest,
        context: RequestContext<RoleClient>,
    ) -> Result<ClientResult, ErrorData> {
        let sent = serde_json::to_value(&request).unwrap_or_default();
        let answer = tokio::select! {
            answer = self.desk.answer(request.method(), &sent["params"]) => answer?,
            // The server no longer waits, so neither does the user's form.
            _ = context.ct.cancelled() => json!({"action":"cancel"}),
        };
        Ok(ClientResult::CustomResult(CustomResult::new(answer)))
    }

    async fn handle_notification(
        &self,
        notification: ServerNotification,
        _: NotificationContext<RoleClient>,
    ) -> Result<(), ErrorData> {
        if let Some(kind) = kind(&notification) {
            let _ = self.changed.send(kind);
        } else if notification.method() == "notifications/elicitation/complete" {
            let told = serde_json::to_value(&notification).unwrap_or_default();
            if let Some(own) = told["params"]["elicitationId"].as_str() {
                self.desk.finished(own);
            }
        }
        Ok(())
    }

    fn get_info(&self) -> ClientConfig {
        self.config.clone()
    }
}

fn kind(notification: &ServerNotification) -> Option<Kind> {
    match notification.method() {
        "notifications/tools/list_changed" => Some(Kind::Tools),
        "notifications/resources/list_changed" => Some(Kind::Resources),
        "notifications/prompts/list_changed" => Some(Kind::Prompts),
        _ => None,
    }
}

/// The server and everything it started. Dropping it leaves nothing running.
struct Group(Option<Pid>);

impl Group {
    fn alive(&self) -> bool {
        self.0
            .is_some_and(|group| test_kill_process_group(group).is_ok())
    }

    fn signal(&self, signal: Signal) {
        if let Some(group) = self.0 {
            let _ = kill_process_group(group, signal);
        }
    }

    async fn end(mut self, child: &mut Child) {
        self.signal(Signal::TERM);
        let limit = Instant::now() + GRACE;
        // Reaping the child is what lets its group disappear.
        while !matches!(child.try_wait(), Ok(Some(_))) || self.alive() {
            if Instant::now() >= limit {
                self.signal(Signal::KILL);
                let _ = child.wait().await;
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
        self.0 = None;
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.signal(Signal::KILL);
    }
}

type Tail = Arc<Mutex<Vec<u8>>>;

fn exited(status: Option<ExitStatus>, tail: &Tail) -> String {
    let code = status.and_then(|status| status.code());
    let how = code.map_or(String::new(), |code| format!(" with code {code}"));
    let bytes = tail.lock().unwrap_or_else(PoisonError::into_inner);
    let output = String::from_utf8_lossy(&bytes);
    let output = output.trim();
    let colon = if output.is_empty() { "" } else { ": " };
    format!("MCP server process exited{how}{colon}{output}")
}

/// Returns once the program has ended and its last words had time to arrive. Its output can stay open
/// after that, held by a process it left behind.
async fn gone(child: &mut Child) {
    let _ = child.wait().await;
    sleep(LAST_WORDS).await;
}

async fn exit(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    timeout(limit, child.wait()).await.ok()?.ok()
}

/// Starts the server and agrees on a protocol. Dropping the future stops the process.
pub async fn open(launch: &Launch) -> Result<(Client, mpsc::UnboundedReceiver<Kind>), Refused> {
    let (mode, probes) = lifecycle(launch.protocol);
    match attempt(launch, mode).await {
        // Some older servers exit on the request that asks for the newer protocol.
        Err(Refused::Failed(_)) if probes => attempt(launch, ClientLifecycleMode::Initialize).await,
        result => result,
    }
}

/// How to agree on a protocol, and whether that starts with a question older servers may not expect.
pub fn lifecycle(protocol: Protocol) -> (ClientLifecycleMode, bool) {
    let modern = || vec![ProtocolVersion::V_2026_07_28];
    match protocol {
        Protocol::Legacy => (ClientLifecycleMode::Initialize, false),
        Protocol::Modern => (
            ClientLifecycleMode::Discover {
                preferred_versions: modern(),
            },
            false,
        ),
        Protocol::Auto => (
            ClientLifecycleMode::Auto {
                preferred_versions: modern(),
                legacy_version: None,
            },
            true,
        ),
    }
}

type Served = (
    RunningService<RoleClient, Handler>,
    mpsc::UnboundedSender<Kind>,
    mpsc::UnboundedReceiver<Kind>,
);

/// Introduces this client and agrees on a protocol.
pub async fn serve<T, E, A>(
    transport: T,
    desk: Arc<Desk>,
    mode: ClientLifecycleMode,
) -> Result<Served, String>
where
    T: IntoTransport<RoleClient, E, A>,
    E: std::error::Error + Send + Sync + 'static,
{
    let config = serde_json::from_value(json!({"protocolVersion":ProtocolVersion::LATEST_WITH_INITIALIZE,
        "capabilities":{"roots":{},"elicitation":{"form":{},"url":{}},"extensions":{SKILLS_EXTENSION_ID:{}}},"clientInfo":{"name":"opencode","version":env!("CARGO_PKG_VERSION")}}))
    .map_err(|_| "Invalid client description")?;
    let (changed, changes) = mpsc::unbounded_channel();
    let handler = Handler {
        config,
        desk,
        changed: changed.clone(),
    };
    let served = handler.serve_with_lifecycle(transport, mode).await;
    let service = served.map_err(|error| error.to_string())?;
    Ok((service, changed, changes))
}

/// The side of a new connection the rest of the service uses.
pub fn adopt(
    service: &RunningService<RoleClient, Handler>,
    changed: mpsc::UnboundedSender<Kind>,
    ended: watch::Receiver<Option<End>>,
    access: Option<Arc<Access>>,
) -> Result<Client, String> {
    let peer = service.peer().clone();
    let info = peer
        .peer_info()
        .ok_or("The server did not describe itself")?;
    let trimmed = |text: Option<&String>| {
        let text = text.map(|text| text.trim());
        text.filter(|text| !text.is_empty()).map(String::from)
    };
    let icons = info.server_info.iter();
    let icons = icons.flat_map(|info| info.icons.iter().flatten());
    let icons = icons.map(|icon| icon.src.clone()).take(3);
    let abilities = &info.capabilities;
    let client = Client {
        cancel: Mutex::new(Some(service.cancellation_token())),
        ended,
        access,
        title: trimmed(
            info.server_info
                .as_ref()
                .and_then(|info| info.title.as_ref()),
        ),
        icons: icons.collect(),
        instructions: trimmed(info.instructions.as_ref()),
        resources: abilities.resources.is_some(),
        skills: abilities.resources.is_some() && abilities.supports_skills(),
        prompts: abilities.prompts.is_some(),
        tools: abilities.tools.is_some(),
        peer: peer.clone(),
        desk: service.service().desk.clone(),
    };
    if !info.protocol_version.has_initialize() {
        let mut filter = SubscriptionFilter::new();
        let tells = |changes: Option<bool>| changes.filter(|changes| *changes);
        filter.tools_list_changed = tells(abilities.tools.as_ref().and_then(|t| t.list_changed));
        filter.prompts_list_changed =
            tells(abilities.prompts.as_ref().and_then(|p| p.list_changed));
        filter.resources_list_changed =
            tells(abilities.resources.as_ref().and_then(|r| r.list_changed));
        if filter != SubscriptionFilter::new() {
            tokio::spawn(listen(peer, filter, changed));
        }
    }
    Ok(client)
}

async fn attempt(
    launch: &Launch,
    mode: ClientLifecycleMode,
) -> Result<(Client, mpsc::UnboundedReceiver<Kind>), Refused> {
    let mut command = Command::new(&launch.program);
    if launch.isolated {
        command.env_clear();
    }
    let mut child = command
        .args(&launch.arguments)
        .current_dir(&launch.directory)
        .envs(&launch.environment)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            let reason = format!("Unable to start {}: {error}", launch.program);
            match error.kind() {
                ErrorKind::NotFound | ErrorKind::NotADirectory => Refused::Missing(reason),
                _ => Refused::Failed(reason),
            }
        })?;
    let group = Group(child.id().and_then(|pid| Pid::from_raw(pid as i32)));
    let (Some(input), Some(output), Some(mut errors)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(Refused::Failed("Missing server pipes".into()));
    };
    let tail = Tail::default();
    let kept = tail.clone();
    // A full pipe would stall a chatty server.
    let drain = tokio::spawn(async move {
        let mut buffer = [0; 4096];
        while let Ok(count @ 1..) = errors.read(&mut buffer).await {
            let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
            kept.extend_from_slice(&buffer[..count]);
            let extra = kept.len().saturating_sub(STDERR_TAIL);
            kept.drain(..extra);
        }
    });
    let served = tokio::select! {
        served = serve((output, input), launch.desk.clone(), mode) => served,
        _ = gone(&mut child) => Err(String::new()),
    };
    let (service, changed, changes) = match served {
        Ok(served) => served,
        Err(error) => {
            let status = exit(&mut child, EXIT_WAIT).await;
            group.end(&mut child).await;
            let _ = timeout(EXIT_WAIT, drain).await;
            let reason = match status {
                Some(_) => exited(status, &tail),
                None => error.chars().take(STDERR_TAIL).collect(),
            };
            return Err(Refused::Failed(reason));
        }
    };
    let (over, ended) = watch::channel(None);
    let client = adopt(&service, changed, ended, None).map_err(Refused::Failed)?;
    tokio::spawn(async move {
        let cancel = service.cancellation_token();
        let waiting = service.waiting();
        tokio::pin!(waiting);
        // Until the server closes its output or ends, or this side lets go of it.
        let quit = tokio::select! {
            quit = &mut waiting => Some(quit),
            _ = gone(&mut child) => None,
        };
        let asked = matches!(quit, Some(Ok(QuitReason::Cancelled)));
        if quit.is_none() {
            cancel.cancel();
            let _ = waiting.await;
        }
        let status = exit(&mut child, if asked { GRACE } else { EXIT_WAIT }).await;
        group.end(&mut child).await;
        let _ = timeout(EXIT_WAIT, drain).await;
        over.send_replace(Some(End {
            reason: exited(status, &tail),
            login: false,
        }));
    });
    Ok((client, changes))
}

/// Servers of the newer protocol only tell what changed on a stream opened for it.
async fn listen(
    peer: Peer<RoleClient>,
    filter: SubscriptionFilter,
    changed: mpsc::UnboundedSender<Kind>,
) {
    let mut missed = false;
    while !peer.is_transport_closed() {
        match peer.listen(filter.clone()).await {
            Ok(mut stream) => {
                // Changes made while no stream was open.
                let kinds = [
                    (Kind::Tools, filter.tools_list_changed),
                    (Kind::Resources, filter.resources_list_changed),
                    (Kind::Prompts, filter.prompts_list_changed),
                ];
                for (kind, _) in kinds.iter().filter(|(_, told)| missed && told.is_some()) {
                    let _ = changed.send(*kind);
                }
                while let Ok(Some(notification)) = stream.next().await {
                    if let Some(kind) = kind(&notification) {
                        let _ = changed.send(kind);
                    }
                }
            }
            // The server answered that it will not.
            Err(ServiceError::McpError(_)) => return,
            Err(_) => {}
        }
        missed = true;
        tokio::select! {
            _ = sleep(REOPEN) => {}
            _ = changed.closed() => return,
        }
    }
}

impl Client {
    /// Ends the connection and waits until the server and its own processes are gone.
    pub async fn stop(&self) {
        if let Some(access) = &self.access {
            access.close();
        }
        let cancel = self
            .cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
        self.over().await;
    }

    /// Returns how the connection ended, once it has and the process with it.
    pub async fn over(&self) -> End {
        let mut ended = self.ended.clone();
        let end = ended.wait_for(Option::is_some).await;
        let end = end.ok().and_then(|end| end.clone());
        end.unwrap_or(End {
            reason: String::new(),
            login: false,
        })
    }

    async fn explain(&self, error: ServiceError) -> String {
        match error {
            ServiceError::McpError(error) => error.message.into_owned(),
            // One failed request does not end the connection to a remote server.
            ServiceError::TransportSend(error)
                if error.error.is::<StreamableHttpError<reqwest::Error>>() =>
            {
                web::describe(&error)
            }
            ServiceError::TransportClosed | ServiceError::TransportSend(_) => {
                let end = timeout(GRACE * 3, self.over()).await;
                end.map_or("Connection closed".into(), |end| {
                    format!("Connection closed: {}", end.reason)
                })
            }
            ServiceError::Timeout { timeout } => {
                format!("Timed out after {} ms", timeout.as_millis())
            }
            error => error.to_string(),
        }
    }

    async fn request(&self, method: &str, params: Value, limit: Duration) -> Result<Value, String> {
        let request = ClientRequest::CustomRequest(CustomRequest::new(method, Some(params)));
        let options = PeerRequestOptions::with_timeout(limit);
        let reply = match self.peer.send_request_with_option(request, options).await {
            Ok(handle) => handle.await_response().await,
            Err(error) => Err(error),
        };
        match reply {
            Ok(reply) => serde_json::to_value(reply).map_err(|error| error.to_string()),
            Err(error) => Err(self.explain(error).await),
        }
    }

    /// Every page of a list, as the server sent it.
    async fn pages(
        &self,
        method: &str,
        field: &str,
        limit: Duration,
    ) -> Result<Vec<Value>, String> {
        let (mut items, mut cursor) = (Vec::new(), None);
        for _ in 0..PAGES {
            let params = cursor.map_or(json!({}), |cursor: String| json!({"cursor":cursor}));
            let reply = self.request(method, params, limit).await?;
            let page = reply[field].as_array();
            items.extend_from_slice(page.ok_or_else(|| format!("Invalid answer to {method}"))?);
            match reply["nextCursor"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => break,
            }
        }
        Ok(items)
    }

    pub async fn tools(&self, limit: Duration) -> Result<Vec<Value>, String> {
        if !self.tools {
            return Ok(vec![]);
        }
        self.pages("tools/list", "tools", limit).await
    }

    pub async fn prompts(&self, limit: Duration) -> Result<Vec<Value>, String> {
        self.pages("prompts/list", "prompts", limit).await
    }

    pub async fn prompt(
        &self,
        name: &str,
        given: Map<String, Value>,
        limit: Duration,
    ) -> Result<Value, String> {
        let mut request = GetPromptRequestParams::new(name);
        request.arguments = Some(given);
        let work = async {
            for round in 0..ROUNDS {
                let reply = self.peer.get_prompt_once(request.clone()).await;
                let needed = match reply {
                    Ok(GetPromptResponse::Complete(result)) => {
                        return serde_json::to_value(result).map_err(|error| error.to_string());
                    }
                    Ok(GetPromptResponse::InputRequired(needed)) => needed,
                    Ok(_) => return Err("Unexpected answer".into()),
                    Err(error) => return Err(self.explain(error).await),
                };
                (request.input_responses, request.request_state) =
                    self.supply(needed, round).await?;
            }
            Err(TOO_MANY.into())
        };
        let late = || Err(format!("Timed out after {} ms", limit.as_millis()));
        timeout(limit, work).await.unwrap_or_else(|_| late())
    }

    /// The skills it lists. It can serve others.
    pub async fn skills(&self, limit: Duration) -> Result<Vec<Value>, String> {
        if !self.skills {
            return Ok(vec![]);
        }
        self.pages("skills/list", "skills", limit).await
    }

    pub async fn skill(&self, uri: &str, limit: Duration) -> Result<Value, String> {
        if !self.skills {
            return Err("the server does not offer skills".into());
        }
        let mut reply = self
            .request("skills/get", json!({"uri":uri}), limit)
            .await?;
        Ok(reply["skill"].take())
    }

    /// The server's resources, then its templates, which some servers with resources do not know about.
    pub async fn resources(&self, limit: Duration) -> Result<(Vec<Value>, Vec<Value>), String> {
        if !self.resources {
            return Ok((vec![], vec![]));
        }
        let (resources, templates) = tokio::join!(
            self.pages("resources/list", "resources", limit),
            self.pages("resources/templates/list", "resourceTemplates", limit),
        );
        Ok((resources?, templates.unwrap_or_default()))
    }

    /// Dropping the future tells the server to stop working on it.
    pub async fn call(
        &self,
        name: &str,
        input: &Value,
        sid: &str,
        limit: Duration,
    ) -> Result<CallToolResult, String> {
        let input = match input {
            Value::Object(fields) => fields.clone(),
            Value::Null => Default::default(),
            _ => return Err("The arguments must be an object".into()),
        };
        let mut request = CallToolRequestParams::new(name.to_owned()).with_arguments(input);
        request.meta = serde_json::from_value(json!({"ai.opencode/sessionID":sid})).ok();
        let work = async {
            for round in 0..ROUNDS {
                let reply = self.peer.call_tool_once(request.clone()).await;
                let needed = match reply {
                    Ok(CallToolResponse::Complete(result)) => return Ok(result),
                    Ok(CallToolResponse::InputRequired(needed)) => needed,
                    Ok(_) => return Err("Unexpected answer".into()),
                    Err(error) => return Err(self.explain(error).await),
                };
                (request.input_responses, request.request_state) =
                    self.supply(needed, round).await?;
            }
            Err(TOO_MANY.into())
        };
        let late = || Err(format!("Timed out after {} ms", limit.as_millis()));
        timeout(limit, work).await.unwrap_or_else(|_| late())
    }

    pub async fn read(&self, uri: &str, limit: Duration) -> Result<Value, String> {
        let mut request = ReadResourceRequestParams::new(uri);
        let work = async {
            for round in 0..ROUNDS {
                let reply = self.peer.read_resource_once(request.clone()).await;
                let needed = match reply {
                    Ok(ReadResourceResponse::Complete(result)) => {
                        return serde_json::to_value(result).map_err(|error| error.to_string());
                    }
                    Ok(ReadResourceResponse::InputRequired(needed)) => needed,
                    Ok(_) => return Err("Unexpected answer".into()),
                    Err(error) => return Err(self.explain(error).await),
                };
                (request.input_responses, request.request_state) =
                    self.supply(needed, round).await?;
            }
            Err(TOO_MANY.into())
        };
        let late = || Err(format!("Timed out after {} ms", limit.as_millis()));
        timeout(limit, work).await.unwrap_or_else(|_| late())
    }

    /// Servers of the newer protocol answer a request with what they need first. It is then sent
    /// again with that.
    async fn supply(
        &self,
        needed: InputRequiredResult,
        round: usize,
    ) -> Result<(Option<InputResponses>, Option<String>), String> {
        let requests = needed.input_requests.unwrap_or_default();
        if requests.is_empty() {
            if needed.request_state.is_none() {
                return Err("The server asked for nothing".into());
            }
            sleep(Duration::from_millis(50 << round.min(3))).await;
            return Ok((None, needed.request_state));
        }
        let answers = requests.into_iter().map(async |(key, request)| {
            let request = serde_json::to_value(request).map_err(|error| error.to_string())?;
            let method = request["method"].as_str().unwrap_or_default();
            let answer = self.desk.answer(method, &request["params"]).await;
            Ok::<_, String>((key, answer.map_err(|error| error.message.into_owned())?))
        });
        let answers = try_join_all(answers).await?;
        Ok((Some(answers.into_iter().collect()), needed.request_state))
    }
}
