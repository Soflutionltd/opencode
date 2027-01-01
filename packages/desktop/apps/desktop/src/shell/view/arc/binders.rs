//! The projects of Arc: the user files their chats in them, from the sidebar, a menu or by dragging.
//! The service keeps them. A project's own page is a new chat's, with the chats it holds under it.
//!
//! The page of all of them shares `Route::Automations`, as `todo` does. In ArcCode the same page
//! shows the folders worked in (`folders`).
use super::*;
use crate::shell::navigation::{self, model::{NavSession, Status, ViewInput}, row_actions::PIN};
use opencode_kernel::{KernelBuilder, Slot};
use opencode_ui::widgets;
use rune::{DragPayload, PayloadHoverPhase, PopupAnchor, TextEdit};
use rune_kit::{ButtonVariant, TextInput};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::time::Duration;

mod editor;
mod folders;
mod side;
pub(crate) use folders::{Moved, away, in_use, move_back, move_to, session_source, target};
pub(super) use side::{chat_source, loose, section};

const PATIENCE: Duration = Duration::from_secs(15);
const ROUTE: &str = "/api/experimental/binder";
/// Under this width the cards are in one column.
const TWO_COLUMNS: f32 = 640.0;
const TITLE: TextStyle = TextStyle::new(22.0, 620.0).lh(30.0);
/// What the links to a project start with, in place of a conversation's id.
pub(crate) const PREFIX: &str = "bnd_";

static SPACE: Slot<Space> = Slot::new();

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
struct Binder {
    id: String,
    name: String,
    pinned: bool,
    archived: bool,
    created: i64,
}

#[derive(serde::Deserialize)]
struct Draft {
    directory: String,
    project: String,
}

#[derive(Default, serde::Deserialize)]
struct Kept {
    projects: Vec<Binder>,
    chats: HashMap<String, String>,
    drafts: Vec<Draft>,
}

/// What a dragged chat is over.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Over {
    Binder(String),
    /// The heading: a new project for this chat.
    New,
    /// The chats without a project.
    Loose,
}

struct Space {
    kept: Kept,
    /// Whether the service may know better.
    stale: bool,
    reading: bool,
    /// Whether the page of all the projects is there.
    on: bool,
    /// Those unfolded in the sidebar.
    open: HashSet<String>,
    folded: bool,
    dragged: Option<String>,
    over: Option<Over>,
    /// The project whose new chat waits for its folder.
    opening: Option<String>,
    editor: Option<editor::Editor>,
    query: TextEdit,
    by_name: bool,
}

impl Default for Space {
    fn default() -> Self {
        Self {
            kept: Kept::default(),
            stale: true,
            reading: false,
            on: false,
            open: HashSet::new(),
            folded: false,
            dragged: None,
            over: None,
            opening: None,
            editor: None,
            query: TextEdit::new(""),
            by_name: false,
        }
    }
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&SPACE);
    b.schedule(crate::tick::stage::REACT_SHELL, "arc.binders", |s, _, _| read(s));
    editor::register(b);
    folders::register(b);
}

/// What the sidebar and the tabs show of them.
pub(crate) fn stamp(s: &App) -> u64 {
    s.kernel.slots.version(&SPACE)
}

// The service's side.

pub(crate) fn refresh(s: &mut App) {
    if !s.kernel.slots.untracked(&SPACE).stale {
        s.kernel.slots.get_mut(&SPACE).stale = true;
    }
}

pub(crate) fn on_event(s: &mut App, ty: &str, deleted: &[String]) {
    let space = s.kernel.slots.untracked(&SPACE);
    // A draft of a project becomes one of its chats.
    let started = ty == "session.created" && !space.kept.drafts.is_empty();
    if started || ty == "binders.changed" || deleted.iter().any(|id| space.kept.chats.contains_key(id)) {
        refresh(s);
    }
}

fn read(s: &mut App) -> bool {
    let space = s.kernel.slots.untracked(&SPACE);
    if !space.stale || space.reading || !todo::offered(s) || !s.live() {
        return false;
    }
    let space = s.kernel.slots.get_mut(&SPACE);
    (space.stale, space.reading) = (false, true);
    s.job_async(move |server| async move {
        let reply = server.get_within(ROUTE, PATIENCE).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            s.kernel.slots.get_mut(&SPACE).reading = false;
            // Without an answer, what was known stays until the service comes back.
            if let Ok(reply) = reply {
                adopt(s, &reply);
                tx.instant();
            }
        }) as crate::jobs::Apply
    });
    false
}

