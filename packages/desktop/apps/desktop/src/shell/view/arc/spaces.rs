//! Arc uses the same service sessions as Chat on the phone. Switching spaces never moves a session.
use super::*;
use crate::session_menu::{Spot, Target};
use crate::shell::navigation::{self, model::Status};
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
enum HiddenChats {
    #[default]
    Closed,
    Open,
}

static HIDDEN_CHATS: Slot<HiddenChats> = Slot::new();

pub(super) fn register(builder: &mut KernelBuilder<App>) {
    builder.register_slot(&SPACE);
    builder.register_slot(&HIDDEN_CHATS);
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
        matches!(*s.route, Route::Automations) && !s.settings_open() && !todo::shown(s);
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
                matches!(*s.route, Route::Draft(_)),
            )
            .child(spacer())
            .child(text("⌘N").font(UI_SMALL).color(p.faint))
            .on_press(|s: &mut App, tx: &mut Tx| s.new_session(tx)),
        )
        .children(todo::offered(s).then(|| todo::entry(s, p)))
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

pub(crate) fn chats(s: &App, p: &Pal) -> El {
    #[derive(PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
    enum Group { Pinned, Chats, Hidden }
    let input = navigation::cached_or_collect_input(s);
    let here = crate::servers::runtime::active(s);
    let pins: std::collections::HashSet<&str> = input.pins.iter().map(String::as_str).collect();
    let mut chats: Vec<_> = input
        .sessions
        .iter()
        .filter(|own| {
            own.server == *here
                && !own.archived
                && own.parent_id.as_deref().is_none()
                && opencode_kit::path::is_arc_chat(&own.directory)
        })
        .map(|own| {
            let group = if own.hidden || navigation::hide::is_hidden_until_reply(own, own.hidden_at) {
                Group::Hidden
            } else if pins.contains(own.key.as_ref()) {
                Group::Pinned
            } else {
                Group::Chats
            };
            (group, own)
        })
        .collect();
    chats.sort_by_key(|(group, own)| (*group, std::cmp::Reverse(own.activity)));
    let mut rows = col().w_full().gap(3.0);
    let mut section = None;
    let hidden = *s.kernel.slots.get(&HIDDEN_CHATS);
    for (group, own) in chats {
        if section != Some(group) {
            if section.is_some() {
                rows = rows.child(divider(p).mt(10.0));
            }
            section = Some(group);
            let label = match group {
                Group::Pinned => tr("Pinned", "Épinglés"),
                Group::Chats => "Chats",
                Group::Hidden => opencode_i18n::t!("rune.navigation.section.hidden"),
            };
            let heading = row().px(9.0).pt(14.0).pb(4.0);
            let heading = if group == Group::Hidden {
                heading.role("button").label(label).focus_inset(p).hover(p.hover)
                    .child(text(if hidden == HiddenChats::Open { "▾ " } else { "▸ " }).font(UI_SMALL).color(p.muted))
                    .on_press(|s: &mut App, tx: &mut Tx| {
                        let state = s.kernel.slots.get_mut(&HIDDEN_CHATS);
                        *state = match *state {
                            HiddenChats::Closed => HiddenChats::Open,
                            HiddenChats::Open => HiddenChats::Closed,
                        };
                        tx.instant();
                    })
            } else { heading };
            rows = rows.child(heading.child(text(label).font(UI_SMALL).color(p.muted)));
        }
        if group == Group::Hidden && hidden == HiddenChats::Closed {
            continue;
        }
        let target = Target::on(here, &own.id, Spot::Row);
        let selected = s.route.is_session(&own.id) && !s.settings_open();
        let id = own.id.clone();
        let server = here.clone();
        let dot = match own.status {
            Status::Question | Status::Approval => Some(Dot::Attention),
            Status::Unread => Some(Dot::Unread),
            Status::Failed => Some(Dot::Failed),
            _ => None,
        };
        let line = row()
            .key(format!("arc-shared-{}", &*id))
            .role("button")
            .label(own.title.to_string())
            .w_full()
            .h(32.0)
            .px(9.0)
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
            .children(dot.map(|dot| status_dot(p, dot, DOT)))
            .children(
                (own.status == Status::Working)
                    .then(|| el().size(8.0, 8.0).radius(2.0).fill(p.text)),
            )
            .on_press(move |s: &mut App, tx: &mut Tx| {
                if group == Group::Hidden {
                    navigation::hide::unhide(s, &server, &id);
                }
                s.close_settings();
                s.open(&id, tx);
            });
        rows = rows.child(crate::session_menu::on(line, target));
    }
    let earlier = tr("Earlier Arc chats", "Anciens chats Arc");
    rows = rows.child(
        button(p, "arc-legacy", earlier)
            .w_full()
            .mt(12.0)
            .padding(8.0)
            .child(text(earlier).font(UI_SMALL).color(p.muted))
            .on_press(chat::open),
    );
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
