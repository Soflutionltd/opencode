//! Arc uses the same service sessions as Chat on the phone. Switching spaces never moves a session.
use super::*;
use crate::shell::navigation::{self, model::{NavSession, Status}};
use opencode_kernel::{KernelBuilder, Slot};
use opencode_ui::style::{DOT, Dot, status_dot};

#[derive(Default)]
enum Workspace {
    #[default]
    Code,
    Arc {
        previous: Option<String>,
    },
}

static SPACE: Slot<Workspace> = Slot::new();

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Fold {
    #[default]
    Closed,
    Open,
}

static HIDDEN_CHATS: Slot<Fold> = Slot::new();
static EARLIER_CHATS: Slot<Fold> = Slot::new();

/// The latest chats always show. Those before them wait behind a heading.
const RECENT: usize = 5;

pub(super) fn register(builder: &mut KernelBuilder<App>) {
    builder.register_slot(&SPACE);
    builder.register_slot(&HIDDEN_CHATS);
    builder.register_slot(&EARLIER_CHATS);
}

pub(crate) fn stamp(s: &App) -> u64 {
    s.kernel.slots.version(&SPACE)
}

pub(crate) fn active(s: &App) -> bool {
    projects::local(s) && matches!(s.kernel.slots.untracked(&SPACE), Workspace::Arc { .. })
}

pub(crate) fn chat_surface(s: &App) -> bool {
    active(s)
        && match &*s.route {
            Route::Draft(_) => opencode_kit::path::is_arc_chat(s.draft_dir()),
            Route::Session { id, .. } => s
                .session(id)
                .is_some_and(|own| opencode_kit::path::is_arc_chat(&own.directory)),
            _ => false,
        }
}

pub(super) fn enter(s: &mut App, tx: &mut Tx) {
    if !projects::local(s) || active(s) {
        return;
    }
    let previous = s.current_tab();
    *s.kernel.slots.get_mut(&SPACE) = Workspace::Arc { previous };
    s.new_session(tx);
}

/// Arc comes, without a chat of its own: the caller opens what it shows.
pub(super) fn show(s: &mut App, tx: &mut Tx) {
    if projects::local(s) && !active(s) {
        let previous = s.current_tab();
        *s.kernel.slots.get_mut(&SPACE) = Workspace::Arc { previous };
        tx.instant();
    }
}

/// Arc in a story.
#[cfg(all(not(target_arch = "wasm32"), feature = "stories"))]
pub(crate) fn stage(s: &mut App) {
    *s.kernel.slots.get_mut(&SPACE) = Workspace::Arc { previous: None };
}

/// The earlier chats, unfolded in a story.
#[cfg(all(not(target_arch = "wasm32"), feature = "stories"))]
pub(crate) fn unfold(s: &mut App) {
    *s.kernel.slots.get_mut(&EARLIER_CHATS) = Fold::Open;
}

pub(super) fn leave(s: &mut App, tx: &mut Tx) {
    let previous = std::mem::take(s.kernel.slots.get_mut(&SPACE));
    if let Workspace::Arc { previous } = previous {
        s.close_settings();
        if let Some(id) = previous.filter(|id| s.tab(id).is_some()) {
            s.select_tab(&id, tx);
        } else {
            s.go_home(tx);
        }
    }
}

pub(super) fn actions(s: &App, p: &Pal) -> El {
    use sidebar::action_row;
    let tasks_open =
        matches!(*s.route, Route::Automations) && !s.settings_open() && !todo::shown(s) && !binders::shown(s);
    let library = Page::Plugin(opencode_feature_settings::LIBRARY.to_owned());
    let extensions =
        s.settings_open() && s.kernel.slots.get(&crate::settings::SETTINGS_PAGES).page == library;
    col()
        .key("arc-chat-actions")
        .w_full()
        .gap(3.0)
        .child(
            action_row(
                p,
                "arc-new",
                &ic::EDIT,
                tr("New chat", "Nouveau chat"),
                vec![],
                matches!(*s.route, Route::Draft(_)) && !binders::on_page(s),
            )
            .child(spacer())
            .child(text("⌘N").font(UI_SMALL).color(p.faint))
            .on_press(|s: &mut App, tx: &mut Tx| s.new_session(tx)),
        )
        .children(todo::offered(s).then(|| todo::entry(s, p)))
        .children(todo::offered(s).then(|| binders::entry(s, p)))
        .child(
            action_row(
                p,
                "arc-scheduled",
                &crate::automations::CLOCK,
                tasks(),
                vec![],
                tasks_open,
            )
            .on_press(crate::automations::toggle),
        )
        .child(
            action_row(
                p,
                "arc-extensions",
                &ic::EXTENSIONS,
                t!("settings.tab.extensions"),
                vec![],
                extensions,
            )
            .on_press(move |s: &mut App, tx: &mut Tx| {
                crate::settings::open_settings_tx(s, library.clone(), tx)
            }),
        )
}

