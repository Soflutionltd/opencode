//! Runs approved shell commands. Each writes to its own file, so its output is the same whether the
//! call waits for it, moves it to the background, or a client pages through it.
use super::{
    Failure, Reply, Shared, failure, interactive,
    interactive::{Call, skipped},
    invalid, live,
    read::require_session,
    terminal::Scope,
    unavailable,
};
use arccode_server::{
    conversation::id,
    operations::lost,
    resume::{Left, RECENT},
};
use arccode_tools::shell::{Request, Shown, fits, page, show};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use rustix::process::{Pid, Signal, kill_process_group};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::{
        fs::{DirBuilderExt, OpenOptionsExt},
        process::ExitStatusExt,
    },
    path::PathBuf,
    process::{ExitStatus, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{Notify, oneshot, watch},
    task::JoinSet,
};

/// Between asking a command to stop and killing it.
const GRACE: Duration = Duration::from_secs(3);
/// Finished commands a client can still read. Their files outlive them.
const KEPT: usize = 25;
const RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const SWEEP: Duration = Duration::from_secs(60 * 60);
const RUNNING: &str = "You will be notified automatically when the command finishes. The notification will include the command's output. Unless the user explicitly asks otherwise, DO NOT poll for completion, even if you need the final result to continue. Repeatedly sleeping and reading or searching the output file is polling, not useful work. You may read the current output if it lets you do useful work now, but do not repeatedly check it while waiting for the command to finish. Keep working on anything that does not depend on the result. If you have nothing else to do, end your response; you will be resumed automatically when the command finishes.";
/// Keeps pagers, prompts, colors and progress bars from hanging a command or filling its output.
const QUIET: [(&str, &str); 14] = [
    ("TERM", "dumb"),
    ("NO_COLOR", "1"),
    ("COLORTERM", ""),
    ("PAGER", "cat"),
    ("GIT_PAGER", "cat"),
    ("GH_PAGER", "cat"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_EDITOR", "false"),
    ("GIT_SEQUENCE_EDITOR", "false"),
    ("DEBIAN_FRONTEND", "noninteractive"),
    ("CARGO_TERM_PROGRESS_WHEN", "never"),
    ("PIP_NO_INPUT", "1"),
    ("PIP_PROGRESS_BAR", "off"),
    ("OPENCODE_TERMINAL", "1"),
];

#[derive(Clone, Copy, PartialEq)]
enum Reason {
    Timeout,
    Killed,
    /// With the service.
    Closed,
}

#[derive(Clone, Copy)]
struct End {
    status: Option<ExitStatus>,
    at: u64,
    reason: Option<Reason>,
}

pub struct Run {
    id: String,
    command: String,
    file: PathBuf,
    pid: Option<u32>,
    started: u64,
    info: Value,
    reason: Mutex<Option<Reason>>,
    /// Nobody waits for it in a call.
    detached: AtomicBool,
    /// Whoever stopped it says so itself.
    quiet: AtomicBool,
    /// Asks the call that waits for it to stop waiting.
    released: Notify,
    end: watch::Sender<Option<End>>,
}

/// By session, for as long as the service runs.
pub type Surroundings = Mutex<BTreeMap<String, BTreeMap<String, String>>>;

/// The commands of one project.
#[derive(Default)]
pub struct Shells {
    directory: PathBuf,
    runs: Mutex<BTreeMap<String, Arc<Run>>>,
    swept: Mutex<Option<Instant>>,
    /// One per background command, until its session knows how it ended.
    following: Mutex<JoinSet<()>>,
}

pub fn now() -> u64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH);
    elapsed.unwrap_or_default().as_millis() as u64
}

