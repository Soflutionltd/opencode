//! Runs the built-in tools for one session, asking for approval between their stages.
use super::{
    Failure, Shared,
    access::{Access, Verdict, Wanted, access},
    interactive::{Call, skipped},
    permissions::Answer,
    unavailable,
};
use arccode_server::conversation::id;
use arccode_tools::{Ask, Prepared, Root, shell::Request};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::oneshot;

pub fn root(directory: &Path, data: &Path, outputs: PathBuf) -> Root {
    Root {
        directory: directory.to_owned(),
        home: std::env::home_dir().filter(|home| home.is_absolute()),
        outputs: Some(outputs),
        temporary: temporary(data),
    }
}

fn temporary(data: &Path) -> Option<PathBuf> {
    let folder = data.join("tmp");
    let mut builder = std::fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(&folder).ok()?;
    folder.canonicalize().ok()
}

/// Ends a search when the execution that waits for it is interrupted.
struct Stop(Arc<AtomicBool>);
impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub enum Halt {
    /// Told to the model, which can go on.
    Refused(String),
    /// Ends the execution.
    Ended(Failure),
}
impl Halt {
    pub fn reason(self) -> String {
        match self {
            Self::Refused(reason) => reason,
            Self::Ended(failure) => super::codemode::reason(&failure),
        }
    }
}
impl From<Failure> for Halt {
    fn from(failure: Failure) -> Self {
        Self::Ended(failure)
    }
}

pub async fn execute(
    host: &Shared,
    sid: &str,
    mid: &str,
    root: &Root,
    call: &Call,
) -> Result<Value, Failure> {
    if call.name == arccode_tools::shell::NAME {
        return match command(host, sid, mid, root, call).await {
            Ok(request) => Ok(super::shell::execute(host, sid, mid, call, request).await),
            Err(Halt::Refused(reason)) => Ok(skipped(&call.input, &reason)),
            Err(Halt::Ended(failure)) => Err(failure),
        };
    }
    match run(host, sid, mid, root, call).await {
        Ok(output) => {
            let shown = output.media.iter().map(super::attach::shown);
            let content = [json!({"type":"text","text":output.text})];
            let content = content.into_iter().chain(shown).collect::<Vec<_>>();
            Ok(
                json!({"status":"completed","input":call.input,"metadata":output.metadata,"content":content}),
            )
        }
        Err(Halt::Refused(reason)) => Ok(skipped(&call.input, &reason)),
        Err(Halt::Ended(failure)) => Err(failure),
    }
}

/// The paths the calls of a step read inside the project.
pub fn reads(root: &Root, calls: &[Call], parts: &[Value]) -> Vec<PathBuf> {
    let done = calls.iter().zip(parts);
    done.filter(|(call, part)| call.name == "read" && part["state"]["status"] == "completed")
        .filter_map(|(call, _)| root.resolve_inside(call.input["path"].as_str()?))
        .collect()
}

/// A shell command with every approval it needs.
async fn command(
    host: &Shared,
    sid: &str,
    mid: &str,
    root: &Root,
    call: &Call,
) -> Result<Request, Halt> {
    let (place, input) = (root.clone(), call.input.clone());
    let mut request = blocking(move || arccode_tools::shell::open(&place, &input))
        .await?
        .map_err(Halt::Refused)?;
    // A rule cannot be matched against commands the scanner could not find.
    if let Some(reason) = request.opaque
        && access(host, sid).await?.denies(&call.name)?
    {
        return Err(Halt::Refused(format!(
            "Portable shell scanner cannot analyze command: {reason}. A shell deny rule is configured and the command cannot be checked against it; rewrite it without eval or other dynamic execution."
        )));
    }
    if !request.outside {
        let own = access(host, sid).await?;
        if own.holds(&request.asks)?
            && let Some(around) = held(host, root).await?
        {
            own.note(call.name.clone(), "allow", "conversation".into())
                .await?;
            request.around = around;
            return Ok(request);
        }
    }
    for ask in &request.asks {
        ask_for(host, sid, mid, call, ask).await?;
    }
    Ok(request)
}

/// What holds a command back in the project of a conversation.
async fn held(host: &Shared, root: &Root) -> Result<Option<Vec<String>>, Failure> {
    let (project, home) = (host.feed.directory.clone(), root.home.clone());
    let outputs = root.outputs.clone();
    let Some(temporary) = root.temporary.clone() else {
        return Ok(None);
    };
    blocking(move || super::cage::around(&project, home.as_deref(), &temporary, outputs.as_deref()))
        .await
}

