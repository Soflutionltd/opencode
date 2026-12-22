//! Project actions use a fresh, server-scoped snapshot, independent of sidebar page limits.
use opencode_i18n::t;
use opencode_kernel::AppOverlays as _;
use opencode_kit::model::{Project, SessionInfo};
use opencode_kit::servers::ServerKey;
use rune::Tx;

use super::{BULK_DELETE_OVERLAY_ID, SIDEBAR_SELECTION};
use crate::{App, Source, servers::runtime, status_toast};

use crate::view::arc::projects::{Group, find, groups};

enum Target {
    Project(Project),
    Folders(Group),
}

pub(crate) enum Action {
    Archive,
    Restore,
    Section(Option<String>),
    Confirm,
    Delete(Vec<String>),
}

pub(super) struct Removal {
    server: ServerKey,
    project: Project,
    remaining: rustc_hash::FxHashSet<String>,
}

// Reuse the native deferred delete path. Undo and refused writes both unhide a chat.
// Keep the project visible and pinned unless every server write actually succeeds.
pub(crate) fn retained(s: &mut App, server: &ServerKey, id: &str) {
    if s.kernel.slots.untracked(&SIDEBAR_SELECTION).removing.as_ref()
        .is_some_and(|pending| pending.server == *server && pending.remaining.contains(id))
    {
        s.kernel.slots.get_mut(&SIDEBAR_SELECTION).removing = None;
    }
}

pub(crate) fn removed(s: &mut App, server: &ServerKey, gone: &[String], tx: &mut Tx) {
    if s.kernel.slots.untracked(&SIDEBAR_SELECTION).removing.is_none() {
        return;
    }
    let store = s.kernel.slots.get_mut(&SIDEBAR_SELECTION);
    let Some(pending) = store.removing.as_mut() else { return };
    if pending.server != *server {
        return;
    }
    for id in gone {
        pending.remaining.remove(id);
    }
    if pending.remaining.is_empty() && let Some(done) = store.removing.take() {
        close(s, server, &done.project, tx);
    }
}

fn close(s: &mut App, server: &ServerKey, project: &Project, tx: &mut Tx) {
    let safe = runtime::with_server(s, server, |s| {
        s.project(&project.id).is_some_and(|current| current.directory == project.directory)
            && !s.sessions.iter().any(|chat| belongs(s, project, chat, false))
    });
    if safe != Some(true) {
        return changed(s);
    }
    let key = format!("project:{}\0{}", server.as_str(), project.id);
    if crate::tabs::sections::state(s).pinned_groups.contains(&key) {
        crate::tabs::sections::sessions::toggle_project_pin(s, key);
    }
    s.close_project(server, &project.id, tx);
}

// A folder inferred from a parent path is not proof of ownership.
fn belongs(s: &App, project: &Project, chat: &SessionInfo, archived: bool) -> bool {
    let matches = if chat.project.is_empty() || chat.project == "global" {
        !project.directory.is_empty() && opencode_kit::path::same_directory(&chat.directory, &project.directory)
    } else {
        chat.project.as_str() == project.id
    };
    let grouped = crate::view::arc::projects::local(s)
        && crate::view::arc::projects::find(crate::view::arc::projects::groups(s), &chat.directory).is_some();
    matches && !grouped && chat.parent.is_none() && !chat.id.is_empty() && !chat.is_projectless()
        && !crate::view::is_automation(&chat.title) && chat.is_archived() == archived
        && s.project_for_session(chat).is_some_and(|owner| owner.id == project.id)
}

fn changed(s: &mut App) {
    status_toast::fail(s, t!("common.requestFailed"), t!("common.retry"));
}

pub(crate) fn apply(s: &mut App, server: &ServerKey, project: &Project, action: Action, tx: &mut Tx) {
    schedule(s, server, Target::Project(project.clone()), action, tx);
}

pub(crate) fn apply_group(s: &mut App, group: Group, action: Action, tx: &mut Tx) {
    schedule(s, &ServerKey::sidecar(), Target::Folders(group), action, tx);
}

