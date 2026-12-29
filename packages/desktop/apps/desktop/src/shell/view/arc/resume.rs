//! Resumes a conversation once the usage limit that stopped it resets.
//!
//! The wait is a one-time automation on the server, so it survives an app restart. This module
//! plans it, shows it over the composer, and removes it when the work restarts some other way.
use super::*;
use opencode_kit::client::AutomationEndpoint;
use opencode_kit::model::{AutomationAction, AutomationInfo, AutomationStatus};
use rune::LocalTime;
use rune::time::Instant;
use serde_json::{Value, json};
use session_view::turn_errors::{date_time, short_time};
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Also identifies this module's automations in the server's list.
const PROMPT: &str = "The usage limit that stopped this conversation has reset. Continue the interrupted work from where it stopped. If nothing is left to do, say so in one sentence.";
/// Providers can lag their own reset time, and a failed resume waits longer each time.
const DELAYS_MS: [i64; 5] = [60_000, 120_000, 300_000, 900_000, 900_000];
const MAX_WAIT_MS: i64 = 8 * 86_400_000;
const RELOAD: Duration = Duration::from_secs(30);
const TUCK: f32 = 12.0;

struct Wait {
    /// The refused step, so a sibling window's copy of its events is not taken for new work.
    message: String,
    at: i64,
    /// Absent until the server has created the automation.
    automation: Option<String>,
}

enum Loading {
    Due(Option<Instant>),
    Running,
    Done,
}

/// Shared by every window: each receives the same events, and only one may plan a resume.
struct Waits {
    sessions: BTreeMap<String, Wait>,
    /// The last refused step handled in each session.
    handled: BTreeMap<String, String>,
    /// Resumes in a row that ran into a limit again.
    tries: BTreeMap<String, usize>,
    loading: Loading,
    version: u64,
}

static WAITS: Mutex<Waits> = Mutex::new(Waits {
    sessions: BTreeMap::new(),
    handled: BTreeMap::new(),
    tries: BTreeMap::new(),
    loading: Loading::Due(None),
    version: 0,
});

fn waits() -> MutexGuard<'static, Waits> {
    WAITS.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Waits {
    fn insert(&mut self, session: &str, wait: Wait) {
        self.sessions.insert(session.to_owned(), wait);
        self.version += 1;
    }

    fn remove(&mut self, session: &str) -> Option<Wait> {
        let wait = self.sessions.remove(session)?;
        self.version += 1;
        Some(wait)
    }
}

/// When the refused limit resets (epoch ms), from what the provider reported.
fn reset_at(error: &Value, created: i64) -> Option<i64> {
    if !matches!(
        error["type"].as_str()?,
        "provider.quota" | "provider.rate-limit" | "provider.go-limit" | "provider.chatgpt-limit"
    ) {
        return None;
    }
    let after = |ms: f64| (ms.is_finite() && ms >= 0.0).then(|| created.saturating_add(ms as i64));
    error["retryAfterMs"].as_f64().and_then(after).or_else(|| {
        let body: Value = serde_json::from_str(error["response"]["body"].as_str()?).ok()?;
        [&body["error"], &body].into_iter().find_map(|v| {
            v["resets_at"]
                .as_i64()
                .and_then(|seconds| seconds.checked_mul(1000))
                .or_else(|| v["resets_in_seconds"].as_f64().and_then(|seconds| after(seconds * 1000.0)))
        })
    })
}

pub(crate) fn on_event(s: &mut App, ty: &str, session: &str, data: &Value, deleted: &[String]) -> bool {
    if !projects::local(s) {
        return false;
    }
    let mut changed = false;
    for id in deleted {
        changed |= withdraw(s, id);
    }
    match ty {
        "session.archived" => changed |= withdraw(s, session),
        "session.step.started" => {
            let step = data["assistantMessageID"].as_str().unwrap_or("");
            let same = waits().sessions.get(session).is_some_and(|wait| wait.message == step);
            if !same {
                changed |= withdraw(s, session);
            }
        }
        "session.step.ended" => {
            waits().tries.remove(session);
        }
        "session.step.failed" => changed |= plan(s, session, data),
        _ => {}
    }
    changed
}

