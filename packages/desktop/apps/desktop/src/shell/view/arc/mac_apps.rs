//! Lets an agent use the apps of this Mac, once the user agreed to each one.
//!
//! The agreement is kept here and not in the service, whose rules know tools but not apps. Reading
//! and pressing happen on one thread, away from the window: see `window_capture_macos::control`.
use super::*;
use crate::storage;
use opencode_kernel::KernelBuilder;
use opencode_kit::client_mcp::{McpCall, McpResult};
use rune::{ShortcutError, ShortcutId};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use window_capture_macos::apps::{self, Target};
use window_capture_macos::control::{Failure, Operator, Seen};

mod tools;
mod view;

pub(crate) use tools::tools;
pub(crate) use view::{dock_stamp, form_icon, icon_of, tray};

const STORE: &str = "arc.live";
const ON: &str = "mac-apps.on.v1";
const ALWAYS: &str = "mac-apps.always.v1";
const STOP_KEYS: &str = "ctrl+alt+escape";
const FIELD: &str = "use";

/// An app in use in a conversation.
struct Use {
    session: String,
    /// The subagent that uses it, or the conversation itself.
    caller: String,
    app: Target,
    doing: String,
    stop: Arc<AtomicBool>,
}

/// A request the user has not answered yet.
struct Asked {
    form: String,
    session: String,
    app: Target,
    call: McpCall,
}

/// Shared by every window: any of them may receive a call, or the answer to its request.
struct State {
    uses: Vec<Use>,
    asked: Vec<Asked>,
    /// Conversations and the apps they may use until ArcCode quits.
    granted: Option<HashSet<(String, String)>>,
    /// Those refused, until the conversation stops working: the agent may insist, the user is not asked twice.
    refused: Vec<(String, String)>,
    keys: Keys,
    version: u64,
}

/// The shortcut that stops everything, held only while an app is in use.
enum Keys {
    Free,
    Held { window: String, id: ShortcutId },
    /// Another app has it.
    Taken,
}

static STATE: Mutex<State> = Mutex::new(State { uses: Vec::new(), asked: Vec::new(), granted: None, refused: Vec::new(), keys: Keys::Free, version: 0 });

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.schedule(crate::tick::stage::REACT_SHELL, "arc.mac-apps", |s, _, _| settle(s));
}

pub(crate) fn on() -> bool {
    storage::text(STORE, ON).as_deref() == Some("true")
}

pub(crate) fn set_on(s: &mut App, on: bool, tx: &mut Tx) {
    storage::set_json(STORE, ON, &Value::Bool(on));
    if !on {
        stop_all(s, tx);
    }
    crate::plugin_host::mcp_tools_changed();
    redraw(s);
    tx.instant();
}

/// The apps the user always allows, by name.
pub(crate) fn always() -> Vec<Target> {
    let saved = storage::text(STORE, ALWAYS).and_then(|text| serde_json::from_str::<Vec<Value>>(&text).ok());
    let text = |own: &Value, key: &str| own[key].as_str().unwrap_or_default().to_owned();
    let saved = saved.unwrap_or_default().into_iter().map(|own| Target { id: text(&own, "id"), name: text(&own, "name"), path: PathBuf::from(text(&own, "path")) });
    // One that became forbidden since is not offered back.
    let mut saved: Vec<Target> = saved.filter(|own| !own.id.is_empty() && !apps::forbidden(&own.id)).collect();
    saved.sort_by_key(|own| own.name.to_lowercase());
    saved
}

fn save(apps: &[Target]) {
    let apps: Vec<Value> = apps.iter().map(|own| json!({ "id": own.id, "name": own.name, "path": own.path.to_string_lossy() })).collect();
    storage::set_json(STORE, ALWAYS, &json!(apps));
}

/// Withdraws what was always allowed, in the conversations under way too.
pub(crate) fn forget(s: &mut App, id: &str, tx: &mut Tx) {
    let mut kept = always();
    kept.retain(|own| own.id != id);
    save(&kept);
    let sessions: Vec<String> = state().uses.iter().filter(|own| own.app.id == id).map(|own| own.session.clone()).collect();
    state().granted.get_or_insert_default().retain(|(_, own)| own != id);
    for session in sessions {
        stop(s, &session, tx);
    }
    redraw(s);
    tx.instant();
}