fn schedule(s: &mut App, server: &ServerKey, target: Target, action: Action, tx: &mut Tx) {
    let restore = matches!(action, Action::Restore);
    let scheduled = runtime::with_server(s, server, |s| {
        let server = server.clone();
        match &*s.source {
            Source::Fixture => {
                let mut roots = s.sessions.to_vec();
                roots.extend_from_slice(s.inbox_archived());
                finish(s, server, target, action, roots, tx);
            }
            Source::Live { writes: Some(_), .. } => {
                s.job_async(move |srv| async move {
                    let roots = srv.fetch_chat_roots(restore).await;
                    Box::new(move |s: &mut App, tx: &mut Tx| match roots {
                        Ok(roots) => finish(s, server, target, action, roots, tx),
                        Err(error) => status_toast::failed_wire(s, t!("home.sessions.load.failed"), &error),
                    }) as crate::jobs::Apply
                });
            }
            _ => changed(s),
        }
    });
    if scheduled.is_none() {
        changed(s);
    }
}

fn finish(s: &mut App, server: ServerKey, target: Target, action: Action, mut roots: Vec<SessionInfo>, tx: &mut Tx) {
    if runtime::active(s) != &server {
        return changed(s);
    }
    if crate::view::arc::projects::local(s) && !crate::view::arc::projects::current(s) {
        return status_toast::fail(s, t!("common.requestFailed"), t!("rune.arc.groupReadError"));
    }
    let name = match &target {
        Target::Project(project) if !s.is_project_closed(&project.id)
            && s.project(&project.id).is_some_and(|current| current.directory == project.directory) => project.name.as_str(),
        Target::Folders(group) if server.is_sidecar() && groups(s).contains(group) => group.name.as_str(),
        _ => return changed(s),
    };
    let restore = matches!(action, Action::Restore);
    let member = |chat: &SessionInfo| match &target {
        Target::Project(project) => belongs(s, project, chat, restore),
        Target::Folders(group) => chat.parent.is_none() && !chat.id.is_empty() && !chat.is_projectless()
            && !crate::view::is_automation(&chat.title) && chat.is_archived() == restore
            && find(groups(s), &chat.directory) == Some(group),
    };
    roots.retain(&member);
    roots.sort_unstable_by(|left, right| left.id.cmp(&right.id));
    roots.dedup_by(|left, right| left.id == right.id);
    // A local archive/move may still be awaiting its server reply. Never act on stale membership.
    if roots.iter().any(|chat| {
        s.session(&chat.id).or_else(|| s.inbox_archived().iter().find(|old| old.id == chat.id))
            .is_some_and(|current| !member(current))
    }) {
        return changed(s);
    }
    match action {
        Action::Confirm | Action::Delete(_) => {
            let Target::Project(project) = target else { return changed(s) };
            let targets: Vec<_> = roots.iter().map(|chat| (server.clone(), chat.id.to_string())).collect();
            if let Action::Delete(approved) = action {
                if approved.iter().ne(targets.iter().map(|(_, id)| id)) {
                    return changed(s);
                }
                if targets.is_empty() {
                    return close(s, &server, &project, tx);
                }
                if s.kernel.slots.untracked(&SIDEBAR_SELECTION).removing.is_some() {
                    return changed(s);
                }
                for chat in roots {
                    if s.session(&chat.id).is_none() {
                        s.sessions.push(chat);
                    }
                }
                s.kernel.slots.get_mut(&SIDEBAR_SELECTION).removing = Some(Removal {
                    server, project, remaining: approved.into_iter().collect(),
                });
                s.delete_sessions_bulk(targets, tx);
                return;
            }
            let store = s.kernel.slots.get_mut(&SIDEBAR_SELECTION);
            if store.confirm_delete.is_some() {
                return changed(s);
            }
            store.delete_project = Some((server, project));
            store.confirm_delete = Some(targets);
            tx.instant();
            s.on_overlay_opened(BULK_DELETE_OVERLAY_ID, None);
        }
        Action::Section(destination) => {
            let members = roots.iter().map(|chat| crate::tabs::session_uid(&server, &chat.id)).collect();
            for chat in roots {
                if s.session(&chat.id).is_none() {
                    s.sessions.push(chat);
                }
            }
            crate::tabs::sections::sessions::place_many(s, members, destination.as_deref(), tx);
        }
        Action::Archive | Action::Restore => {
            if roots.is_empty() {
                status_toast::say(s, t!("home.sessions.empty"), name);
            }
            for chat in roots {
                let id = chat.id.clone();
                if s.session(&id).is_none() {
                    if restore {
                        s.inbox_file(chat);
                    } else {
                        s.sessions.push(chat);
                    }
                }
                crate::shell::navigation::archive::set_archived(s, &server, &id, !restore, tx);
            }
        }
    }
}