fn adopt(s: &mut App, reply: &Value) {
    if let Ok(kept) = serde_json::from_value::<Kept>(reply["data"].clone()) {
        s.kernel.slots.get_mut(&SPACE).kept = kept;
    }
}

/// Asks the service for a change, whose answer is what it keeps from then on.
fn send(s: &mut App, method: &'static str, path: &str, body: Value) {
    if !s.live() {
        return;
    }
    let route = format!("{ROUTE}{path}");
    s.job_async(move |server| async move {
        let done = server.write(method, &route, Some(body)).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            match done {
                Ok(reply) => adopt(s, &reply),
                Err(error) => {
                    refresh(s);
                    let why = crate::errors::said(s, "", &error);
                    crate::status_toast::fail(s, tr("This could not be done", "Cela n’a pas pu être fait"), why);
                }
            }
            tx.instant();
        }) as crate::jobs::Apply
    });
}

/// Files a chat in `binder`, or takes it out of its project. It shows at once.
fn file(s: &mut App, chat: &str, binder: Option<&str>, tx: &mut Tx) {
    let kept = &mut s.kernel.slots.get_mut(&SPACE).kept;
    if kept.chats.get(chat).map(String::as_str) == binder {
        return;
    }
    match binder {
        Some(binder) => kept.chats.insert(chat.to_owned(), binder.to_owned()),
        None => kept.chats.remove(chat),
    };
    send(s, "PUT", "", json!({"sessionID":chat,"project":binder}));
    tx.animated();
}

// What they hold.

/// The user's own chats in Arc, the hidden ones too.
pub(super) fn chats<'a>(s: &App, input: &'a ViewInput) -> impl Iterator<Item = &'a NavSession> {
    let here = crate::servers::runtime::active(s).clone();
    input.sessions.iter().map(|own| &**own).filter(move |own| {
        own.server == here
            && !own.archived
            && own.parent_id.as_deref().is_none()
            && opencode_kit::path::is_arc_chat(&own.directory)
    })
}

struct Shelf<'a> {
    binder: &'a Binder,
    /// The latest first.
    chats: Vec<&'a NavSession>,
}

impl Shelf<'_> {
    fn at(&self) -> i64 {
        self.chats.first().map_or(self.binder.created, |own| own.activity.max(self.binder.created))
    }
}

/// The pinned ones first, then those used last.
fn shelves<'a>(s: &'a App, input: &'a ViewInput) -> Vec<Shelf<'a>> {
    let kept = &s.kernel.slots.get(&SPACE).kept;
    let mut held: HashMap<&str, Vec<&NavSession>> = HashMap::new();
    for own in chats(s, input).filter(|own| !own.hidden) {
        if let Some(binder) = kept.chats.get(&*own.id) {
            held.entry(binder).or_default().push(own);
        }
    }
    let mut all = Vec::with_capacity(kept.projects.len());
    for binder in &kept.projects {
        let mut chats = held.remove(binder.id.as_str()).unwrap_or_default();
        chats.sort_by_key(|own| std::cmp::Reverse(own.activity));
        all.push(Shelf { binder, chats });
    }
    all.sort_by_key(|own| (!own.binder.pinned, std::cmp::Reverse(own.at())));
    all
}

fn binder<'a>(s: &'a App, id: &str) -> Option<&'a Binder> {
    s.kernel.slots.get(&SPACE).kept.projects.iter().find(|own| own.id == id)
}

/// Whether a chat is in a project that is still in the list.
pub(super) fn filed(s: &App, chat: &str) -> bool {
    let kept = &s.kernel.slots.get(&SPACE).kept;
    kept.chats.get(chat).is_some_and(|id| kept.projects.iter().any(|own| own.id == *id && !own.archived))
}

/// The name of the project a draft belongs to.
pub(crate) fn draft_name<'a>(s: &'a App, directory: &str) -> Option<&'a str> {
    let kept = &s.kernel.slots.untracked(&SPACE).kept;
    let draft = kept.drafts.iter().find(|own| own.directory == directory)?;
    kept.projects.iter().find(|own| own.id == draft.project).map(|own| own.name.as_str())
}