pub fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Run {
    fn done(&self) -> Option<End> {
        *self.end.borrow()
    }

    async fn wait(&self) -> End {
        let mut end = self.end.subscribe();
        loop {
            if let Some(end) = *end.borrow_and_update() {
                return end;
            }
            // The sender lives in `self`, so this only fails once nobody can wait.
            if end.changed().await.is_err() {
                return End {
                    status: None,
                    at: now(),
                    reason: Some(Reason::Killed),
                };
            }
        }
    }

    fn signal(&self, signal: Signal) {
        // Once the command has ended its number may belong to another process.
        if self.done().is_none()
            && let Some(group) = self.pid.and_then(|pid| Pid::from_raw(pid as i32))
        {
            let _ = kill_process_group(group, signal);
        }
    }

    fn stop(self: &Arc<Self>, reason: Reason) {
        {
            let mut stopped = locked(&self.reason);
            if stopped.is_some() || self.done().is_some() {
                return;
            }
            *stopped = Some(reason);
        }
        self.signal(Signal::TERM);
        let run = self.clone();
        tokio::spawn(async move {
            if tokio::time::timeout(GRACE, run.wait()).await.is_err() {
                run.signal(Signal::KILL);
            }
        });
    }

    fn describe(&self) -> Value {
        let mut info = self.info.clone();
        info["status"] = json!("running");
        if let Some(end) = self.done() {
            info["status"] = json!(end.name());
            info["time"]["completed"] = json!(end.at);
            if let Some(code) = end.status.and_then(|status| status.code()) {
                info["exit"] = json!(code);
            }
            if let Some(signal) = end.signal() {
                info["signal"] = json!(signal);
            }
        }
        info
    }

    fn job(&self) -> Value {
        json!({"kind":"shell","id":self.id,"sessionID":self.info["metadata"]["sessionID"],
            "status":"running","title":self.command,"time":{"started":self.started},
            "shellID":self.id,"command":self.command})
    }

    fn left(&self, sid: &str) -> Left {
        Left {
            id: self.id.clone(),
            session: sid.to_owned(),
            command: self.command.clone(),
            file: self.file.display().to_string(),
            pid: self.pid,
            started: i64::try_from(self.started).unwrap_or_default(),
        }
    }

    fn moved(&self, timeout: Option<u64>) -> String {
        let mut text = format!("Command moved to the background (shell ID: {}).", self.id);
        if let Some(pid) = self.pid {
            text += &format!("\nPID: {pid}");
        }
        text += &format!("\nOutput is streaming to: {}", self.file.display());
        if let Some(timeout) = timeout {
            text += &format!(
                "\n\nThe command did not finish within its timeout of {} seconds and was moved to the background. Do not start another copy while it is running.",
                seconds(timeout)
            );
        }
        text
    }

    /// What it printed, how it ended when that is worth telling, and the facts clients draw.
    async fn report(&self, end: End, timeout: Option<u64>) -> (String, Option<String>, Value) {
        let file = self.file.clone();
        let shown = tokio::task::spawn_blocking(move || show(&file)).await;
        let (text, truncated) = match shown {
            Ok(Ok(shown)) => (shown.text, shown.truncated),
            _ => ("Shell command output is no longer available.".into(), false),
        };
        let code = end.status.and_then(|status| status.code());
        let mut facts = json!({"status":"completed","truncated":truncated});
        if let Some(code) = code {
            facts["exit"] = json!(code);
        }
        if let Some(signal) = end.signal() {
            facts["signal"] = json!(signal);
        }
        let notice = if end.reason == Some(Reason::Timeout) {
            facts["timeout"] = json!(true);
            let after = timeout.map_or(String::new(), |after| {
                format!(" after {} seconds", seconds(after))
            });
            Some(format!(
                "Command timed out{after}. If it needs longer and isn't waiting for input, rerun with a larger timeout.\nExit code: {}",
                end.code()
            ))
        } else {
            let held = self.info["metadata"]["protected"] == true && code != Some(0);
            let held = if held {
                format!("\n{}", super::cage::NOTICE)
            } else {
                String::new()
            };
            (code != Some(0)).then(|| format!("Exit code: {}{held}", end.code()))
        };
        let text = match (text.is_empty(), code) {
            (false, _) => text,
            (true, Some(0)) => "(no output, exit code 0)".into(),
            (true, _) => "(no output)".into(),
        };
        (text, notice, facts)
    }
}

fn seconds(milliseconds: u64) -> f64 {
    milliseconds as f64 / 1000.0
}

