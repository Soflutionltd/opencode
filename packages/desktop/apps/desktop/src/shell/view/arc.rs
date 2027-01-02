//! ArcCode's combined navigation, scoped to the local Live bundle.
use super::*;
use opencode_i18n::t;
use crate::settings::pages::Page;
use opencode_ui::popup::{self, Item, Menu, MenuButton as _};

#[cfg(target_os = "macos")]
mod usage;
#[cfg(target_os = "macos")]
pub(crate) mod panel;
pub(crate) mod projects;
pub(crate) mod binders;
pub(crate) mod chat;
pub(crate) mod spaces;
pub(crate) mod drafts;
pub(crate) mod access;
pub(crate) mod resume;
pub(crate) mod compare;
#[cfg_attr(not(target_os = "macos"), path = "arc/no_call.rs")]
pub(crate) mod call;
pub(crate) mod guide;
pub(crate) mod todo;
pub(crate) mod pages;
pub(crate) mod decide;
pub(crate) mod servers;
pub(crate) mod allowed;
pub(crate) mod connections;
pub(crate) mod waits;
#[cfg(target_os = "macos")]
pub(crate) mod capture;
#[cfg(target_os = "macos")]
pub(crate) mod mac_apps;
#[cfg(target_os = "macos")]
pub(crate) mod simulator;
pub(crate) mod system;

/// The composer's hint under a question.
pub(super) fn instead() -> &'static str {
    tr("Or write something else…", "Ou écrivez autre chose…")
}

/// The composer's hint during a voice call.
pub(super) fn spoken(s: &App) -> Option<&'static str> {
    call::on(s).then(call::placeholder)
}

/// What the composer's toolbar shows for a voice call, in place of the microphone while one lasts.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Calling {
    No,
    Offered,
    On,
}

pub(super) fn calling(s: &App) -> Calling {
    match () {
        _ if call::on(s) => Calling::On,
        _ if call::offered(s) => Calling::Offered,
        _ => Calling::No,
    }
}

/// Leaves the pages that share the route of the scheduled tasks. Says whether one was there.
pub(crate) fn leave_pages(s: &mut App, tx: &mut Tx) -> bool {
    let todo = todo::leave(s, tx);
    binders::leave(s, tx) || todo
}

/// Over the composer during a voice call.
pub(super) fn call_tray(s: &App, p: &Pal) -> Option<El> {
    call::on(s).then(|| call::tray(s, p)).flatten()
}

fn tr(en: &'static str, fr: &'static str) -> &'static str {
    if opencode_i18n::locale().id() == "fr" { fr } else { en }
}
#[cfg(not(target_os = "macos"))]
mod usage {
    use super::*;
    pub(crate) fn poll(_: &mut App, _: &mut Tx) -> bool {
        false
    }
    pub(in crate::shell::view) fn stamp(_: &App) -> u64 {
        0
    }
    pub(in crate::shell::view) fn footer(_: &App, _: &Pal) -> El {
        el()
    }
}
pub(crate) use usage::poll;
#[cfg(target_os = "macos")]
pub(crate) use usage::register;
pub(super) use usage::{footer, stamp};

const BRAND: &str = "ArcCode";
const BRAND_WEIGHT: f32 = 640.0;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn draft_wordmark(width: f32, height: f32, dark: bool) -> Option<El> {
    if !enabled() {
        return None;
    }
    let ink = if dark { rune::Color::WHITE.alpha(0.10) } else { rune::Color::BLACK.alpha(0.075) };
    let size = (width * 0.21).min(height * 1.18).max(1.0);
    Some(
        row()
            .size(width, height)
            .center_y()
            .justify_center()
            .child(
                text(BRAND)
                    .font(TextStyle::new(size, BRAND_WEIGHT).lh(size * 1.2))
                    .color(ink)
                    .nowrap(),
            )
            .a11y_hidden(),
    )
}

pub(super) const MIN_WIDTH: f32 = 235.0;
pub(crate) fn enabled() -> bool {
    opencode_i18n::ARCCODE
}

