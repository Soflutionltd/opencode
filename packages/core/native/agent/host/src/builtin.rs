//! Runs the built-in tools for one session, asking for approval between their stages.
use super::{
    Failure, Shared,
    edits::{Effect, Policy, policy},
    interactive::{Call, skipped},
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

/// Reading and searching the project needs no approval, except for files that usually hold
/// secrets. Changes and paths outside the project always ask. Session rules come after.
fn fallback(action: &str) -> impl Fn(&str) -> Effect {
    let looks = matches!(action, "read" | "glob" | "grep");
    let read = action == "read";
    move |resource| {
        let name = resource
            .rsplit('/')
            .next()
            .unwrap_or(resource)
            .to_lowercase();
        let secret =
            (name.ends_with(".env") || name.contains(".env.")) && !name.ends_with(".env.example");
        if looks && !(read && secret) {
            Effect::Allow
        } else {
            Effect::Ask
        }
    }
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
        Ok(output) => Ok(
            json!({"status":"completed","input":call.input,"metadata":output.metadata,
            "content":[{"type":"text","text":output.text}]}),
        ),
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
    let request = blocking(move || arccode_tools::shell::open(&place, &input))
        .await?
        .map_err(Halt::Refused)?;
    // A rule cannot be matched against commands the scanner could not find.
    if let Some(reason) = request.opaque
        && policy(host, sid).await?.denies(&call.name)?
    {
        return Err(Halt::Refused(format!(
            "Portable shell scanner cannot analyze command: {reason}. A shell deny rule is configured and the command cannot be checked against it; rewrite it without eval or other dynamic execution."
        )));
    }
    for ask in &request.asks {
        ask_for(host, sid, mid, call, ask).await?;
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
    let rules = policy(host, sid).await?;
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

fn readable(rules: &Policy, resource: &str) -> bool {
    matches!(
        rules.effect("read", &[resource.to_owned()], fallback("read")),
        Ok(Effect::Allow)
    )
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| unavailable())
}

async fn ask_for(host: &Shared, sid: &str, mid: &str, call: &Call, ask: &Ask) -> Result<(), Halt> {
    let (resources, about) = (&ask.resources, &ask.metadata);
    approve(host, sid, mid, call, ask.action, resources, about).await
}

/// Returns once the session's rules or the user allow the action.
pub async fn approve(
    host: &Shared,
    sid: &str,
    mid: &str,
    call: &Call,
    action: &str,
    resources: &[String],
    metadata: &Value,
) -> Result<(), Halt> {
    let (send, receive) = oneshot::channel();
    {
        // Rules cannot change between this check and the request it makes.
        let mut state = host.live()?.lock().await;
        let effect = policy(host, sid)
            .await?
            .effect(action, resources, fallback(action))?;
        match effect {
            Effect::Allow => return Ok(()),
            Effect::Deny => {
                return Err(Halt::Refused(format!(
                    "A rule of this session blocks {} on {}.",
                    action,
                    resources.join(", ")
                )));
            }
            Effect::Ask => {}
        }
        let key = id("per").map_err(|_| unavailable())?;
        let request = json!({"id":key,"sessionID":sid,"action":action,"resources":resources,
            "metadata":metadata,"source":{"type":"tool","messageID":mid,"id":call.id}});
        state.permissions.ask(sid, request.clone(), Some(send))?;
        host.feed.send("permission.asked", &request);
    }
    if receive.await.map_err(|_| unavailable())? {
        return Ok(());
    }
    Err(super::failure(
        StatusCode::FORBIDDEN,
        "PermissionDenied",
        "Tool not approved",
    )
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_secrets_changes_and_outside_paths_ask() {
        for (action, resource, effect) in [
            ("read", "src/main.rs", Effect::Allow),
            ("read", ".env", Effect::Ask),
            ("read", "deploy/prod.env", Effect::Ask),
            ("read", ".env.local", Effect::Ask),
            ("read", ".env.example", Effect::Allow),
            ("read", "environment.ts", Effect::Allow),
            ("grep", ".env", Effect::Allow),
            ("glob", "**/*", Effect::Allow),
            ("edit", "src/main.rs", Effect::Ask),
            ("external_directory", "/tmp/*", Effect::Ask),
        ] {
            assert_eq!(fallback(action)(resource), effect, "{action} {resource}");
        }
    }
}