fn plan(s: &mut App, session: &str, data: &Value) -> bool {
    let now = *s.now_ms;
    let created = data["eventCreated"].as_i64().unwrap_or(now);
    let Some(message) = data["assistantMessageID"].as_str().filter(|id| !id.is_empty()) else {
        return false;
    };
    let Some(reset) = reset_at(&data["error"], created) else {
        return false;
    };
    let at = {
        let mut waits = waits();
        if waits.handled.get(session).is_some_and(|id| id == message) {
            return false;
        }
        waits.handled.insert(session.to_owned(), message.to_owned());
        let tries = waits.tries.entry(session.to_owned()).or_default();
        let Some(delay) = DELAYS_MS.get(*tries) else {
            return false;
        };
        *tries += 1;
        let at = reset.max(now).saturating_add(*delay);
        if at - now > MAX_WAIT_MS {
            return false;
        }
        waits.insert(session, Wait { message: message.to_owned(), at, automation: None });
        at
    };
    let (session, message) = (session.to_owned(), message.to_owned());
    s.job_async(move |server| async move {
        let created = create(&server, &session, at).await;
        // The work may have restarted, or the wait been cancelled, while the request was out.
        let kept = {
            let mut waits = waits();
            match (&created, waits.sessions.get_mut(&session)) {
                (Ok(Some(id)), Some(wait)) if wait.message == message => {
                    wait.automation = Some(id.clone());
                    waits.version += 1;
                    true
                }
                (_, Some(wait)) if wait.message == message => {
                    waits.remove(&session);
                    false
                }
                _ => false,
            }
        };
        let failed = match created {
            Ok(Some(id)) if !kept => server.delete_automation(&id).await.is_err(),
            Ok(_) => false,
            Err(()) => true,
        };
        Box::new(move |s: &mut App, tx: &mut Tx| {
            if failed {
                crate::status_toast::fail(
                    s,
                    t!("common.requestFailed"),
                    tr(
                        "The automatic resume could not be set up.",
                        "La reprise automatique n’a pas pu être programmée.",
                    ),
                );
            }
            crate::windows::wake_all_windows();
            tx.instant();
        }) as crate::jobs::Apply
    });
    crate::windows::wake_all_windows();
    true
}

/// The new automation's id, or `None` for a subagent, which reports to its parent instead.
async fn create(server: &opencode_kit::client::Server, session: &str, at: i64) -> Result<Option<String>, ()> {
    let info = server
        .get_within(&format!("/api/session/{session}"), Duration::from_secs(10))
        .await
        .map_err(drop)?;
    if info["data"]["parentID"].is_string() {
        return Ok(None);
    }
    let seconds = ((at - crate::wall_ms()) / 1000).max(1);
    let body = json!({
        "sessionID": session,
        "name": tr("Resume after usage limit", "Reprise après la limite"),
        "trigger": { "type": "at", "at": format!("in {seconds} seconds") },
        "action": { "type": "prompt", "prompt": PROMPT },
    });
    let reply = server
        .write("POST", "/api/experimental/automation", Some(body))
        .await
        .map_err(drop)?;
    reply["data"]["id"].as_str().map(|id| Some(id.to_owned())).ok_or(())
}

/// Drops the wait because the conversation moved on without it.
fn withdraw(s: &mut App, session: &str) -> bool {
    let Some(wait) = waits().remove(session) else {
        return false;
    };
    if let Some(id) = wait.automation {
        s.job_async(move |server| async move {
            // A leftover only sends a prompt that says to stop when nothing is left to do.
            drop(server.delete_automation(&id).await);
            Box::new(|_: &mut App, _: &mut Tx| {}) as crate::jobs::Apply
        });
    }
    crate::windows::wake_all_windows();
    true
}

/// Reads the waits an earlier launch left on the server, and clears the ones that already ran.
pub(crate) fn load(s: &mut App, tx: &mut Tx) -> bool {
    if !s.live() || s.window.is_settings() || !projects::local(s) {
        return false;
    }
    {
        let mut waits = waits();
        match waits.loading {
            Loading::Due(Some(at)) if at > Instant::now() => {
                tx.wake_after(at - Instant::now());
                return false;
            }
            Loading::Due(_) => waits.loading = Loading::Running,
            Loading::Running | Loading::Done => return false,
        }
    }
    s.job_async(|server| async move {
        let listed = server.list_automations().await;
        let mut spent = Vec::new();
        {
            let mut waits = waits();
            match listed {
                Ok(AutomationEndpoint::Supported(items)) => {
                    waits.loading = Loading::Done;
                    for item in items.into_iter().filter(ours) {
                        match (item.status, item.session_id, item.next_due_at) {
                            (AutomationStatus::Active, Some(session), Some(at)) => {
                                if !waits.sessions.contains_key(&session) {
                                    waits.insert(&session, Wait { message: String::new(), at, automation: Some(item.id) });
                                }
                            }
                            (AutomationStatus::Done, ..) => spent.push(item.id),
                            _ => {}
                        }
                    }
                }
                Ok(AutomationEndpoint::Unsupported) => waits.loading = Loading::Done,
                Err(_) => waits.loading = Loading::Due(Some(Instant::now() + RELOAD)),
            }
        }
        for id in spent {
            drop(server.delete_automation(&id).await);
        }
        Box::new(|_: &mut App, tx: &mut Tx| {
            crate::windows::wake_all_windows();
            tx.instant();
        }) as crate::jobs::Apply
    });
    false
}