/// The project whose page is on screen.
fn current(s: &App) -> Option<&Binder> {
    if !matches!(*s.route, Route::Draft(_)) || !spaces::chat_surface(s) {
        return None;
    }
    let kept = &s.kernel.slots.get(&SPACE).kept;
    let draft = kept.drafts.iter().find(|own| own.directory == s.draft_dir())?;
    kept.projects.iter().find(|own| own.id == draft.project)
}

pub(crate) fn on_page(s: &App) -> bool {
    current(s).is_some()
}

/// The composer's hint on a project's page.
pub(in crate::shell::view) fn hint(s: &App) -> Option<&'static str> {
    on_page(s).then(|| tr("New chat in this project", "Nouveau chat dans ce projet"))
}

/// What a project's page shows, for the regions that keep what they drew.
pub(in crate::shell::view) fn page_stamp(s: &App) -> Option<u64> {
    let own = current(s)?;
    let mut hasher = rustc_hash::FxHasher::default();
    (&own.id, &own.name, own.pinned).hash(&mut hasher);
    let input = navigation::cached_or_collect_input(s);
    for shelf in shelves(s, &input).iter().filter(|shelf| shelf.binder.id == own.id) {
        for chat in &shelf.chats {
            (&*chat.id, &*chat.title, chat.activity, chat.status, s.now_minute_ms()).hash(&mut hasher);
        }
    }
    Some(hasher.finish())
}

/// Opens a project's page: the new chat already begun there, or another.
pub(super) fn open(s: &mut App, id: &str, tx: &mut Tx) {
    s.close_settings();
    let space = s.kernel.slots.untracked(&SPACE);
    let begun = |directory: &str| space.kept.drafts.iter().any(|own| own.project == id && own.directory == directory);
    if let Some(uid) = s.tabs.iter().find(|tab| tab.is_draft() && begun(&tab.directory)).map(|tab| tab.uid()) {
        return s.select_tab(&uid, tx);
    }
    s.kernel.slots.get_mut(&SPACE).opening = Some(id.to_owned());
    let id = id.to_owned();
    if !s.live() {
        let directory = s.fixture_run.fixture["scratch"].as_str().map(str::to_owned);
        if let Some(directory) = directory {
            begin(s, &id, directory, tx);
        }
        return;
    }
    let route = rune::Tracked::version(&s.route);
    s.job_async(move |server| async move {
        let made = server.scratch(false).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            // The user went elsewhere meanwhile, or asked for another project.
            let wanted = s.kernel.slots.untracked(&SPACE).opening.as_ref() == Some(&id);
            if !wanted || route != rune::Tracked::version(&s.route) || !spaces::active(s) {
                return;
            }
            match made {
                Ok(directory) => begin(s, &id, directory, tx),
                Err(error) => crate::status_toast::failed_wire(s, t!("common.requestFailed"), &error),
            }
        }) as crate::jobs::Apply
    });
}

fn begin(s: &mut App, id: &str, directory: String, tx: &mut Tx) {
    let space = s.kernel.slots.get_mut(&SPACE);
    space.opening = None;
    space.kept.drafts.push(Draft { directory: directory.clone(), project: id.to_owned() });
    send(s, "PUT", "", json!({"directory":directory,"project":id}));
    s.new_session_in(&directory, tx);
    tx.instant();
}

/// A link to a project was followed.
pub(crate) fn follow(s: &mut App, id: &str, tx: &mut Tx) {
    if binder(s, id).is_none() {
        crate::status_toast::say(s, tr("This project is gone", "Ce projet n’existe plus"), "");
        return;
    }
    spaces::show(s, tx);
    open(s, id, tx);
}

// The menus.