/// The settings are not told of what is kept here.
fn redraw(s: &mut App) {
    s.kernel.slots.get_mut(&crate::settings::SETTINGS_PAGES);
}

type Work = Box<dyn FnOnce(&mut Operator) + Send>;

/// Apps are read and used one step at a time, whatever the number of conversations.
fn work(own: Work) -> Result<(), String> {
    static LINE: OnceLock<Option<Sender<Work>>> = OnceLock::new();
    let line = LINE.get_or_init(|| {
        let (send, receive) = channel::<Work>();
        let run = move || {
            let mut operator = Operator::default();
            while let Ok(own) = receive.recv() {
                own(&mut operator);
            }
        };
        std::thread::Builder::new().name("mac-apps".into()).spawn(run).ok().map(|_| send)
    });
    let sent = line.as_ref().is_some_and(|line| line.send(own).is_ok());
    sent.then_some(()).ok_or_else(|| "Apps cannot be used right now.".to_owned())
}

/// Answers `call` when it names one of these tools, now or once the user agreed.
pub(crate) fn call(s: &mut App, call: McpCall) -> Option<McpCall> {
    if !tools::ours(&call.name) {
        return Some(call);
    }
    let refuse = |call: McpCall, why: &str| {
        call.respond(McpResult::error(why));
        None
    };
    if !on() {
        return refuse(call, "The user has not turned on the use of Mac apps. It is in Settings › Permissions.");
    }
    let Some(caller) = call.session_id.clone() else {
        return refuse(call, "Mac apps can only be used from a conversation.");
    };
    let Some(name) = call.arguments["app"].as_str().map(str::to_owned) else {
        return refuse(call, "Name the app.");
    };
    if let Err(why) = tools::steps(&call) {
        return refuse(call, &why);
    }
    let deliver = s.deliverer();
    // Looking for an app reads the disk.
    let sent = work(Box::new(move |_| {
        let found = apps::find(&name);
        deliver(Box::new(move |s: &mut App, tx: &mut Tx| {
            match found {
                None => call.respond(McpResult::error(format!("No app is called {name:?} on this Mac."))),
                Some(app) if apps::forbidden(&app.id) => {
                    call.respond(McpResult::error(format!("{} is never available to agents. Ask the user to do this part.", app.name)));
                }
                Some(app) => admit(s, app, &caller, call),
            }
            tx.instant();
        }));
    }));
    // A refused message drops the call, which answers it.
    sent.err().map(|why| eprintln!("ArcCode: {why}")).and(None)
}

/// Runs the call when the user agreed to this app, or asks.
fn admit(s: &mut App, app: Target, caller: &str, call: McpCall) {
    let session = s.root_of(caller).to_owned();
    let known = state().granted.get_or_insert_default().contains(&(session.clone(), app.id.clone()));
    if known || always().iter().any(|own| own.id == app.id) {
        return run(s, session, app, call);
    }
    if state().refused.iter().any(|(own, id)| *own == session && *id == app.id) {
        return refuse(call, &app);
    }
    let waiting = state().asked.iter().find(|own| own.app.id == app.id && s.root_of(&own.session) == session).map(|own| (own.form.clone(), own.session.clone()));
    if let Some((form, session)) = waiting {
        // One answer is enough for calls made together.
        return state().asked.push(Asked { form, session, app, call });
    }
    let form = format!("frm_mac{:x}{:04x}", opencode_platform::wall_ms(), {
        let mut state = state();
        state.version += 1;
        state.version & 0xffff
    });
    let body = view::form(&form, &app);
    let caller = caller.to_owned();
    state().asked.push(Asked { form: form.clone(), session: caller.clone(), app, call });
    s.job_async(move |server| async move {
        let sent = server.write("POST", &format!("/api/session/{caller}/form"), Some(body)).await;
        Box::new(move |_: &mut App, _: &mut Tx| {
            if let Err(error) = sent {
                for own in take(&form) {
                    own.call.respond(McpResult::error(format!("The user could not be asked: {error}")));
                }
            }
        }) as crate::jobs::Apply
    });
}

fn refuse(call: McpCall, app: &Target) {
    call.respond(McpResult::error(format!("The user did not allow the use of {}. Do not ask again: continue without it, or explain what they can do.", app.name)));
}