impl End {
    fn name(&self) -> &'static str {
        match self.reason {
            Some(Reason::Timeout) => "timeout",
            Some(Reason::Killed | Reason::Closed) => "killed",
            None => "exited",
        }
    }

    fn signal(&self) -> Option<String> {
        let number = self.status?.signal()?;
        let names = [
            (Signal::HUP, "SIGHUP"),
            (Signal::INT, "SIGINT"),
            (Signal::QUIT, "SIGQUIT"),
            (Signal::ILL, "SIGILL"),
            (Signal::TRAP, "SIGTRAP"),
            (Signal::ABORT, "SIGABRT"),
            (Signal::BUS, "SIGBUS"),
            (Signal::FPE, "SIGFPE"),
            (Signal::KILL, "SIGKILL"),
            (Signal::USR1, "SIGUSR1"),
            (Signal::SEGV, "SIGSEGV"),
            (Signal::USR2, "SIGUSR2"),
            (Signal::PIPE, "SIGPIPE"),
            (Signal::ALARM, "SIGALRM"),
            (Signal::TERM, "SIGTERM"),
            (Signal::XCPU, "SIGXCPU"),
            (Signal::XFSZ, "SIGXFSZ"),
            (Signal::SYS, "SIGSYS"),
        ];
        let name = names.iter().find(|(signal, _)| signal.as_raw() == number);
        Some(name.map_or_else(|| format!("signal {number}"), |(_, name)| (*name).into()))
    }

    /// A signal reads as the shell's 128 + number convention, followed by its name.
    fn code(&self) -> String {
        let status = self.status;
        match (status.and_then(|status| status.code()), self.signal()) {
            (Some(code), _) => code.to_string(),
            (None, Some(name)) => {
                let number = status.and_then(|status| status.signal()).unwrap_or(0);
                format!("{} ({name})", 128 + number)
            }
            (None, None) => "unknown".into(),
        }
    }
}