fn ours(item: &AutomationInfo) -> bool {
    matches!(&item.action, AutomationAction::Prompt { prompt, .. } if prompt == PROMPT)
}

#[derive(Clone, Copy)]
enum Choice {
    Now,
    Cancel,
}

fn choose(s: &mut App, session: String, id: String, choice: Choice, tx: &mut Tx) {
    s.job_async(move |server| async move {
        let done = match choice {
            Choice::Now => server.run_automation(&id).await.is_ok(),
            Choice::Cancel => server.delete_automation(&id).await.is_ok(),
        };
        Box::new(move |s: &mut App, tx: &mut Tx| {
            match (done, choice) {
                (true, Choice::Cancel) => {
                    let mut waits = waits();
                    if waits.sessions.get(&session).is_some_and(|wait| wait.automation.as_ref() == Some(&id)) {
                        waits.remove(&session);
                    }
                }
                // The restarted step removes the wait.
                (true, Choice::Now) => {}
                (false, _) => crate::status_toast::fail(
                    s,
                    t!("common.requestFailed"),
                    tr("Try again.", "Réessayez."),
                ),
            }
            crate::windows::wake_all_windows();
            tx.instant();
        }) as crate::jobs::Apply
    });
    tx.instant();
}

pub(super) fn version() -> u64 {
    waits().version
}

/// When each stopped conversation goes on.
pub(super) fn planned() -> BTreeMap<String, i64> {
    waits().sessions.iter().map(|(id, wait)| (id.clone(), wait.at)).collect()
}

/// Changes with what [`tray`] shows for `session`; `None` while nothing waits there.
pub(crate) fn dock_stamp(s: &App, session: &str) -> Option<(u64, i64)> {
    let waits = waits();
    waits.sessions.contains_key(session).then(|| (waits.version, s.now_minute_ms()))
}

pub(crate) fn tray(s: &App, p: &Pal, session: &str) -> Option<El> {
    let (at, automation) = {
        let waits = waits();
        let wait = waits.sessions.get(session)?;
        (wait.at, wait.automation.clone())
    };
    let (time, today) = (LocalTime::at(at), LocalTime::at(s.now_minute_ms()));
    let same_day = (time.year, time.month, time.day) == (today.year, today.month, today.day);
    let when = if same_day { short_time(time) } else { date_time(time) };
    let title = tr("Usage limit reached.", "Limite atteinte.");
    let label = format!("{title} {} {when}", tr("Resumes:", "Reprise :"));
    let action = |key: &str, name: &str, choice: Choice, id: &str| {
        let (session, id) = (session.to_owned(), id.to_owned());
        crate::go_limit::small_button(p, key.to_owned(), name.to_owned(), matches!(choice, Choice::Now)).on_press(
            move |s: &mut App, tx: &mut Tx| choose(s, session.clone(), id.clone(), choice, tx),
        )
    };
    let actions = automation.map(|id| {
        row()
            .key("arc-resume-actions")
            .center_y()
            .gap(4.0)
            .child(action("arc-resume-cancel", t!("common.cancel"), Choice::Cancel, &id))
            .child(action("arc-resume-now", tr("Resume", "Reprendre"), Choice::Now, &id))
    });
    Some(
        row()
            .key("arc-resume")
            .role("status")
            .label(label.clone())
            .w_full()
            .max_w(opencode_ui::style::dock_w())
            .mb(-TUCK)
            .pl(12.0)
            .pr(6.0)
            .pt(6.0)
            .pb(TUCK + 6.0)
            .gap(10.0)
            .radius(10.0)
            .fill(p.bg_base)
            .box_shadow(Pal::ring_in(p.border))
            .center_y()
            .child(
                text(label)
                    .key("arc-resume-message")
                    .font(UI)
                    .color(p.muted)
                    .spans(vec![rune::Span::new(0, title.len()).weight(530.0).color(p.text)])
                    .truncate_fade()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .children(actions),
    )
}

#[cfg(not(target_arch = "wasm32"))]
rune_register::register!(crate::scenes::SCENE_LIST: crate::scenes::Scene = [
    ("arc-resume", |s| {
        crate::scenes::open_settled(s);
        let Route::Session { id, .. } = (*s.route).clone() else { return };
        let error = json!({
            "type": "provider.quota",
            "message": "You've hit your session limit.",
            "response": { "body": json!({ "error": { "type": "usage_limit_reached", "resets_in_seconds": 5400 } }).to_string() },
        });
        let at = reset_at(&error, *s.now_ms).unwrap_or_default() + DELAYS_MS[0];
        waits().insert(&id, Wait { message: String::new(), at, automation: Some("aut_scene".to_owned()) });
    }),
]);