/// The calls that wait for the answer to `form`.
fn take(form: &str) -> Vec<Asked> {
    let mut state = state();
    state.version += 1;
    state.asked.extract_if(.., |own| own.form == form).collect()
}

/// The answers to these requests come with the events of the service.
pub(crate) fn on_event(s: &mut App, ty: &str, data: &Value) -> bool {
    if !matches!(ty, "form.replied" | "form.cancelled") {
        return false;
    }
    let waiting = data["id"].as_str().map(take).unwrap_or_default();
    let Some(first) = waiting.first() else { return false };
    let session = s.root_of(&first.session).to_owned();
    let app = first.app.clone();
    let answer = data["answer"][FIELD].as_str().unwrap_or_default();
    if !matches!(answer, "session" | "always") {
        state().refused.push((session, app.id.clone()));
        waiting.into_iter().for_each(|own| refuse(own.call, &app));
        return true;
    }
    if answer == "always" {
        let mut all = always();
        all.push(app.clone());
        save(&all);
    }
    state().granted.get_or_insert_default().insert((session.clone(), app.id));
    for own in waiting {
        run(s, session.clone(), own.app, own.call);
    }
    true
}

fn told(session: &str, app: &str, doing: String) {
    let mut state = state();
    if let Some(own) = state.uses.iter_mut().find(|own| own.session == session && own.app.id == app) {
        own.doing = doing;
        state.version += 1;
    }
}

fn run(s: &mut App, session: String, app: Target, call: McpCall) {
    let steps = match tools::steps(&call) {
        Ok(steps) => steps,
        Err(why) => return call.respond(McpResult::error(why)),
    };
    let deliver = s.deliverer();
    let stop = {
        let mut state = state();
        state.version += 1;
        let doing = tr("Looks at the window", "Regarde la fenêtre").to_owned();
        match state.uses.iter_mut().find(|own| own.session == session && own.app.id == app.id) {
            Some(own) => {
                own.doing = doing;
                own.stop.clone()
            }
            None => {
                let stop = Arc::new(AtomicBool::new(false));
                let caller = call.session_id.clone().unwrap_or_else(|| session.clone());
                state.uses.push(Use { session: session.clone(), caller, app: app.clone(), doing, stop: stop.clone() });
                stop
            }
        }
    };
    let sent = work(Box::new(move |operator| {
        let done = perform(operator, &app, &steps, &stop, |doing| {
            told(&session, &app.id, doing);
            deliver(Box::new(|_: &mut App, tx: &mut Tx| tx.instant()));
        });
        deliver(Box::new(move |s: &mut App, tx: &mut Tx| {
            answer(s, call, &app, done, tx);
            tx.instant();
        }));
    }));
    if let Err(why) = sent {
        eprintln!("ArcCode: {why}");
    }
}

struct Done {
    seen: Result<Seen, Failure>,
    /// Why the actions ended early.
    broken: Option<(usize, String)>,
}

fn perform(operator: &mut Operator, app: &Target, steps: &tools::Steps, stop: &AtomicBool, tell: impl Fn(String)) -> Done {
    let mut broken = None;
    if !steps.actions.is_empty() {
        let labels: Vec<String> = steps.actions.iter().map(|action| view::doing(action, |number| operator.called(&app.id, number))).collect();
        match operator.act(app, &steps.actions, stop, |index| tell(labels.get(index).cloned().unwrap_or_default())) {
            Ok(()) => {}
            Err((done, Failure::Other(why))) => broken = Some((done, why)),
            Err((_, failure)) => return Done { seen: Err(failure), broken },
        }
        tell(tr("Looks at the window", "Regarde la fenêtre").to_owned());
    }
    Done { seen: operator.look(app, steps.window, steps.image, stop), broken }
}