impl Shells {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            ..Self::default()
        }
    }

    pub fn directory(&self) -> &std::path::Path {
        &self.directory
    }

    /// Stops every command, and waits until they have ended or were killed.
    pub async fn stop(&self) {
        let runs = locked(&self.runs).values().cloned().collect::<Vec<_>>();
        for run in &runs {
            run.stop(Reason::Closed);
        }
        for run in runs {
            let _ = tokio::time::timeout(GRACE + Duration::from_millis(500), run.wait()).await;
        }
        let following = std::mem::take(&mut *locked(&self.following));
        let _ = tokio::time::timeout(GRACE, following.join_all()).await;
    }

    /// Waits until the commands a session was waiting for have ended, once they were stopped.
    pub async fn settle(&self, sid: &str) {
        let runs = locked(&self.runs).values().cloned().collect::<Vec<_>>();
        let waited = runs.iter().filter(|run| {
            let about = &run.info["metadata"];
            about["sessionID"] == *sid
                && about["background"].is_null()
                && !run.detached.load(Ordering::Relaxed)
        });
        for run in waited {
            let _ = tokio::time::timeout(GRACE + Duration::from_millis(500), run.wait()).await;
        }
    }

    fn list(&self) -> Vec<Value> {
        let runs = locked(&self.runs);
        let running = runs.values().filter(|run| run.done().is_none());
        running.map(|run| run.describe()).collect()
    }

    pub fn jobs(&self) -> Vec<Value> {
        let runs = locked(&self.runs);
        let going = |run: &&Arc<Run>| run.done().is_none() && run.detached.load(Ordering::Relaxed);
        runs.values().filter(going).map(|run| run.job()).collect()
    }

    /// Stops a command that runs in the background. Whether there is one of this name.
    pub fn cancel(&self, key: &str, quiet: bool) -> bool {
        let run = locked(&self.runs).get(key).cloned();
        let Some(run) = run.filter(|run| run.detached.load(Ordering::Relaxed)) else {
            return false;
        };
        if run.done().is_none() {
            run.quiet.store(quiet, Ordering::Relaxed);
            run.stop(Reason::Killed);
        }
        true
    }

    /// Lets work about a command finish when the service stops.
    pub fn accompany(&self, work: impl Future<Output = ()> + Send + 'static) {
        let mut following = locked(&self.following);
        while following.try_join_next().is_some() {}
        following.spawn(work);
    }

    /// Stops the commands of a session without telling it. Whether some still ran.
    pub fn leave(&self, sid: &str) -> bool {
        let runs = locked(&self.runs);
        let own = |run: &&Arc<Run>| run.info["metadata"]["sessionID"] == *sid;
        let mut left = false;
        for run in runs.values().filter(own).filter(|run| run.done().is_none()) {
            run.quiet.store(true, Ordering::Relaxed);
            run.stop(Reason::Killed);
            left = true;
        }
        left
    }

    /// The session, name and script of the commands that run in the background.
    pub fn detached(&self) -> Vec<(String, String, String)> {
        let runs = locked(&self.runs);
        let going = |run: &&Arc<Run>| run.done().is_none() && run.detached.load(Ordering::Relaxed);
        let named = runs.values().filter(going).map(|run| {
            let owner = run.info["metadata"]["sessionID"].as_str();
            let owner = owner.unwrap_or_default().to_owned();
            (owner, run.id.clone(), run.command.clone())
        });
        named.collect()
    }

    /// Whether a command runs that somebody may wait for. A server that was left on is none.
    pub fn busy(&self) -> bool {
        let since = now().saturating_sub(RECENT.unsigned_abs());
        let runs = locked(&self.runs);
        runs.values()
            .any(|run| run.done().is_none() && run.started > since)
    }

    fn get(&self, key: &str) -> Result<Arc<Run>, Failure> {
        locked(&self.runs).get(key).cloned().ok_or_else(|| {
            let mut missing = failure(
                StatusCode::NOT_FOUND,
                "ShellNotFoundError",
                "Unknown shell command",
            );
            missing.1["id"] = json!(key);
            missing
        })
    }

    fn keep(&self, run: Arc<Run>) {
        let mut runs = locked(&self.runs);
        runs.insert(run.id.clone(), run);
        let mut ended = runs
            .values()
            .filter_map(|run| run.done().map(|end| (end.at, run.id.clone())))
            .collect::<Vec<_>>();
        ended.sort();
        let extra = ended.len().saturating_sub(KEPT);
        for (_, id) in &ended[..extra] {
            runs.remove(id);
        }
    }

    /// Deletes week-old output, at most once an hour.
    fn sweep(&self) {
        {
            let mut swept = locked(&self.swept);
            if swept.is_some_and(|last| last.elapsed() < SWEEP) {
                return;
            }
            *swept = Some(Instant::now());
        }
        let active = locked(&self.runs)
            .values()
            .filter(|run| run.done().is_none())
            .map(|run| run.file.clone())
            .collect::<Vec<_>>();
        let directory = self.directory.clone();
        tokio::task::spawn_blocking(move || {
            for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let old = entry
                    .metadata()
                    .and_then(|info| info.modified())
                    .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > RETENTION));
                if old && name.starts_with("sh_") && !active.contains(&entry.path()) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        });
    }

    /// Keeps bytes a model cannot be sent where it can read them, as long as command output.
    pub fn save(&self, bytes: &[u8], extension: &str) -> io::Result<PathBuf> {
        self.sweep();
        let key = id("sh").map_err(io::Error::other)?;
        let (path, mut file) = self.create(&format!("{key}.{extension}"))?;
        file.write_all(bytes)?;
        Ok(path)
    }

    /// The part of a text a model is shown, and the file that holds all of it when that is not everything.
    pub fn show(&self, text: String) -> io::Result<(Shown, Option<PathBuf>)> {
        if fits(&text) {
            let truncated = false;
            return Ok((Shown { text, truncated }, None));
        }
        let path = self.save(text.as_bytes(), "out")?;
        Ok((show(&path)?, Some(path)))
    }

    fn create(&self, name: &str) -> io::Result<(PathBuf, File)> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.directory)?;
        let path = self.directory.join(name);
        let file = OpenOptions::new()
            .create_new(true)
            .append(true)
            .mode(0o600)
            .open(&path)?;
        Ok((path, file))
    }
}

/// Stops the command when the call that waits for it is interrupted.
struct Waiting<'a>(Option<&'a Arc<Run>>);
impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if let Some(run) = self.0 {
            run.stop(Reason::Killed);
        }
    }
}

