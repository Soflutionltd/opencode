//! The pages that take the place of a conversation, each with a tab after those of the
//! conversations: one goes back and forth between them, and a closed tab leaves its page.
use super::*;
use opencode_feature_settings::LIBRARY;
use opencode_kernel::{KernelBuilder, Slot};
use std::hash::{Hash, Hasher};

const WIDTH: f32 = 164.0;
/// When the strip has no room for every name: the icon and the close button.
const SHORT: f32 = 54.0;
const GAP: f32 = 6.0;

static OPEN: Slot<Open> = Slot::new();

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Place {
    Settings,
    Extensions,
    Tasks,
    Todo,
    Projects,
    Workspace,
}

#[derive(Default)]
struct Open {
    /// In the order they were opened.
    tabs: Vec<Place>,
    now: Option<Place>,
    /// Where Settings was left.
    page: Option<Page>,
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&OPEN);
    b.schedule(crate::tick::stage::REACT_SHELL, "arc.pages", |s, _, _| follow(s));
}

fn library() -> Page {
    Page::Plugin(LIBRARY.to_owned())
}

/// The page on screen, unless a conversation is.
fn shown(s: &App) -> Option<Place> {
    if s.settings_open() {
        let extensions = s.kernel.slots.get(&crate::settings::SETTINGS_PAGES).page == library();
        return Some(if extensions { Place::Extensions } else { Place::Settings });
    }
    match &*s.route {
        Route::Automations if todo::shown(s) => Some(Place::Todo),
        Route::Automations if binders::shown(s) => Some(Place::Projects),
        Route::Automations => Some(Place::Tasks),
        Route::Home => s.home_shown().then_some(Place::Workspace),
        Route::Session { .. } | Route::Draft(_) => None,
    }
}

/// The workspace is what a window without a conversation shows. Reached by closing the last
/// one, it takes no tab: nobody opened it.
fn resting(s: &App, place: Place) -> bool {
    place == Place::Workspace
        && !s.tabs.iter().any(|tab| s.tab_visible(tab) && !crate::tabs::strip_motion::closing(s, tab))
}

/// Whatever opened a page, its tab comes with it.
fn follow(s: &mut App) -> bool {
    if !enabled() || s.window.is_settings() {
        return false;
    }
    let now = shown(s);
    let page = (now == Some(Place::Settings))
        .then(|| s.kernel.slots.untracked(&crate::settings::SETTINGS_PAGES).page.clone());
    let open = s.kernel.slots.untracked(&OPEN);
    // Only arriving on a page brings its tab: one closed since doesn't come back.
    let known = now.is_none_or(|place| open.now == now || open.tabs.contains(&place) || resting(s, place));
    let kept = page.is_none() || open.page == page;
    if known && kept && open.now == now {
        return false;
    }
    let open = s.kernel.slots.get_mut(&OPEN);
    if !known {
        open.tabs.extend(now);
    }
    if page.is_some() {
        open.page = page;
    }
    open.now = now;
    true
}

fn select(s: &mut App, place: Place, tx: &mut Tx) {
    if shown(s) == Some(place) {
        return;
    }
    tx.instant();
    match place {
        Place::Settings => {
            let page = s.kernel.slots.untracked(&OPEN).page.clone().unwrap_or(Page::General);
            crate::settings::open_settings_tx(s, page, tx);
        }
        Place::Extensions => crate::settings::open_settings_tx(s, library(), tx),
        Place::Tasks => {
            leave_pages(s, tx);
            crate::automations::open(s, tx);
        }
        Place::Todo => todo::show(s, tx),
        Place::Projects => binders::show(s, tx),
        Place::Workspace => {
            s.close_settings();
            s.open_home(tx);
        }
    }
}

/// Goes back to what was there before the page.
fn leave(s: &mut App, place: Place, tx: &mut Tx) {
    match place {
        Place::Settings | Place::Extensions => crate::settings::leave(s, tx),
        Place::Tasks | Place::Todo | Place::Projects => {
            leave_pages(s, tx);
            crate::automations::toggle(s, tx);
        }
        Place::Workspace => {
            s.toggle_home(tx);
        }
    }
}