fn open_menu(s: &mut App, id: &str, at: impl Into<PopupAnchor>, tx: &mut Tx) {
    let Some(own) = binder(s, id).cloned() else { return };
    let pin = if own.pinned { tr("Unpin", "Désépingler") } else { tr("Pin", "Épingler") };
    let archive = if own.archived { tr("Restore", "Restaurer") } else { t!("common.archive") };
    let menu = Menu::new(own.name.clone())
        .min_width(192.0)
        .item(Item::new("pin", pin).slot_icon(&PIN).letter("P"))
        .item(Item::new("edit", tr("Edit details", "Modifier les détails")).slot_icon(&ic::PENCIL_LINE).letter("E"))
        .item(Item::new("link", tr("Copy link", "Copier le lien")).slot_icon(&ic::COPY).letter("C"))
        .separator()
        .item(Item::new("archive", archive).slot_icon(&ic::ARCHIVE).letter("A"))
        .item(Item::new("remove", format!("{}…", t!("common.delete"))).danger(true).icon(&ic::TRASH).letter(popup::BACKSPACE));
    popup::open_drawn(s, menu, at, tx, move |s: &mut App, picked, tx| {
        let path = format!("/{}", own.id);
        match picked {
            Some("pin") => send(s, "PATCH", &path, json!({"pinned":!own.pinned})),
            Some("archive") => send(s, "PATCH", &path, json!({"archived":!own.archived})),
            Some("edit") => editor::rename(s, own.id, &own.name, tx),
            Some("remove") => editor::remove(s, own.id, tx),
            Some("link") => {
                let scheme = option_env!("OPENCODE_RUNE_URL_SCHEME").unwrap_or("soflution-opencode-live");
                tx.copy(format!("{scheme}://session/{}", own.id));
                crate::status_toast::say(s, t!("common.copied"), "");
            }
            _ => {}
        }
    });
}

/// Where a chat's menu can file it. Picks come back as `binder:<id>`.
pub(crate) fn choices(s: &App, chat: &str) -> Menu {
    let kept = &s.kernel.slots.get(&SPACE).kept;
    let now = kept.chats.get(chat);
    let mut projects: Vec<&Binder> = kept.projects.iter().filter(|own| !own.archived).collect();
    projects.sort_by_key(|own| (!own.pinned, own.name.to_lowercase()));
    let mut menu = Menu::new(t!("rune.arc.moveProject")).item(Item::new("binder:new", format!("{}…", t!("rune.arc.newProject"))));
    if !projects.is_empty() {
        menu = menu.separator();
    }
    for own in projects {
        menu = menu.item(Item::new(format!("binder:{}", own.id), own.name.clone()).radio(now == Some(&own.id)));
    }
    if now.is_some() {
        menu = menu.separator().item(Item::new("binder:", tr("Remove from project", "Retirer du projet")));
    }
    menu
}

pub(crate) fn choose(s: &mut App, chat: &str, choice: &str, tx: &mut Tx) {
    match choice {
        "new" => editor::create(s, Some(chat.to_owned()), tx),
        "" => file(s, chat, None, tx),
        id => file(s, chat, Some(id), tx),
    }
}

// The page of all of them.

pub(super) fn name() -> &'static str {
    tr("Projects", "Projets")
}

pub(crate) fn shown(s: &App) -> bool {
    s.kernel.slots.get(&SPACE).on && *rune::Tracked::untracked(&s.route) == Route::Automations
}

/// Gives the route back to the scheduled tasks. Says whether the page was there.
pub(crate) fn leave(s: &mut App, tx: &mut Tx) -> bool {
    if !s.kernel.slots.untracked(&SPACE).on {
        return false;
    }
    let there = shown(s);
    s.kernel.slots.get_mut(&SPACE).on = false;
    tx.instant();
    there
}

pub(super) fn show(s: &mut App, tx: &mut Tx) {
    crate::automations::open(s, tx);
    s.kernel.slots.get_mut(&SPACE).on = true;
    tx.instant();
}

/// Its row in the sidebar.
pub(super) fn entry(s: &App, p: &Pal) -> El {
    let open_now = shown(s) && !s.settings_open();
    sidebar::action_row(p, "arc-projects", &ic::FOLDER, name(), vec![], open_now).on_press(|s: &mut App, tx: &mut Tx| {
        if shown(s) && !s.settings_open() {
            leave(s, tx);
            crate::automations::toggle(s, tx);
            return;
        }
        show(s, tx);
    })
}

/// The colour of Arc's mark, for its projects.
fn tint(p: &Pal) -> Color {
    rune::color::hex(if p.dark { "#8d7aff" } else { "#5847d9" }).unwrap_or(p.accent)
}