fn start(host: &Shared, sid: &str, request: &Request, about: Value) -> Result<Arc<Run>, String> {
    let shells = &host.shells;
    shells.sweep();
    let failed =
        |error: io::Error| format!("Unable to execute command: {}\n{error}", request.command);
    let key = id("sh").map_err(|error| error.to_string())?;
    let (path, file) = shells.create(&format!("{key}.out")).map_err(failed)?;
    let errors = file.try_clone().map_err(failed)?;
    let mut child = match request.around.split_first() {
        Some((first, rest)) => {
            let mut child = tokio::process::Command::new(first);
            child.args(rest).arg(request.program.path());
            child
        }
        None => tokio::process::Command::new(request.program.path()),
    };
    if let Some(variables) = locked(&host.surroundings).get(sid) {
        child.env_clear().envs(variables);
    }
    // The only place besides the project where a command that is held back can write.
    let own = host.tools.as_ref().and_then(|own| own.temporary.as_ref());
    let own = own.filter(|_| !request.around.is_empty());
    let places = own.into_iter().flat_map(|own| {
        [
            ("TMPDIR", own.clone()),
            ("TMPPREFIX", own.join("zsh")),
            // A compiler cache answers over a connection, which would fail every build.
            ("RUSTC_WRAPPER", PathBuf::new()),
            ("CARGO_NET_OFFLINE", "true".into()),
        ]
    });
    let mut child = child
        .args(request.program.arguments(&request.command))
        .current_dir(&request.directory)
        .env_remove("OPENCODE_PTY_HANDOFF")
        .envs(QUIET)
        .envs([
            ("AGENT", "1"),
            ("OPENCODE", "1"),
            ("OPENCODE_SESSION_ID", sid),
        ])
        .env(
            "AI_AGENT",
            std::env::var("AI_AGENT").unwrap_or_else(|_| "opencode".into()),
        )
        .envs(places)
        .stdin(Stdio::null())
        .stdout(file)
        .stderr(errors)
        .process_group(0)
        .spawn()
        .map_err(failed)?;
    let started = now();
    let mut metadata = about;
    metadata["sessionID"] = json!(sid);
    if !request.around.is_empty() {
        metadata["protected"] = json!(true);
    }
    if request.background {
        metadata["background"] = json!(true);
    }
    let run = Arc::new(Run {
        info: json!({"id":key,"command":request.command,"cwd":request.directory,
            "shell":request.program.path(),"file":path,"pid":child.id(),"metadata":metadata,
            "time":{"started":started}}),
        id: key,
        command: request.command.clone(),
        file: path,
        pid: child.id(),
        started,
        reason: Mutex::default(),
        detached: AtomicBool::default(),
        quiet: AtomicBool::default(),
        released: Notify::default(),
        end: watch::Sender::new(None),
    });
    shells.keep(run.clone());
    host.feed
        .send("shell.created", &json!({"info":run.describe()}));
    let (host, waited) = (host.clone(), run.clone());
    tokio::spawn(async move {
        let status = child.wait().await.ok();
        let reason = *locked(&waited.reason);
        waited.end.send_replace(Some(End {
            status,
            at: now().max(waited.started),
            reason,
        }));
        let info = waited.describe();
        let mut body = json!({"id":waited.id,"status":info["status"]});
        if !info["exit"].is_null() {
            body["exit"] = info["exit"].clone();
        }
        host.feed.send("shell.exited", &body);
    });
    Ok(run)
}

/// Starts a command nobody waits for.
pub fn launch(host: &Shared, sid: &str, request: &Request) -> Result<Arc<Run>, String> {
    request.check()?;
    start(host, sid, request, json!({}))
}

/// The exit code, below zero when there is none, and the output of a command once it ended. `None` when
/// it took longer than `limit` milliseconds, which stops it.
pub async fn end(run: &Arc<Run>, limit: Option<u64>) -> Option<(i32, String)> {
    let end = match limit {
        None => run.wait().await,
        Some(limit) => {
            let ended = tokio::time::timeout(Duration::from_millis(limit), run.wait()).await;
            if ended.is_err() {
                run.stop(Reason::Timeout);
                run.wait().await;
            }
            ended.ok()?
        }
    };
    let code = end.status.and_then(|status| status.code());
    Some((code.unwrap_or(-1), run.report(end, None).await.0))
}

fn state(input: &Value, texts: Vec<String>, metadata: Value) -> Value {
    let content = texts
        .iter()
        .map(|text| json!({"type":"text","text":text}))
        .collect::<Vec<_>>();
    json!({"status":"completed","input":input,"metadata":metadata,"content":content})
}