/// The dot or the square at the end of a chat's row.
pub(super) fn marks(p: &Pal, own: &NavSession) -> Vec<El> {
    let dot = match own.status {
        Status::Question | Status::Approval => Some(Dot::Attention),
        Status::Unread => Some(Dot::Unread),
        Status::Failed => Some(Dot::Failed),
        Status::Working => return vec![el().size(8.0, 8.0).radius(2.0).fill(p.text)],
        Status::Idle => None,
    };
    dot.map(|dot| status_dot(p, dot, DOT)).into_iter().collect()
}

/// A chat in the list. `project` when it shows under its project, `hidden` when opening it brings it back.
fn line(s: &App, p: &Pal, own: &NavSession, project: bool, hidden: bool) -> El {
    let selected = s.route.is_session(&own.id) && !s.settings_open();
    let id = own.id.clone();
    let server = own.server.clone();
    // A pinned chat also shows in its project.
    let place = if project { "filed" } else { "shared" };
    let line = row()
        .key(format!("arc-{place}-{}", &*id))
        .role("button")
        .label(own.title.to_string())
        .w_full()
        .h(32.0)
        .pl(if project { 31.0 } else { 9.0 })
        .pr(9.0)
        .gap(7.0)
        .center_y()
        .radius(7.0)
        .focus_inset(p)
        .hover(p.hover)
        .fill(if selected {
            p.row_active
        } else {
            Color::TRANSPARENT
        })
        .child(
            text(own.title.to_string())
                .font(UI)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate_fade(),
        )
        .children(marks(p, own))
        .on_press(move |s: &mut App, tx: &mut Tx| {
            if hidden {
                navigation::hide::unhide(s, &server, &id);
            }
            s.close_settings();
            s.open(&id, tx);
        });
    let line = if hidden { line } else { binders::chat_source(s, line, own) };
    navigation::row_actions::on_chat(line, own)
}

/// The heading of chats that only show once it is pressed.
fn fold(s: &App, p: &Pal, key: &'static str, label: &'static str, slot: &'static Slot<Fold>) -> (bool, El) {
    let open = *s.kernel.slots.get(slot) == Fold::Open;
    let heading = row()
        .key(key)
        .px(9.0)
        .pt(14.0)
        .pb(4.0)
        .role("button")
        .label(label)
        .focus_inset(p)
        .hover(p.hover)
        .child(text(if open { "▾ " } else { "▸ " }).font(UI_SMALL).color(p.muted))
        .child(text(label).font(UI_SMALL).color(p.muted))
        .on_press(move |s: &mut App, tx: &mut Tx| {
            let state = s.kernel.slots.get_mut(slot);
            *state = match *state {
                Fold::Closed => Fold::Open,
                Fold::Open => Fold::Closed,
            };
            tx.instant();
        });
    (open, heading)
}