fn count(chats: usize) -> String {
    match chats {
        0 => tr("No chats", "Aucun chat").to_owned(),
        1 => "1 chat".to_owned(),
        n => format!("{n} chats"),
    }
}

type Act = std::rc::Rc<dyn Fn(&mut App, &mut Tx)>;
type OpenMenu = std::rc::Rc<dyn Fn(&mut App, PopupAnchor, &mut Tx)>;

/// A project on the page, of either kind.
struct Card {
    key: String,
    name: String,
    about: String,
    at: i64,
    pinned: bool,
    lead: El,
    open: Act,
    pin: Act,
    menu: OpenMenu,
}

fn card(p: &Pal, own: Card) -> El {
    let Card { key, name, about, pinned, lead, open, pin, menu, .. } = own;
    let small = |key: String, label: &'static str, glyph: &'static Icon| {
        el().key(key)
            .role("button")
            .label_static(label)
            .help(label)
            .size(26.0, 26.0)
            .radius(6.0)
            .center()
            .focus_default(p)
            .hover(p.layer2)
            .press(p.pressed)
            .child(icon(glyph, 15.0).color(p.icon_muted))
    };
    let more_key = format!("{key}-more");
    let anchor = more_key.clone();
    let from_button = std::rc::Rc::clone(&menu);
    let more = small(more_key, t!("common.moreOptions"), &ic::OUTLINE_DOTS)
        .on_press(move |s: &mut App, tx: &mut Tx| from_button(s, anchor.clone().into(), tx))
        .group_opacity(0.0, 1.0);
    let label = if pinned { tr("Unpin", "Désépingler") } else { tr("Pin", "Épingler") };
    let pin = small(format!("{key}-pin"), label, &PIN).on_press(move |s: &mut App, tx: &mut Tx| pin(s, tx));
    // A pinned one says so without the pointer.
    let pin = if pinned { pin } else { pin.group_opacity(0.0, 1.0) };
    let words = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(text(name.clone()).font(UI_MED).color(p.text).truncate_fade())
        .child(text(about.clone()).font(UI_SMALL).color(p.faint).truncate_fade());
    row()
        .key(key)
        .role("button")
        .label(format!("{name}, {about}"))
        .w_full()
        .h(64.0)
        .pl(14.0)
        .pr(10.0)
        .gap(12.0)
        .center_y()
        .radius(10.0)
        .box_shadow(Pal::ring_in(p.border))
        .focus_inset(p)
        .hover_group_focus()
        .hover(p.hover)
        .press(p.pressed)
        .on_press(move |s: &mut App, tx: &mut Tx| open(s, tx))
        .on_secondary_press(move |s: &mut App, press: rune::PointerPress, tx: &mut Tx| menu(s, press.into(), tx))
        .child(lead)
        .child(words)
        .child(row().gap(2.0).child(more).child(pin))
}