/// The recorded state of one approved command.
pub async fn execute(host: &Shared, sid: &str, mid: &str, call: &Call, request: Request) -> Value {
    let about = json!({"messageID":mid,"callID":call.id});
    let run = match request
        .check()
        .and_then(|()| start(host, sid, &request, about))
    {
        Ok(run) => run,
        Err(reason) => return skipped(&call.input, &reason),
    };
    live::progress(&host.feed, sid, call, &json!({"shellID":run.id}));
    let mut elapsed = None;
    if !request.background && super::access::unwatched() {
        // Nobody would hear of it later.
        let limit = request.timeout.unwrap_or_default();
        let mut waiting = Waiting(Some(&run));
        let ended = tokio::time::timeout(Duration::from_millis(limit), run.wait()).await;
        waiting.0 = None;
        if ended.is_err() {
            run.stop(Reason::Timeout);
            run.wait().await;
            let reason = format!("The command was stopped after {limit} ms");
            return skipped(&call.input, &reason);
        }
    }
    if !request.background {
        let limit = request.timeout.unwrap_or_default();
        let mut waiting = Waiting(Some(&run));
        let ended = tokio::select! {
            biased;
            end = run.wait() => Some(end),
            () = run.released.notified() => None,
            () = tokio::time::sleep(Duration::from_millis(limit)) => {
                elapsed = Some(limit);
                None
            }
        };
        waiting.0 = None;
        if let Some(end) = ended {
            let (text, notice, mut facts) = run.report(end, None).await;
            facts["shellID"] = json!(run.id);
            return state(
                &call.input,
                std::iter::once(text).chain(notice).collect(),
                facts,
            );
        }
    }
    run.detached.store(true, Ordering::Relaxed);
    super::jobs::tell(host, run.job(), "running");
    let left = run.left(sid);
    let kept = host.persist(move |db| db.command_runs(&left).map_err(|_| unavailable()));
    if kept.await.is_err() {
        eprintln!("ArcCode could not record that a command runs in the background.");
    }
    let limit = request.timeout.filter(|_| request.background);
    {
        let mut following = locked(&host.shells.following);
        while following.try_join_next().is_some() {}
        following.spawn(follow(host.clone(), sid.to_owned(), run.clone(), limit));
    }
    state(
        &call.input,
        vec![run.moved(elapsed), RUNNING.into()],
        json!({"status":"running","truncated":false,"shellID":run.id,"pid":run.pid}),
    )
}

/// Tells the session how a background command ended. Stopping the server stops the command, and the
/// session goes on at the next start.
async fn follow(host: Shared, sid: String, run: Arc<Run>, limit: Option<u64>) {
    if let Some(limit) = limit
        && tokio::time::timeout(Duration::from_millis(limit), run.wait())
            .await
            .is_err()
    {
        run.stop(Reason::Timeout);
    }
    let end = run.wait().await;
    if end.reason == Some(Reason::Closed) && !run.quiet.load(Ordering::Relaxed) {
        super::jobs::tell(&host, run.job(), "cancelled");
        let left = run.left(&sid);
        let told = host.persist(move |db| db.command_lost(&left).map_err(|_| unavailable()));
        match told.await {
            Ok(told) => {
                for (sid, notice) in told {
                    interactive::noticed(&host, &sid, notice);
                }
            }
            Err(_) => eprintln!("ArcCode could not record how a background command ended."),
        }
        return;
    }
    let (text, notice, mut facts) = run.report(end, limit).await;
    let stopped = end.reason == Some(Reason::Killed);
    let text = if stopped { "Cancelled".into() } else { text };
    let body = std::iter::once(text.as_str())
        .chain(notice.as_deref().filter(|_| !stopped))
        .collect::<Vec<_>>()
        .join("\n\n");
    let outcome = if stopped { "cancelled" } else { "completed" };
    super::jobs::tell(&host, run.job(), outcome);
    if stopped && run.quiet.load(Ordering::Relaxed) {
        forget(&host, &run).await;
        return;
    }
    facts["source"] = json!("shell");
    facts["shellID"] = json!(run.id);
    facts["jobID"] = json!(run.id);
    facts["state"] = json!(outcome);
    facts["outputLength"] = json!(text.encode_utf16().count());
    let message = format!(
        "<background-result kind=\"shell\" id=\"{0}\" state=\"{outcome}\" command=\"{1}\">\n{body}\n</background-result>",
        run.id, run.command
    );
    let payload = json!({"text":message,"description":run.command,"metadata":facts});
    if interactive::notify(&host, sid, payload, true)
        .await
        .is_err()
    {
        eprintln!("ArcCode could not record how a background command ended.");
        return;
    }
    forget(&host, &run).await;
}