fn answer(s: &mut App, call: McpCall, app: &Target, done: Done, tx: &mut Tx) {
    use crate::settings::pages::access::Access;
    let broken = done.broken.map(|(count, why)| format!("Action {} failed: {why} The {count} before it were done.\n\n", count + 1));
    let failed = broken.is_some();
    let result = match done.seen {
        Ok(Seen { text, image }) => {
            let mut text = format!("{}{text}", broken.unwrap_or_default());
            if image.is_none() && !window_capture_macos::screen_allowed() {
                super::system::request(s, Access::Screen, tx);
                text.push_str("\n\nThere is no image: the user must allow Screen recording in Settings › Permissions. The text above is enough for most work.");
            }
            match image {
                Some(image) => McpResult::with_image(text, base64::Engine::encode(&base64::engine::general_purpose::STANDARD, image), "image/jpeg"),
                None => McpResult::text(text),
            }
        }
        Err(Failure::NotAllowed) => {
            super::system::request(s, Access::Accessibility, tx);
            McpResult::error("macOS does not let ArcCode use other apps yet. The user must allow Accessibility in Settings › Permissions. Ask them, then try again.")
        }
        Err(Failure::Stopped) => McpResult::error(format!("The user stopped the use of {}. Do not start again unless they ask.", app.name)),
        Err(Failure::Other(why)) => McpResult::error(format!("{}{why}", broken.unwrap_or_default())),
    };
    call.respond(McpResult { is_error: result.is_error || failed, ..result });
}

/// Ends every use in a conversation, and the work that led to it.
pub(crate) fn stop(s: &mut App, session: &str, tx: &mut Tx) {
    let callers: Vec<String> = {
        let mut state = state();
        state.version += 1;
        state.granted.get_or_insert_default().retain(|(own, _)| own != session);
        let ended: Vec<Use> = state.uses.extract_if(.., |own| own.session == session).collect();
        ended.into_iter().map(|own| {
            own.stop.store(true, Ordering::Release);
            own.caller
        }).collect()
    };
    let shown = matches!(&*s.route, Route::Session { id, .. } if id.as_str() == session);
    if shown {
        s.stop_tx(tx);
    }
    let mut left: Vec<String> = callers.into_iter().filter(|caller| caller != session).collect();
    if !shown {
        left.push(session.to_owned());
    }
    left.dedup();
    if !left.is_empty() {
        s.job_async(move |server| async move {
            for own in left {
                // One that already ended has nothing to stop.
                server.interrupt(&own).await.ok();
            }
            Box::new(|_: &mut App, _: &mut Tx| {}) as crate::jobs::Apply
        });
    }
    tx.instant();
}

fn stop_all(s: &mut App, tx: &mut Tx) {
    let sessions: HashSet<String> = state().uses.iter().map(|own| own.session.clone()).collect();
    for session in sessions {
        stop(s, &session, tx);
    }
}

/// Forgets what ended, and holds the shortcut for as long as something is in use.
fn settle(s: &mut App) -> bool {
    let mut state = state();
    if state.uses.is_empty() && state.asked.is_empty() && state.refused.is_empty() && matches!(state.keys, Keys::Free) {
        return false;
    }
    let before = state.uses.len();
    state.uses.retain(|own| s.busy(&own.session) || s.busy(&own.caller));
    let changed = state.uses.len() != before;
    if changed {
        state.version += 1;
    }
    state.refused.retain(|(own, _)| s.busy(own));
    // Nobody waits any more for these answers.
    let left: Vec<Asked> = state.asked.extract_if(.., |own| !s.busy(&own.session)).collect();
    keys(s, &mut state);
    drop(state);
    for Asked { form, session, .. } in left {
        s.job_async(move |server| async move {
            // It may have been answered or taken back already.
            server.cancel_form_in(&session, &form, None).await.ok();
            Box::new(|_: &mut App, _: &mut Tx| {}) as crate::jobs::Apply
        });
    }
    changed
}

fn keys(s: &App, state: &mut State) {
    let owner = match &state.keys {
        Keys::Held { window, id } => crate::windows::app_handle_of(window).map(|app| (app, *id)),
        Keys::Free | Keys::Taken => None,
    };
    if state.uses.is_empty() {
        if let Some((app, id)) = owner {
            // It fails only when the window already let go of it.
            app.unregister_shortcut(id).ok();
        }
        state.keys = Keys::Free;
        return;
    }
    if owner.is_some() || matches!(state.keys, Keys::Taken) {
        return;
    }
    let (Some(app), Ok(wanted)) = (s.app_handle(), STOP_KEYS.parse::<rune::Shortcut>()) else { return };
    state.keys = match app.register_shortcut(wanted, |s: &mut App, tx: &mut Tx| stop_all(s, tx)) {
        Ok(id) => Keys::Held { window: s.window.id.to_string(), id },
        Err(ShortcutError::NotRunning) => Keys::Free,
        Err(_) => Keys::Taken,
    };
}