pub(in crate::shell::view) fn page(s: &App, p: &Pal, width: f32) -> El {
    let (input, _) = navigation::cached_view(s);
    let space = s.kernel.slots.get(&SPACE);
    let arc = spaces::active(s);
    let (mut cards, archived) = match arc {
        true => {
            let (archived, cards): (Vec<_>, Vec<_>) = shelves(s, &input).into_iter().partition(|own| own.binder.archived);
            let draw = |shelves: Vec<Shelf>| shelves.iter().map(|own| shelf_card(s, p, own)).collect::<Vec<_>>();
            (draw(cards), draw(archived))
        }
        false => (folders::cards(s, p, &input), vec![]),
    };
    let any = !cards.is_empty() || !archived.is_empty();
    if space.by_name {
        cards.sort_by_key(|own| (!own.pinned, own.name.to_lowercase()));
    } else {
        cards.sort_by_key(|own| (!own.pinned, std::cmp::Reverse(own.at)));
    }
    let query = space.query.text.trim().to_lowercase();
    let found = |cards: Vec<Card>| cards.into_iter().filter(|own| own.name.to_lowercase().contains(&query)).collect::<Vec<_>>();
    let (cards, archived) = (found(cards), found(archived));

    let kit = &opencode_ui::palette::kit(p);
    let create = widgets::button(t!("rune.arc.newProject"), ButtonVariant::Contrast)
        .on_press(move |s: &mut App, tx: &mut Tx| if arc { editor::create(s, None, tx) } else { projects::create(s, tx) })
        .build(kit)
        .key("projects-new");
    let head = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(text(name()).key("projects-title").role("heading").font(TITLE).color(p.text))
        .child(spacer());
    let hint = tr("Search projects", "Rechercher un projet");
    let search = any.then(|| {
        TextInput::new(&space.query)
            .label(hint)
            .placeholder(hint)
            .width(Some(190.0))
            .selection_style(p.field_selection)
            .on_edit(|s: &mut App| &mut s.kernel.slots.get_mut(&SPACE).query)
            .build(kit)
            .key("projects-search")
    });
    let sort = any.then(|| {
        let label = if space.by_name { tr("By name", "Par nom") } else { tr("Most recent", "Plus récents") };
        button(p, "projects-sort", tr("Sort", "Trier"))
            .h(28.0)
            .px(8.0)
            .gap(6.0)
            .child(icon(&FILTER, 14.0).color(p.icon_muted))
            .child(text(label).font(UI).color(p.muted).nowrap())
            .menu_button("projects-sort", |s: &mut App, tx: &mut Tx| {
                let by_name = s.kernel.slots.get(&SPACE).by_name;
                let menu = Menu::new(tr("Sort", "Trier"))
                    .item(Item::new("recent", tr("Most recent", "Plus récents")).radio(!by_name))
                    .item(Item::new("name", tr("By name", "Par nom")).radio(by_name));
                popup::open_drawn(s, menu, "projects-sort".to_owned(), tx, |s: &mut App, picked, tx| {
                    if let Some(picked) = picked {
                        s.kernel.slots.get_mut(&SPACE).by_name = picked == "name";
                        tx.instant();
                    }
                });
            })
    });
    let head = head.children(sort).children(search).child(create);
    let columns = if width >= TWO_COLUMNS { 2 } else { 1 };
    let grid = |key: &'static str, cards: Vec<Card>| {
        let mut rows = col().key(key).w_full().gap(10.0);
        let mut cards = cards.into_iter().map(|own| card(p, own)).peekable();
        while cards.peek().is_some() {
            // The last one keeps the width of the others.
            let line = cards.by_ref().take(columns).map(Some).chain(std::iter::repeat_with(|| None)).take(columns);
            let line = line.map(|own| col().grow(1.0).flex_basis(0.0).min_w(0.0).children(own));
            rows = rows.child(row().w_full().gap(10.0).children(line));
        }
        rows
    };
    let mut body = col().key("projects-body").w_full().max_w(820.0).py(26.0).gap(22.0).child(head);
    if cards.is_empty() && archived.is_empty() {
        let (first, then) = match (any, arc) {
            (true, _) => (tr("No project has this name", "Aucun projet ne porte ce nom"), ""),
            (false, true) => (
                tr("Sort your chats into projects", "Rangez vos chats par projet"),
                tr("Create one, then drag chats onto it from the list.", "Créez-en un, puis glissez-y des chats depuis la liste."),
            ),
            (false, false) => (
                tr("No project yet", "Aucun projet pour l’instant"),
                tr("A project is a folder ArcCode works in.", "Un projet est un dossier dans lequel ArcCode travaille."),
            ),
        };
        let empty = col()
            .key("projects-empty")
            .w_full()
            .py(60.0)
            .gap(4.0)
            .center()
            .child(text(first).font(TextStyle::new(15.0, 600.0).lh(24.0)).color(p.text))
            .children((!then.is_empty()).then(|| text(then).font(UI).color(p.muted)));
        body = body.child(empty);
    }
    if !cards.is_empty() {
        body = body.child(grid("projects-cards", cards));
    }
    if !archived.is_empty() {
        let title = text(tr("Archived", "Archivés")).role("heading").font(UI_MED).color(p.muted);
        body = body.child(col().w_full().gap(10.0).child(title).child(grid("projects-archived", archived)));
    }
    let content = row().w_full().px(24.0).justify_center().child(body);
    let view = col().w_full().grow(1.0).shrink().min_h(0.0);
    col()
        .key("projects-page")
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .w_full()
        .child(opencode_ui::scroller::scroller("projects-scroll").build::<App>(p, view, content))
}