/// A command that runs when nobody is there, with every approval it needs when `about` says what for.
/// Without a call to answer for, only what the rules allow is approved.
pub async fn unattended(
    host: &Shared,
    sid: &str,
    caller: Option<(&str, &Call)>,
    command: &str,
    about: Option<&Value>,
) -> Result<Request, Halt> {
    let root = host.tools.clone().ok_or_else(unavailable)?;
    let input = json!({"command":command,"background":true});
    let opened = blocking(move || arccode_tools::shell::open(&root, &input)).await?;
    let mut request = opened.map_err(Halt::Refused)?;
    let Some(about) = about else {
        return Ok(request);
    };
    let name = arccode_tools::shell::NAME;
    if let Some(reason) = request.opaque
        && access(host, sid).await?.denies(name)?
    {
        return Err(Halt::Refused(format!(
            "The command cannot be checked against the rules: {reason}"
        )));
    }
    for ask in std::mem::take(&mut request.asks) {
        // Only this command is approved, not others like it.
        let wanted = Wanted {
            action: ask.action,
            resources: &ask.resources,
            save: &[],
            metadata: about,
        };
        match caller {
            Some((mid, call)) => approve(host, sid, mid, call, &wanted).await?,
            None if access(host, sid).await?.allows(&wanted)? => {}
            None => {
                return Err(Halt::Refused(format!(
                    "Permission denied: {} ({})",
                    ask.action,
                    ask.resources.join(", ")
                )));
            }
        }
    }
    Ok(request)
}

async fn run(
    host: &Shared,
    sid: &str,
    mid: &str,
    root: &Root,
    call: &Call,
) -> Result<arccode_tools::Output, Halt> {
    let (place, name, input) = (root.clone(), call.name.clone(), call.input.clone());
    let opened =
        blocking(move || arccode_tools::open(&place, &name, &input).ok_or_else(unavailable))
            .await??;
    let opened = opened.map_err(Halt::Refused)?;
    for ask in &opened.asks {
        ask_for(host, sid, mid, call, ask).await?;
    }
    let rules = access(host, sid).await?;
    let stop = Stop(Arc::default());
    let flag = stop.0.clone();
    let prepared = blocking(move || opened.prepare(|resource| readable(&rules, resource), &flag))
        .await?
        .map_err(Halt::Refused)?;
    let change = match prepared {
        Prepared::Done(output) => return Ok(output),
        Prepared::Change(change) => change,
    };
    ask_for(host, sid, mid, call, &change.ask).await?;
    blocking(move || change.commit())
        .await?
        .map_err(Halt::Refused)
}

fn readable(rules: &Access, resource: &str) -> bool {
    let wanted = Wanted {
        action: "read",
        resources: &[resource.to_owned()],
        save: &[],
        metadata: &json!({}),
    };
    matches!(rules.allows(&wanted), Ok(true))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| unavailable())
}

pub async fn ask_for(
    host: &Shared,
    sid: &str,
    mid: &str,
    call: &Call,
    ask: &Ask,
) -> Result<(), Halt> {
    let wanted = Wanted {
        action: ask.action,
        resources: &ask.resources,
        save: &ask.save,
        metadata: &ask.metadata,
    };
    approve(host, sid, mid, call, &wanted).await
}

/// Returns once the rules or the user allow the action.
pub async fn approve(
    host: &Shared,
    sid: &str,
    mid: &str,
    call: &Call,
    wanted: &Wanted<'_>,
) -> Result<(), Halt> {
    let (send, receive) = oneshot::channel();
    {
        // Rules cannot change between this check and the request it makes.
        let mut state = host.live()?.lock().await;
        let access = access(host, sid).await?;
        let planning = access.agent == super::agents::PLAN;
        let planning = planning && matches!(&*call.name, "edit" | "write" | "patch");
        let verdict = access.verdict(wanted).await?;
        // A model-supplied path is not a user instruction, even under full access.
        let verdict = if wanted.action == "history_external" && !matches!(verdict, Verdict::Deny(_))
        {
            Verdict::Ask {
                save: Vec::new(),
                metadata: json!({"required":true,"input":wanted.metadata}),
                message: Some("Read conversation history from this other project once?".into()),
            }
        } else {
            verdict
        };
        let source = json!({"type":"tool","messageID":mid,"id":call.id});
        let key = id("per").map_err(|_| unavailable())?;
        let request = match verdict {
            Verdict::Allow => return Ok(()),
            Verdict::Deny(_) if planning => {
                return Err(Halt::Refused(format!(
                    "Cannot use {} to modify files outside the Plan directory: {}",
                    call.name,
                    super::agents::plans()
                )));
            }
            Verdict::Deny(reason) => return Err(Halt::Refused(reason)),
            asked => super::permissions::request(&key, sid, wanted, asked, Some(source)),
        };
        state
            .permissions
            .ask(sid, host, request.clone(), Some(send))?;
        host.feed.send("permission.asked", &request);
    }
    match receive.await.map_err(|_| unavailable())? {
        Answer::Allowed => Ok(()),
        Answer::Corrected(advice) => Err(Halt::Refused(advice)),
        Answer::Declined => Err(super::failure(
            StatusCode::FORBIDDEN,
            "PermissionDenied",
            "The user declined this tool call",
        )
        .into()),
    }
}