pub(crate) fn chats(s: &App, p: &Pal) -> El {
    let input = navigation::cached_or_collect_input(s);
    let pins: std::collections::HashSet<&str> = input.pins.iter().map(String::as_str).collect();
    let (mut pinned, mut loose, mut hidden) = (vec![], vec![], vec![]);
    for own in binders::chats(s, &input) {
        if own.hidden || navigation::hide::is_hidden_until_reply(own, own.hidden_at) {
            hidden.push(own);
        } else if pins.contains(own.key.as_ref()) {
            pinned.push(own);
        } else if !binders::filed(s, &own.id) {
            loose.push(own);
        }
    }
    for list in [&mut pinned, &mut loose, &mut hidden] {
        list.sort_by_key(|own| std::cmp::Reverse(own.activity));
    }
    let heading = |label: &'static str| {
        row()
            .px(9.0)
            .pt(14.0)
            .pb(4.0)
            .child(text(label).font(UI_SMALL).color(p.muted))
    };
    let mut rows = col().w_full().gap(3.0);
    if !pinned.is_empty() {
        rows = rows
            .child(heading(tr("Pinned", "Épinglés")))
            .children(pinned.into_iter().map(|own| line(s, p, own, false, false)))
            .child(divider(p).mt(10.0));
    }
    rows = rows.child(binders::section(s, p, &input, |own| line(s, p, own, true, false)));
    // One that is open or has something to say never waits out of sight.
    let mut place = 0;
    let (recent, earlier): (Vec<_>, Vec<_>) = loose.into_iter().partition(|own| {
        place += 1;
        place <= RECENT || own.status != Status::Idle || s.route.is_session(&own.id)
    });
    let list = col()
        .key("arc-loose")
        .w_full()
        .mt(6.0)
        .gap(3.0)
        .child(heading("Chats"))
        .children(recent.into_iter().map(|own| line(s, p, own, false, false)));
    rows = rows.child(binders::loose(s, p, list));
    let (open, heading) = fold(s, p, "arc-earlier", tr("Earlier chats", "Anciens chats"), &EARLIER_CHATS);
    rows = rows.child(heading);
    if open {
        let legacy = tr("Chats from the previous Arc", "Chats de l’ancien Arc");
        rows = rows
            .children(earlier.into_iter().map(|own| line(s, p, own, false, false)))
            .child(
                button(p, "arc-legacy", legacy)
                    .w_full()
                    .padding(8.0)
                    .child(text(legacy).font(UI_SMALL).color(p.muted))
                    .on_press(chat::open),
            );
    }
    if !hidden.is_empty() {
        let label = opencode_i18n::t!("rune.navigation.section.hidden");
        let (open, heading) = fold(s, p, "arc-hidden", label, &HIDDEN_CHATS);
        rows = rows.child(divider(p).mt(10.0)).child(heading);
        if open {
            rows = rows.children(hidden.into_iter().map(|own| line(s, p, own, false, true)));
        }
    }
    opencode_ui::scroller::scroller("arc-shared-chats").build::<App>(
        p,
        col().grow(1.0).min_h(0.0).w_full(),
        rows,
    )
}

pub(crate) fn welcome(p: &Pal) -> El {
    row().w_full().justify_center().child(
        text(tr(
            "What would you like to know or do?",
            "Que voulez-vous savoir ou faire ?",
        ))
        .font(TextStyle::new(27.0, 580.0).lh(35.0))
        .color(p.text)
        .wrap(),
    )
}

pub(crate) fn suggestions(p: &Pal, width: f32) -> El {
    let ideas = [
        (
            "research",
            tr("Research", "Faire une recherche"),
            tr(
                "Research this online and cite your sources: ",
                "Recherchez sur Internet en citant vos sources : ",
            ),
            false,
        ),
        (
            "write",
            tr("Write", "Écrire un texte"),
            tr("Help me write ", "Aidez-moi à écrire "),
            false,
        ),
        (
            "photo",
            tr("Analyze a photo", "Analyser une photo"),
            tr("Analyze this photo.", "Analysez cette photo."),
            true,
        ),
        (
            "document",
            tr("Summarize a document", "Résumer un document"),
            tr("Summarize this document.", "Résumez ce document."),
            true,
        ),
    ];
    let columns = if width >= 760.0 {
        4
    } else if width >= 430.0 {
        2
    } else {
        1
    };
    col()
        .w_full()
        .mt(17.0)
        .gap(7.0)
        .children(ideas.chunks(columns).map(|items| {
            row()
                .w_full()
                .gap(7.0)
                .justify_center()
                .children(items.iter().map(|&(key, label, prompt, attach)| {
                    button(p, key, label)
                        .radius(15.0)
                        .px(12.0)
                        .h(31.0)
                        .fill(p.layer1)
                        .child(text(label).font(UI).color(p.text))
                        .on_press(move |s: &mut App, tx: &mut Tx| {
                            if s.composer.text.is_empty() {
                                s.composer.insert(prompt);
                            }
                            s.focus_composer(tx);
                            if attach {
                                s.pick_attachment(tx);
                            }
                            tx.instant();
                        })
                }))
        }))
}
