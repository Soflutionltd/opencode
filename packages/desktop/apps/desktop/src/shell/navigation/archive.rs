//! Removal-selection helper for New navigation
//! (`packages/app/src/shell/navigation/archive.ts`, `opencode#67795`).

use rune::Tx;
use rustc_hash::FxHashMap;

use super::view_model::{ListView, Row};
use crate::App;


/// Use the server archive (including its undo trail and rollback), never the temporary Hide flag.
pub(crate) fn set_archived(s: &mut App, server: &opencode_kit::servers::ServerKey, id: &str, archive: bool, tx: &mut Tx) {
    let applied = crate::servers::runtime::with_server(s, server, |s| {
        let session = s.session(id).or_else(|| s.inbox_archived().iter().find(|info| info.id == id));
        let Some(info) = session else { return false };
        if info.parent.is_some() || info.is_archived() == archive {
            return true;
        }
        if archive {
            s.archive_session(id, tx);
        } else {
            s.unarchive_session(id);
        }
        true
    });
    if applied != Some(true) {
        let action = if archive { opencode_i18n::t!("command.session.archive") } else { opencode_i18n::t!("command.session.unarchive") };
        crate::status_toast::fail(s, action, opencode_i18n::t!("common.requestFailed"));
    }
}

/// Seconds between two looks for finished conversations, and before the first one.
const TIDY_EVERY: f64 = 3600.0;
const TIDY_FIRST: f64 = 90.0;

thread_local! {
    static TIDY_AT: std::cell::Cell<Option<f64>> = const { std::cell::Cell::new(None) };
}

/// Archives the conversations nobody uses any more, when the user chose after how long.
fn tidy(s: &App, now: f64) {
    let due = TIDY_AT.get().unwrap_or_else(|| {
        TIDY_AT.set(Some(now + TIDY_FIRST));
        now + TIDY_FIRST
    });
    if now < due {
        return;
    }
    TIDY_AT.set(Some(now + TIDY_EVERY));
    let Some(days) = rune::Tracked::untracked(&s.settings).archive_after.days() else { return };
    if !s.can_write() {
        return;
    }
    let server = crate::servers::runtime::active(s).clone();
    s.job_async(move |srv| async move {
        let before = opencode_platform::wall_ms() - days * 86_400_000;
        let path = format!("/api/experimental/session/finished?before={before}");
        // A service that does not know them has none.
        let found = srv.write("GET", &path, None).await.unwrap_or_default();
        let found = found["data"].as_array().into_iter().flatten();
        let ids = found.filter_map(|id| id.as_str().map(str::to_owned)).collect::<Vec<_>>();
        Box::new(move |s: &mut App, tx: &mut Tx| {
            put_away(s, &server, &ids, tx);
        }) as crate::jobs::Apply
    });
}

/// Archives those the user neither pinned nor has open. Names the ones that left.
pub(crate) fn put_away(s: &mut App, server: &opencode_kit::servers::ServerKey, ids: &[String], tx: &mut Tx) -> Vec<String> {
    let mut gone = vec![];
    if crate::servers::runtime::active(s) != server {
        return gone;
    }
    for id in ids {
        let own = |pin: &opencode_runtime::pins::PinRef| pin.server == *server && pin.session_id == *id;
        let pinned = crate::tabs::pins::state(s).doc.items.iter().any(|item| match item {
            opencode_runtime::pins::PinItem::Session(pin) => own(pin),
            opencode_runtime::pins::PinItem::Group(group) => group.sessions.iter().any(own),
        });
        let open = s.tabs.iter().any(|tab| !tab.is_draft() && tab.server == *server && s.root_of(&tab.id) == id.as_str());
        let marks = s.marks(id);
        if pinned || open || marks.busy || marks.unread || marks.attention || s.session(id).is_none() {
            continue;
        }
        set_archived(s, server, id, true, tx);
        gone.push(id.clone());
    }
    gone
}

/// What UID to select when `uid` leaves the list: the next row at `<= depth`, else the one before.
pub fn next_after_removal(view: &ListView, uid: &str) -> Option<String> {
    let idx = view.order.iter().position(|u| u == uid)?;
    let mut depths: FxHashMap<&str, usize> = FxHashMap::default();
    for sec in &view.sections {
        for row in &sec.rows {
            let d = match row { Row::Draft(_) => 0, Row::Session(s) => s.depth };
            depths.insert(row.uid(), d);
        }
    }
    let depth = depths.get(uid).copied().unwrap_or(0);
    view.order[idx + 1..]
        .iter()
        .find(|u| depths.get(u.as_str()).copied().unwrap_or(0) <= depth)
        .cloned()
        .or_else(|| idx.checked_sub(1).and_then(|i| view.order.get(i).cloned()))
}

/// Lets a sidebar action's row moves (a pin, an archive, a status change) ride the list's
/// springs, unless the action switched the open page away from `before`: that switch, and the
/// list with it, land at once (the 0 ms switch).
pub fn animate_unless_switched(s: &App, before: &crate::Route, tx: &mut Tx) {
    if *s.route == *before {
        tx.animated();
    }
}

/// If `uid` (or one of its subagent descendants) is the currently selected row, moves selection
/// to the next surviving row first.
pub fn select_next_if_current(s: &mut App, uid: &str, tx: &mut Tx) {
    let is_current = s.nav_current().as_deref() == Some(uid)
        || matches!(&*s.route, crate::Route::Session { server, id }
            if !s.settings_open() && s.ancestors(id).any(|anc| crate::tabs::session_uid(server, anc) == uid));
    if !is_current {
        return;
    }
    let (_, view) = super::cached_view(s);
    if let Some(next_uid) = next_after_removal(&view, uid) {
        s.nav_select_uid(&next_uid, tx);
    }
}

/// Periodic navigation housekeeping: places the open session (`Placed`) and resurfaces hidden
/// sessions that replied or whose time ran out, their rows moving on the list's springs.
pub fn poll(s: &mut App, now: f64, tx: &mut Tx) -> bool {
    tidy(s, now);
    // A held key stepping through the list places each session it opens at once, so rows don't
    // fade out from under the keyboard on every step (`OpenMode::RapidRepeat`).
    let placed = crate::session::meta::open::repeating(s) && super::place_open(s);
    let moved = super::list::animate_moves(s, tx, |s, _| {
        let placed = super::place_open(s);
        let replied = super::hide::prune_replied(s);
        let expired = super::hide::show_expired(s);
        placed || replied || expired
    });
    placed || moved
}
