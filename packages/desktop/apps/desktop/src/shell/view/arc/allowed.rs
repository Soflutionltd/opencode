//! The commands the user always allows, which Settings › Permissions lists and takes back.
use super::*;
use crate::settings::{
    SETTINGS_PAGES,
    pages::{Page, access::Kept},
};
use opencode_kernel::{KernelBuilder, Slot};
use serde_json::Value;

static STATE: Slot<State> = Slot::new();
const ROUTE: &str = "/api/permission/saved";

#[derive(Default)]
struct State {
    /// Whether the page that is open was filled.
    asked: bool,
    kept: Vec<Saved>,
}

#[derive(Clone)]
struct Saved {
    id: String,
    command: String,
    project: String,
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&STATE);
    b.schedule(crate::tick::stage::REACT_SHELL, "arc.allowed", |s, _, _| settle(s));
}

/// Reads them each time the page opens, since a conversation may have added one.
fn settle(s: &mut App) -> bool {
    let shown = s.settings_open() && s.kernel.slots.untracked(&SETTINGS_PAGES).page == Page::Access;
    if s.kernel.slots.untracked(&STATE).asked == shown || !enabled() || !s.persists() {
        return false;
    }
    s.kernel.slots.get_mut(&STATE).asked = shown;
    if shown {
        read(s);
    }
    false
}

fn read(s: &mut App) {
    s.job_async(move |server| async move {
        let found = server.get(&format!("{ROUTE}?projectID=*")).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            let found = match found {
                Ok(found) => found,
                Err(why) => {
                    eprintln!("ArcCode: the commands always allowed could not be read: {why}");
                    return;
                }
            };
            let text = |own: &Value, key: &str| own[key].as_str().unwrap_or_default().to_owned();
            let commands = found["data"].as_array().into_iter().flatten();
            let commands = commands.filter(|own| own["action"].as_str().is_some_and(|action| action.starts_with("shell")));
            let kept = commands.map(|own| Saved { id: text(own, "id"), command: text(own, "resource"), project: text(own, "projectID") });
            s.kernel.slots.get_mut(&STATE).kept = kept.collect();
            redraw(s, tx);
        }) as crate::jobs::Apply
    });
}

/// The settings are not told of what is kept here.
fn redraw(s: &mut App, tx: &mut Tx) {
    s.kernel.slots.get_mut(&SETTINGS_PAGES);
    tx.instant();
}

pub(crate) fn list(s: &App) -> Vec<Kept> {
    let kept = s.kernel.slots.get(&STATE).kept.iter().rev();
    let project = |id: &str| s.projects.iter().find(|own| own.id == id).map(|own| own.name.clone());
    kept.map(|own| Kept { id: own.id.clone(), command: own.command.clone(), project: project(&own.project).unwrap_or_default() }).collect()
}

pub(crate) fn forget(s: &mut App, id: &str, tx: &mut Tx) {
    let route = format!("{ROUTE}/{id}");
    s.kernel.slots.get_mut(&STATE).kept.retain(|own| own.id != id);
    redraw(s, tx);
    s.job_async(move |server| async move {
        let sent = server.write("DELETE", &route, None).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            if let Err(why) = sent {
                crate::status_toast::fail(s, t!("common.requestFailed"), why.to_string());
                tx.instant();
                // It still counts, so it shows again.
                read(s);
            }
        }) as crate::jobs::Apply
    });
}