fn folder_tile(p: &Pal) -> El {
    let ink = tint(p);
    el().size(34.0, 34.0).radius(8.0).center().fill(ink.alpha(0.12)).child(icon(&ic::FOLDER, 17.0).color(ink))
}

fn shelf_card(s: &App, p: &Pal, own: &Shelf) -> Card {
    let Binder { id, name, pinned, .. } = own.binder.clone();
    let (to_open, to_pin) = (id.clone(), format!("/{id}"));
    Card {
        key: format!("project-{id}"),
        name,
        about: format!("{} · {}", count(own.chats.len()), todo::ago(s, own.at())),
        at: own.at(),
        pinned,
        lead: folder_tile(p),
        open: std::rc::Rc::new(move |s, tx| {
            s.kernel.slots.get_mut(&SPACE).open.insert(to_open.clone());
            open(s, &to_open, tx);
        }),
        pin: std::rc::Rc::new(move |s, _| send(s, "PATCH", &to_pin, json!({"pinned":!pinned}))),
        menu: std::rc::Rc::new(move |s, at, tx| open_menu(s, &id, at, tx)),
    }
}

// A project's page.

/// Over its composer.
pub(in crate::shell::view) fn heading(s: &App, p: &Pal) -> Option<El> {
    let own = current(s)?;
    let id = own.id.clone();
    let more = button(p, "project-page-more", t!("common.moreOptions"))
        .size(28.0, 28.0)
        .justify_center()
        .child(icon(&ic::OUTLINE_DOTS, 16.0).color(p.icon_muted))
        .on_press(move |s: &mut App, tx: &mut Tx| open_menu(s, &id, "project-page-more".to_owned(), tx));
    Some(
        row()
            .key("project-heading")
            .w_full()
            .gap(12.0)
            .center_y()
            .child(folder_tile(p))
            .child(text(own.name.clone()).role("heading").font(TITLE).color(p.text).grow(1.0).shrink().min_w(0.0).truncate_fade())
            .child(more),
    )
}

/// Under its composer.
pub(in crate::shell::view) fn held(s: &App, p: &Pal) -> Option<El> {
    let id = current(s)?.id.clone();
    let input = navigation::cached_or_collect_input(s);
    let shelf = shelves(s, &input).into_iter().find(|own| own.binder.id == id)?;
    let mut list = col().key("project-chats").w_full().max_w(880.0).pt(18.0).pb(26.0);
    if shelf.chats.is_empty() {
        let words = tr("Write the first chat here, or drag one onto the project.", "Écrivez le premier chat ici, ou glissez-en un sur le projet.");
        list = list.child(row().w_full().py(24.0).justify_center().child(text(words).font(UI).color(p.muted)));
    }
    for (index, own) in shelf.chats.iter().enumerate() {
        let line = (index > 0).then(|| rune::hairline(p.border_muted));
        let chat = own.id.clone();
        let row = row()
            .key(format!("project-chat-{}", own.id))
            .role("button")
            .label(own.title.to_string())
            .w_full()
            .h(44.0)
            .px(12.0)
            .gap(12.0)
            .center_y()
            .radius(8.0)
            .focus_inset(p)
            .hover(p.hover)
            .press(p.pressed)
            .child(text(crate::tabs::tab_title(&own.title)).font(UI_MED).color(p.text).grow(1.0).shrink().min_w(0.0).truncate_fade())
            .children(spaces::marks(p, own))
            .child(text(todo::ago(s, own.activity)).font(UI).color(p.faint).nowrap())
            .on_press(move |s: &mut App, tx: &mut Tx| s.open(&chat, tx));
        list = list.children(line).child(navigation::row_actions::on_chat(row, own));
    }
    let content = row().w_full().px(24.0).justify_center().child(list);
    let view = col().w_full().grow(1.0).shrink().min_h(0.0);
    Some(opencode_ui::scroller::scroller("project-chats-scroll").build::<App>(p, view, content))
}

/// Projects of a story, in place of the service's.
#[cfg(all(not(target_arch = "wasm32"), feature = "stories"))]
pub(crate) fn seed(s: &mut App, kept: Value, all: bool) {
    let space = s.kernel.slots.get_mut(&SPACE);
    space.kept = serde_json::from_value(kept).unwrap_or_default();
    space.on = all;
}