fn close(s: &mut App, place: Place, tx: &mut Tx) {
    tx.instant();
    s.kernel.slots.get_mut(&OPEN).tabs.retain(|own| *own != place);
    // A page may lie under Settings, its tab closed meanwhile.
    for _ in 0..2 {
        match shown(s) {
            Some(now) if !s.kernel.slots.untracked(&OPEN).tabs.contains(&now) && !resting(s, now) => leave(s, now, tx),
            _ => break,
        }
    }
}

/// Closes the tab of the page on screen. Says whether there was one.
pub(crate) fn close_shown(s: &mut App, tx: &mut Tx) -> bool {
    let place = shown(s).filter(|place| s.kernel.slots.untracked(&OPEN).tabs.contains(place));
    if let Some(place) = place {
        close(s, place, tx);
    }
    place.is_some()
}

/// Settings was left by its own button or by Escape: its tab goes too.
pub(crate) fn settings_left(s: &mut App) {
    let open = s.kernel.slots.untracked(&OPEN);
    let Some(now) = open.now.filter(|now| matches!(now, Place::Settings | Place::Extensions)) else { return };
    if open.tabs.contains(&now) {
        s.kernel.slots.get_mut(&OPEN).tabs.retain(|own| *own != now);
    }
}

/// How many points the tabs take.
pub(in crate::shell::view) fn width(s: &App, short: bool) -> f32 {
    let count = s.kernel.slots.get(&OPEN).tabs.len() as f32;
    count * if short { SHORT } else { WIDTH } + (count - 1.0).max(0.0) * GAP
}

/// What the tabs show, for the strip that keeps what it drew.
pub(in crate::shell::view) fn stamp(s: &App) -> u64 {
    let open = s.kernel.slots.get(&OPEN);
    let mut hasher = rustc_hash::FxHasher::default();
    (&open.tabs, open.now).hash(&mut hasher);
    hasher.finish()
}

pub(in crate::shell::view) fn tabs(s: &App, p: &Pal, short: bool) -> Option<El> {
    let open = s.kernel.slots.get(&OPEN);
    let tabs = open.tabs.iter().map(|place| tab(p, *place, open.now == Some(*place), short));
    (!open.tabs.is_empty()).then(|| row().key("arc-pages").gap(GAP).center_y().no_window_drag().children(tabs))
}

fn tab(p: &Pal, place: Place, active: bool, short: bool) -> El {
    let (key, glyph, name): (_, &'static Icon, _) = match place {
        Place::Settings => ("arc-tab-settings", &ic::SETTINGS_GEAR, t!("sidebar.settings")),
        Place::Extensions => ("arc-tab-extensions", &ic::EXTENSIONS, t!("settings.tab.extensions")),
        Place::Tasks => ("arc-tab-tasks", &crate::automations::CLOCK, tasks()),
        Place::Todo => ("arc-tab-todo", &todo::TRAY, todo::name()),
        Place::Projects => ("arc-tab-projects", &ic::FOLDER, binders::name()),
        Place::Workspace => ("arc-tab-workspace", &ic::FOLDER, t!("rune.files.workspace")),
    };
    let ink = if active { p.text } else { p.muted };
    let cross = row()
        .key("close")
        .role("button")
        .label_static(t!("common.closeTab"))
        .size(20.0, 20.0)
        .radius(4.0)
        .center()
        .focus_inset(p)
        .hover(p.hover)
        .child(icon(&ic::XMARK_SMALL, 14.0).color(p.icon_muted))
        .on_press(move |s: &mut App, tx: &mut Tx| close(s, place, tx));
    let tab = row()
        .key(key)
        .role("button")
        .label(name)
        .a11y_selected(active)
        .w(if short { SHORT } else { WIDTH })
        .h(28.0)
        .pl(8.0)
        .pr(4.0)
        .gap(6.0)
        .center_y()
        .radius(6.0)
        .focus_inset(p)
        .hover_group()
        .hover(if active { Color::TRANSPARENT } else { p.hover })
        .on_press(move |s: &mut App, tx: &mut Tx| select(s, place, tx))
        .on_middle_press(move |s: &mut App, tx: &mut Tx| close(s, place, tx))
        .child(icon(glyph, 16.0).color(if active { p.icon } else { p.icon_muted }));
    let tab = if active { tab.fill(p.pressed) } else { tab };
    match short {
        true => tab.help(name).child(cross),
        false => tab
            .child(text(name).font(UI_MED).color(ink).truncate().grow(1.0).min_w(0.0))
            .child(if active { cross } else { cross.group_opacity(0.0, 1.0) }),
    }
}