/// Runs once the window reads its server: before that, nothing it changes would be saved.
pub(crate) fn initialize(s: &mut App) {
    use opencode_feature_settings::new_navigation::{GroupBy, NavMode, SidebarSort};
    projects::load(s);
    if !enabled() {
        return;
    }
    #[cfg(target_os = "macos")]
    call::recover(s);
    // Once: rows offer Pin and Archive under the pointer.
    if crate::storage::text("arc.live", ROW_ACTIONS).is_none() {
        use opencode_feature_settings::new_navigation::RowAction;
        if s.settings.new_navigation.row_actions.is_empty() {
            s.change_settings(|x| x.new_navigation.row_actions = vec![RowAction::Pin, RowAction::Archive]);
        }
        if s.persists() {
            crate::storage::set_json("arc.live", ROW_ACTIONS, &serde_json::Value::Bool(true));
        }
    }
    *s.sidebar_w = (*s.sidebar_w).max(MIN_WIDTH);
    // Once: a message sent while the agent works waits in the queue tray, and the sidebar lists
    // conversations by project. A later choice stays. `follow-up.v1` and `navigation.v4` were set
    // by versions that did not save these settings: they say nothing.
    if crate::storage::text("arc.live", FIRST).is_some() {
        return;
    }
    s.change_settings(|settings| {
        settings.follow_up = crate::settings::FollowUp::Queue;
        let nav = &mut settings.new_navigation;
        nav.mode = NavMode::Sessions;
        nav.group_by = GroupBy::Project;
        nav.sidebar_sort = SidebarSort::Recent;
        nav.show_time = true;
        settings.turn_diffs = false;
    });
    *s.layout = crate::layout_state::Shell::at_rest(s.settings.effective_tab_layout());
    *s.sidebar_open = true;
    *s.sidebar_w = (*s.sidebar_w).min(296.0);
    if s.persists() {
        crate::storage::set_json("arc.live", FIRST, &serde_json::Value::Bool(true));
    }
}

/// Set once the first settings are saved.
const FIRST: &str = "first-settings.v1";
/// Set once the row buttons got their first choice.
const ROW_ACTIONS: &str = "row-actions.v1";

pub(crate) static FILTER: Icon = Icon {
    name: "arc-filter",
    view: 16.0,
    body: r#"<path d="M1 4h14M3.5 8h9M6 12h4" fill="none" stroke="currentColor" stroke-linecap="round" stroke-width="1.25"/>"#,
};
static MARK0: Icon = Icon {
    name: "arc-mark-0",
    view: 32.0,
    body: r#"<path d="M1 27.3 10.1 6.8Q11.4 3.8 14.8 3.8H17.2Q20.6 3.8 21.9 6.8L31 27.3H23.3L16 10.1 8.7 27.3Z" fill="currentColor"/>"#,
};
static MARK1: Icon = Icon {
    name: "arc-mark-1",
    view: 32.0,
    body: r#"<path d="M16 10.1 20 19.6 26.4 17 21.9 6.8Q20.6 3.8 17.2 3.8H14.8Q12.4 3.8 11 5.4 13.9 4.9 16 10.1" fill="currentColor"/>"#,
};
static MARK2: Icon = Icon {
    name: "arc-mark-2",
    view: 32.0,
    body: r#"<path d="M11.5 27.3Q13 19.3 23.9 15.8L21.2 22.2Q16.8 23.1 11.5 27.3" fill="currentColor"/>"#,
};
pub(crate) fn mark(p: &Pal) -> El {
    let tint = |hex| rune::color::hex(hex).unwrap_or(p.accent);
    el().size(22.0, 22.0)
        .a11y_hidden()
        .child(icon(&MARK0, 22.0).absolute(0.0, 0.0).color(tint("#5847d9")))
        .child(icon(&MARK1, 22.0).absolute(0.0, 0.0).color(tint("#8d7aff")))
        .child(icon(&MARK2, 22.0).absolute(0.0, 0.0).color(tint(if p.dark {
            "#d5ceff"
        } else {
            "#24205e"
        })))
}

fn button(p: &Pal, key: &'static str, label: &str) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .radius(7.0)
        .center_y()
        .focus_inset(p)
        .hover(p.hover)
        .press(p.pressed)
}