/// Nobody has to be told about the command any more.
async fn forget(host: &Shared, run: &Run) {
    let id = run.id.clone();
    let done = host.persist(move |db| db.command_ended(&id).map_err(|_| unavailable()));
    if done.await.is_err() {
        eprintln!("ArcCode could not forget a background command.");
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Typed {
    id: Option<String>,
    command: String,
}

/// Runs a command for the user and answers once it ended. The model is told with the next prompt.
pub async fn typed(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Typed>,
) -> Result<StatusCode, Failure> {
    host.live()?;
    let host = host.owner(&sid).await?;
    if host.tools.is_none() && !host.terminals.enabled {
        return Err(unavailable());
    }
    let mid = input
        .id
        .map(|id| interactive::key(Some(id), "msg"))
        .transpose()?;
    if input.command.contains('\0') || input.command.len() > 128 * 1024 {
        return Err(invalid());
    }
    let (owner, wanted) = (sid.clone(), mid.clone());
    host.read(move |db| {
        require_session(db, &owner)?;
        match wanted {
            Some(mid) if db.taken(&mid).map_err(|_| unavailable())? => Err(failure(
                StatusCode::CONFLICT,
                "ConflictError",
                "Message ID conflicts with an existing durable record",
            )),
            _ => Ok(()),
        }
    })
    .await?;
    let request = Request::own(input.command, host.feed.directory.clone());
    let started = {
        // A server that stops waits for the commands it knows.
        let state = host.live()?.lock().await;
        if state.stopping() {
            return Err(unavailable());
        }
        request
            .check()
            .and_then(|()| start(&host, &sid, &request, json!({})))
            .map(|run| {
                let (done, ended) = oneshot::channel();
                let (shared, sid) = (host.clone(), sid.clone());
                let mut following = locked(&host.shells.following);
                while following.try_join_next().is_some() {}
                following.spawn(async move {
                    let _ = done.send(record(&shared, sid, mid, &run).await);
                });
                ended
            })
    };
    match started {
        // The command goes on without its client.
        Ok(ended) => ended.await.map_err(|_| unavailable())??,
        Err(reason) => {
            let command = request.command;
            let payload = json!({"text":format!("User shell command failed to start:\n{command}\n\n{reason}"),
                "description":command,"metadata":{"source":"shell","state":"error"}});
            interactive::notify(&host, sid, payload, false).await?;
            let mut error = failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "ServiceUnavailableError",
                &reason,
            );
            error.1["service"] = json!("shell");
            return Err(error);
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Shows a command of the user in the conversation, from its start to its end.
async fn record(
    host: &Shared,
    sid: String,
    mid: Option<String>,
    run: &Arc<Run>,
) -> Result<(), Failure> {
    let (owner, info) = (sid.clone(), run.describe());
    let opened = host.persist(move |db| {
        db.open_shell(&owner, mid.as_deref(), &info)
            .map_err(|_| unavailable())
    });
    let (recorded, body) = match opened.await {
        Ok(opened) => opened,
        Err(error) => {
            run.stop(Reason::Killed);
            return Err(error);
        }
    };
    host.feed.committed(&sid, recorded, body);
    let end = run.wait().await;
    let file = run.file.clone();
    let output = tokio::task::spawn_blocking(move || page(&file, 0, 1024 * 1024)).await;
    let output = match output {
        Ok(Ok((output, cursor, size))) => {
            json!({"output":output,"cursor":cursor,"size":size,"truncated":false})
        }
        _ => lost(),
    };
    let (owner, info) = (sid.clone(), run.describe());
    let closed = host.persist(move |db| {
        db.close_shell(&owner, &info, &output)
            .map_err(|_| unavailable())
    });
    if let Some((recorded, body)) = closed.await? {
        host.feed.committed(&sid, recorded, body);
    }
    let (text, notice, mut facts) = run.report(end, None).await;
    let stopped = matches!(end.reason, Some(Reason::Killed | Reason::Closed));
    let notice = if stopped {
        Some("Cancelled".into())
    } else {
        notice
    };
    let outcome = if stopped { "cancelled" } else { "completed" };
    if let Some(fields) = facts.as_object_mut() {
        fields.remove("status");
    }
    facts["source"] = json!("shell");
    facts["shellID"] = json!(run.id);
    facts["state"] = json!(outcome);
    let body = std::iter::once(text)
        .chain(notice)
        .collect::<Vec<_>>()
        .join("\n\n");
    let text = format!(
        "The following shell command was executed by the user:\n<background-result kind=\"shell\" id=\"{}\" state=\"{outcome}\" command=\"{}\">\n{body}\n</background-result>",
        run.id, run.command
    );
    interactive::notify(host, sid, json!({"text":text,"metadata":facts}), false).await
}

/// Lets the model go on without the commands it waits for.
pub async fn background(
    State(host): State<Shared>,
    Path(sid): Path<String>,
) -> Result<StatusCode, Failure> {
    host.live()?;
    let owner = sid.clone();
    host.read(move |db| require_session(db, &owner)).await?;
    let host = host.owner(&sid).await?;
    release(
        &host,
        sid,
        "User requested that active blocking work be moved to the background.",
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Moves the commands a conversation waits for to the background, and tells the model why.
pub async fn release(host: &Shared, sid: String, why: &str) -> Result<(), Failure> {
    let moved = {
        let runs = locked(&host.shells.runs);
        let waited = runs.values().filter(|run| {
            let about = &run.info["metadata"];
            run.done().is_none()
                && !run.detached.load(Ordering::Relaxed)
                && about["sessionID"] == *sid
                && about["background"].is_null()
        });
        waited
            .map(|run| {
                run.released.notify_one();
                format!("- shell: {}", run.command)
            })
            .collect::<Vec<_>>()
    };
    if moved.is_empty() {
        return Ok(());
    }
    let text = format!(
        "{why}\n\nBackgrounded work:\n{}\n\nThe backgrounded work is still unfinished. Move on to other work if you can. If there is nothing else useful to do, finish your response. Do not wait, sleep, poll, or report the backgrounded work as complete until a later completion notification is added to the conversation.",
        moved.join("\n")
    );
    interactive::notify(host, sid, json!({"text":text}), true).await
}

fn reply(host: &Shared, data: Value) -> Reply {
    Ok(Json(json!({"location":host.location(),"data":data})))
}

pub async fn list(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    reply(&host, json!(host.shells.list()))
}

pub async fn get(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Query(scope): Query<Scope>,
) -> Reply {
    let host = scope.select(&host).await?;
    reply(&host, host.shells.get(&key)?.describe())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Range {
    #[serde(rename = "location[directory]")]
    directory: Option<PathBuf>,
    #[serde(default)]
    cursor: u64,
    limit: Option<usize>,
}

pub async fn output(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Query(range): Query<Range>,
) -> Reply {
    let host = host.at(range.directory.as_deref()).await?;
    let file = host.shells.get(&key)?.file.clone();
    let limit = range.limit.unwrap_or(65536).min(16 * 1024 * 1024);
    let (output, cursor, size) =
        tokio::task::spawn_blocking(move || page(&file, range.cursor, limit))
            .await
            .map_err(|_| unavailable())?
            .unwrap_or_default();
    reply(
        &host,
        json!({"output":output,"cursor":cursor,"size":size,"truncated":false}),
    )
}

pub async fn remove(
    State(host): State<Shared>,
    Path(key): Path<String>,
    Query(scope): Query<Scope>,
) -> Result<StatusCode, Failure> {
    let host = scope.select(&host).await?;
    let run = host.shells.get(&key)?;
    run.stop(Reason::Killed);
    locked(&host.shells.runs).remove(&key);
    host.feed.send("shell.deleted", &json!({"id":key}));
    tokio::spawn(async move {
        run.wait().await;
        let _ = tokio::fs::remove_file(&run.file).await;
    });
    Ok(StatusCode::NO_CONTENT)
}