pub(super) fn navigation(s: &App, p: &Pal, leading: f32) -> El {
    let arrow = |forward: bool| {
        let (key, label, angle) = if forward {
            (
                "arc-forward",
                t!("desktop.menu.forward"),
                -std::f32::consts::FRAC_PI_2,
            )
        } else {
            (
                "arc-back",
                t!("desktop.menu.back"),
                std::f32::consts::FRAC_PI_2,
            )
        };
        let available = s.nav.can_navigate(forward) || (!forward && s.settings_open());
        let control = button(p, key, label).size(30.0, 28.0).center().child(
            icon(&ic::CHEVRON_DOWN, 15.0)
                .icon_rotation(angle)
                .mirror_in_rtl()
                .color(if available { p.icon } else { p.icon_faint }),
        );
        if available {
            control.on_press(move |s: &mut App, tx: &mut Tx| {
                s.navigate(forward, tx);
            })
        } else {
            control.inert()
        }
    };
    let width = if *s.sidebar_open {
        (sidebar::effective_w(s) - leading - 20.0).max(94.0)
    } else {
        98.0
    };
    row()
        .key("arc-history")
        .w(width)
        .center_y()
        .no_window_drag()
        .child(sidebar::toggle_button(s, p, *s.sidebar_open, false))
        .child(spacer())
        .child(arrow(false))
        .child(arrow(true))
}

pub(crate) fn divider(p: &Pal) -> El {
    el().mx(8.0).h(1.0).fill(p.border).a11y_hidden()
}

pub(super) fn brand(s: &App, p: &Pal) -> El {
    let menu = chat::switcher(p, spaces::active(s));
    let more = button(p, "arc-home", t!("common.moreOptions"))
        .size(24.0,28.0).justify_center()
        .child(icon(&ic::OUTLINE_DOTS,16.0).color(p.muted))
        .menu_button("arc-home", |s: &mut App, tx: &mut Tx| {
            let menu = Menu::new(BRAND)
                .item(Item::new("home", t!("home.title")))
                .item(Item::new("automations", t!("automations.title")))
                .item(Item::new("archives", t!("rune.command.session.archived")))
                .item(Item::new("browser", t!("rune.arc.browser")))
                .item(Item::new("settings", t!("sidebar.settings")))
                .item(Item::new("help", t!("sidebar.help")));
            popup::open_drawn(
                s,
                menu,
                "arc-home".to_owned(),
                tx,
                |s, choice, tx| match choice {
                    Some("help") => guide::open(s,tx,0),
                    Some("home") => {
                        s.toggle_home(tx);
                    }
                    Some("automations") => {
                        crate::automations::toggle(s, tx);
                    }
                    Some("archives") => {
                        s.close_settings();
                        s.open_archived_search(tx);
                    }
                    Some("browser") => {
                        #[cfg(target_os = "macos")]
                        if opencode_feature_settings::arc::available(s) {
                            opencode_feature_settings::arc::open(s, "browser", tx);
                            return;
                        }
                        crate::settings::open_settings_tx(s, Page::Extensions, tx);
                    }
                    Some("settings") => {
                        s.toggle_settings(tx);
                    }
                    _ => {}
                },
            );
        });
    col()
        .key("arc-brand")
        .w_full()
        .gap(13.0)
        .pt(7.0)
        .pr(3.0)
        .child(
            row()
                .w_full()
                .gap(3.0)
                .center_y()
                .child(menu)
                .child(spacer())
                .children((!spaces::active(s)).then(|| crate::shell::navigation::customize::button(s, p)))
                .child(titlebar::search_button(p, s.search_label()))
                .child(more),
        )
        .child(if spaces::active(s) { spaces::actions(s, p) } else { shortcuts(s, p) })
        .child(divider(p).key("arc-divider"))
}

fn tasks() -> &'static str {
    match opencode_i18n::locale().id() {
        "en" | "fr" => t!("rune.arc.scheduled"),
        _ => t!("automations.title"),
    }
}

fn shortcuts(s: &App, p: &Pal) -> El {
    use crate::keymap::Bind;
    use sidebar::action_row;

    let (new_chat, review) = match opencode_i18n::locale().id() {
        "en" | "fr" => (t!("rune.arc.new"), t!("rune.arc.review")),
        _ => (t!("command.session.new"), t!("plugin.review.tab.title")),
    };
    let scheduled = matches!(rune::Tracked::untracked(&s.route), Route::Automations) && !s.settings_open() && !todo::shown(s) && !binders::shown(s);
    let library = Page::Plugin(opencode_feature_settings::LIBRARY.to_owned());
    let extensions = s.settings_open() && s.kernel.slots.get(&crate::settings::SETTINGS_PAGES).page == library;
    col()
        .key("arc-shortcuts")
        .w_full()
        .gap(3.0)
        .child(
            action_row(p, "arc-new", &ic::EDIT, new_chat, Bind::TabNew.keycaps(), false)
                .on_press(|s: &mut App, tx: &mut Tx| s.new_session(tx))
                .on_secondary_press(|s: &mut App, press, tx| crate::recently_closed::open(s, press, tx)),
        )
        .children(todo::offered(s).then(|| todo::entry(s, p)))
        .children(todo::offered(s).then(|| binders::entry(s, p)))
        .child(
            action_row(p, "arc-scheduled", &crate::automations::CLOCK, tasks(), vec![], scheduled)
                .on_press(crate::automations::toggle),
        )
        .child(
            action_row(p, "arc-workspace", &ic::FOLDER, t!("rune.files.workspace"), Bind::Home.keycaps(), s.home_shown())
                .on_press(|s: &mut App, tx: &mut Tx| {
                    s.toggle_home(tx);
                }),
        )
        .children(s.in_root_session().then(|| {
            action_row(p, "arc-review", &ic::REVIEW, review, vec![], false)
                .on_press(|s: &mut App, tx: &mut Tx| {
                    if let Some(id) = s.open_root_session() {
                        s.close_settings();
                        s.show_review(&id, tx);
                    }
                })
        }))
        .child(action_row(p, "arc-extensions", &ic::EXTENSIONS, t!("settings.tab.extensions"), vec![], extensions)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                crate::settings::open_settings_tx(s, library.clone(), tx);
            }))
}

pub(crate) fn add_project(p: &Pal) -> El {
    button(p, "arc-add-project", t!("rune.arc.newProject"))
        .size(24.0, 24.0)
        .center()
        .hover_alone()
        .child(icon(&ic::FOLDER_ADD_LEFT, 15.0).color(p.icon_muted))
        .on_press(projects::create)
}

// Keep the native dictation control whenever Hex reports its presence.
pub(super) fn setup_mic(p: &Pal) -> El {
    static MIC: Icon = Icon {
        name: "arc-microphone",
        view: 16.0,
        body: r#"<path d="M5.5 4a2.5 2.5 0 0 1 5 0v3a2.5 2.5 0 0 1-5 0ZM3 7a5 5 0 0 0 10 0M8 12v2.5M6 14.5h4" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/>"#,
    };
    button(p, "arc-setup-mic", t!("rune.arc.voice"))
        .size(28.0, 28.0)
        .center()
        .child(icon(&MIC, 16.0).color(p.icon_muted))
        .menu_button("arc-setup-mic", |s: &mut App, tx: &mut Tx| {
            let tip = opencode_feature_tips::Tip::Hex;
            let menu = Menu::new(tip.title()).item(Item::new("setup", t!("rune.arc.voice")));
            popup::open_drawn(
                s,
                menu,
                "arc-setup-mic".to_owned(),
                tx,
                move |_, choice, tx| {
                    if choice == Some("setup") {
                        harness_log::open_url(tx, tip.url());
                    }
                },
            );
        })
}

pub(super) fn approval_label(s:&App) -> &'static str {
    if projects::local(s) { access::label(s) }
    else if s.auto_accepting() { t!("rune.arc.auto") } else { t!("rune.arc.ask") }
}

pub(super) fn approvals(s: &App, p: &Pal, compact: bool) -> El {
    let auto = s.auto_accepting();
    let ask = t!("rune.arc.ask");
    let approve = t!("rune.arc.auto");
    let label = approval_label(s);
    let ink = if auto { p.accent } else { p.text };
    let trigger = button(p, "arc-access", label)
        .h(28.0)
        .px(7.0)
        .gap(4.0)
        .shrink()
        .min_w(24.0);
    let trigger = if compact {
        trigger.child(icon(&ic::SETTINGS_GEAR, 15.0).color(ink))
    } else {
        trigger
            .child(text(label).font(UI).color(ink))
            .child(icon(&ic::CHEVRON_DOWN, 12.0).color(p.faint))
    };
    if projects::local(s) { return trigger.on_press(access::open); }
    trigger.menu_button("arc-access", move |s: &mut App, tx: &mut Tx| {
        let menu = Menu::new(t!("rune.arc.access"))
            .item(Item::new("ask", ask).radio(!auto))
            .item(Item::new("auto", approve).radio(auto));
        popup::open_drawn(s, menu, "arc-access".to_owned(), tx, |s, choice, tx| {
            if let Some("auto" | "ask") = choice
                && s.auto_accepting() != (choice == Some("auto"))
            {
                s.toggle_auto_accept(tx);
            }
        });
    })
}
