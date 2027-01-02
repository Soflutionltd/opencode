//! What waits for the user in every project, by importance: what holds an agent back, what failed, what
//! they have to decide, then the replies not read yet. They are lines on one side, and the one to deal
//! with now is whole on the other.
//!
//! The page shares `Route::Automations`, so that history, tabs and shortcuts treat it as any page
//! without a conversation. `shown` tells which of the two is there.
use super::*;
use crate::session_menu::SessionMenuHost as _;
use crate::shell::navigation::{self, model::{NavSession, Status, ViewInput}};
use opencode_kernel::{KernelBuilder, Slot};
use opencode_kit::model::{Pending, PermissionInput, SharedStr};
use opencode_kit::servers::ServerKey;
use opencode_ui::style::{DOT, Dot, status_dot};
use opencode_ui::widgets;
use rune_kit::ButtonVariant;
use decide::card::PAGE;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// How many replies are read at once.
const MOST: usize = 50;
const PATIENCE: Duration = Duration::from_secs(15);
/// Narrower than this, the list goes below what is chosen in it.
const SPLIT: f32 = 760.0;
const LIST: f32 = 380.0;
/// A longer command is read in its conversation before it is allowed.
const LINES: usize = 6;
const LONGEST: usize = 600;
const TITLE: TextStyle = TextStyle::new(18.0, 600.0).lh(26.0);
const COMMAND: TextStyle = TextStyle::new(12.0, 440.0).mono().lh(18.0);

static SPACE: Slot<Space> = Slot::new();

pub(super) static TRAY: Icon = Icon {
    name: "arc-todo",
    view: 16.0,
    body: r#"<path d="M1.75 9h3.5l1 2h3.5l1-2h3.500M1.750 9l1.900-5.750h8.700L14.250 9v3.750H1.750z" fill="none" stroke="currentColor" stroke-linejoin="round"/>"#,
};

#[derive(Default)]
struct Space {
    on: bool,
    /// The start of the last reply of each conversation, with the activity it was read at.
    replies: HashMap<String, Preview>,
    reading: bool,
}

#[derive(Clone, PartialEq)]
struct Preview {
    at: i64,
    text: String,
    error: Option<String>,
}

enum Need<'a> {
    Answer(&'a Pending),
    Read,
    /// What went wrong after its reply was read.
    Broken(String),
    /// Something else than the user.
    Wait(String),
}

struct Item<'a> {
    session: &'a NavSession,
    project: Option<&'a str>,
    need: Need<'a>,
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&SPACE);
    b.schedule(crate::tick::stage::REACT_SHELL, "arc.todo", |s, _, _| read(s));
}

/// Only ArcCode's own service tells how replies start.
pub(super) fn offered(s: &App) -> bool {
    enabled() && projects::local(s)
}

pub(crate) fn shown(s: &App) -> bool {
    s.kernel.slots.get(&SPACE).on && *rune::Tracked::untracked(&s.route) == Route::Automations
}

/// Gives the route back to the scheduled tasks. Says whether the page was there.
pub(crate) fn leave(s: &mut App, tx: &mut Tx) -> bool {
    let there = s.kernel.slots.untracked(&SPACE).on;
    if !there {
        return false;
    }
    let there = shown(s);
    s.kernel.slots.get_mut(&SPACE).on = false;
    tx.instant();
    there
}

fn open(s: &mut App, tx: &mut Tx) {
    if shown(s) && !s.settings_open() {
        leave(s, tx);
        // From here, the route's own toggle goes back to the tab shown before.
        crate::automations::toggle(s, tx);
        return;
    }
    show(s, tx);
}

pub(super) fn show(s: &mut App, tx: &mut Tx) {
    crate::automations::open(s, tx);
    s.kernel.slots.get_mut(&SPACE).on = true;
    tx.instant();
}

/// The conversations of the page, by what they wait for.
#[derive(Default)]
struct Sorted<'a> {
    held: Vec<Item<'a>>,
    failed: Vec<Item<'a>>,
    waiting: Vec<Item<'a>>,
    read: Vec<Item<'a>>,
}

impl<'a> Sorted<'a> {
    fn all(&self) -> impl Iterator<Item = &Item<'a>> {
        self.held.iter().chain(&self.failed).chain(&self.read).chain(&self.waiting)
    }
}

/// At most one line per conversation, and one per decision.
fn items<'a>(s: &'a App, input: &'a ViewInput) -> Vec<Item<'a>> {
    let here = crate::servers::runtime::active(s);
    let mut asked: HashMap<&str, &Pending> = HashMap::new();
    for pending in s.pending.iter() {
        asked.entry(s.root_of(pending.session())).or_insert(pending);
    }
    let waits = waits::all(s);
    let roots = input.sessions.iter().filter(|own| own.server == *here && own.parent_id.as_deref().is_none());
    let found = roots.filter(|own| !own.archived && !own.hidden).filter_map(|own| {
        let need = match (asked.get(&*own.id), waits.of(s, own)) {
            (Some(pending), _) => Need::Answer(pending),
            (None, Some(waits::Wait::Other(why))) => Need::Wait(why),
            (None, Some(waits::Wait::Broken(why))) => Need::Broken(why),
            (None, None) if matches!(own.status, Status::Unread | Status::Failed) => Need::Read,
            (None, None) => return None,
        };
        let group = projects::find(&input.groups, &own.directory).map(|group| group.name.as_str());
        let project = group.or_else(|| own.project_id.as_ref().map(|_| &*own.project_name));
        Some(Item { session: own, project, need })
    });
    found.collect()
}

fn sorted<'a>(s: &'a App, input: &'a ViewInput) -> Sorted<'a> {
    let mut all = Sorted::default();
    for item in items(s, input) {
        match item.need {
            Need::Answer(_) => all.held.push(item),
            Need::Broken(_) => all.failed.push(item),
            Need::Read if item.session.status == Status::Failed => all.failed.push(item),
            Need::Read => all.read.push(item),
            Need::Wait(_) => all.waiting.push(item),
        }
    }
    // An agent held back for long comes first. Elsewhere, what is new does.
    all.held.sort_by_key(since);
    for list in [&mut all.failed, &mut all.read, &mut all.waiting] {
        list.sort_by_key(|item| std::cmp::Reverse(since(item)));
    }
    all
}

fn since(item: &Item) -> i64 {
    match item.need {
        Need::Answer(_) => item.session.request_since.unwrap_or(item.session.activity),
        _ => item.session.activity,
    }
}

pub(super) fn name() -> &'static str {
    tr("To do", "À traiter")
}

/// Its row in the sidebar, with how many lines the page has.
pub(super) fn entry(s: &App, p: &Pal) -> El {
    let (input, _) = navigation::cached_view(s);
    let count = sorted(s, &input).all().count() + decide::points(s, false).len();
    let open_now = shown(s) && !s.settings_open();
    let name = name();
    let row = sidebar::action_row(p, "arc-todo", &TRAY, name, vec![], open_now).on_press(open);
    if count == 0 {
        return row;
    }
    row.label(format!("{name}, {count}"))
        .child(spacer())
        .child(text(count.to_string()).font(UI_MED).color(p.text).a11y_hidden())
}

/// Reads how the replies on the page start, once for each.
fn read(s: &mut App) -> bool {
    let space = s.kernel.slots.untracked(&SPACE);
    if !space.on || space.reading || !shown(s) || s.settings_open() || s.window.is_settings() {
        return false;
    }
    let input = navigation::cached_or_collect_input(s);
    let mut wanted = items(s, &input);
    // The newest are read first when there are many.
    wanted.sort_by_key(|item| std::cmp::Reverse(since(item)));
    let wanted = wanted.into_iter().filter(|item| matches!(item.need, Need::Read)).map(|item| item.session);
    let wanted = wanted.filter(|own| space.replies.get(&*own.id).is_none_or(|known| known.at != own.activity));
    let wanted: Vec<(String, i64)> = wanted.take(MOST).map(|own| (own.id.to_string(), own.activity)).collect();
    if wanted.is_empty() {
        return false;
    }
    s.kernel.slots.get_mut(&SPACE).reading = true;
    let ids: Vec<&str> = wanted.iter().map(|(id, _)| id.as_str()).collect();
    let route = format!("/api/experimental/session/previews?sessions={}", ids.join(","));
    s.job_async(move |server| async move {
        let reply = server.get_within(&route, PATIENCE).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            let space = s.kernel.slots.get_mut(&SPACE);
            space.reading = false;
            let kept: HashSet<&str> = wanted.iter().map(|(id, _)| id.as_str()).collect();
            if space.replies.len() > 4 * MOST {
                space.replies.retain(|id, _| kept.contains(id.as_str()));
            }
            // One that could not be read shows its title alone, and is not asked again until it changes.
            let reply = reply.unwrap_or_default();
            for (id, at) in wanted {
                let own = &reply["data"][&id];
                let text = own["text"].as_str().unwrap_or_default().to_owned();
                let error = own["error"].as_str().map(str::to_owned);
                space.replies.insert(id, Preview { at, text, error });
            }
            tx.instant();
        }) as crate::jobs::Apply
    });
    false
}

/// What was chosen, otherwise an agent held back, then a decision.
fn current<'i, 'a, 'q>(s: &'q App, all: &'i Sorted<'a>, queue: &decide::card::Queue<'q>) -> (Option<&'i Item<'a>>, Option<&'q decide::Point>) {
    let chosen = decide::card::chosen(s, PAGE);
    let chat = chosen.and_then(|id| all.all().find(|item| *item.session.id == *id));
    let decided = queue.all().any(|own| Some(own.id()) == chosen);
    let chat = chat.or_else(|| all.held.first().filter(|_| !decided));
    let point = decide::now(s, queue).filter(|_| chat.is_none());
    (chat.or_else(|| all.all().next().filter(|_| point.is_none())), point)
}

/// The decision the page shows, when it is not a conversation.
pub(super) fn decision(s: &App) -> Option<&decide::Point> {
    let (input, _) = navigation::cached_view(s);
    current(s, &sorted(s, &input), &decide::everywhere(s)).1
}

pub(crate) fn page(s: &App, p: &Pal, width: f32) -> El {
    let (input, _) = navigation::cached_view(s);
    let all = sorted(s, &input);
    let queue = decide::everywhere(s);
    let empty = all.all().next().is_none() && queue.all().next().is_none();
    let page = col().key("todo-page").grow(1.0).shrink().min_h(0.0).w_full();
    if empty {
        let empty = col()
            .key("todo-empty")
            .w_full()
            .grow(1.0)
            .px(24.0)
            .gap(4.0)
            .center()
            .child(text(tr("Nothing is waiting for you", "Rien ne vous attend")).font(TextStyle::new(15.0, 600.0).lh(24.0)).color(p.text))
            .child(text(tr("Decisions, questions from agents and finished replies arrive here.", "Les décisions à prendre, les questions des agents et les réponses finies arrivent ici.")).font(UI).color(p.muted).wrap());
        return page.child(empty);
    }
    let (chat, point) = current(s, &all, &queue);
    let on = chat.map(|item| &*item.session.id).or(point.map(|own| own.id()));

    let chats = |items: &[Item]| items.iter().map(|item| line(s, p, item, on == Some(&*item.session.id))).collect::<Vec<_>>();
    let group = |key: String, name: String, end: Option<El>, rows: Vec<El>| {
        let name = row().w_full().center_y().child(decide::card::heading(p, name).grow(1.0).shrink()).children(end);
        (!rows.is_empty()).then(|| col().key(key).w_full().child(name).children(rows))
    };
    let unread = all.read.iter().filter(|item| item.session.status == Status::Unread);
    let unread: Vec<(ServerKey, SharedStr)> = unread.map(|item| (item.session.server.clone(), item.session.id.clone())).collect();
    let read_all = (!unread.is_empty()).then(|| {
        action(p, "todo-read-all".into(), tr("Mark all as read", "Tout marquer comme lu"))
            .on_press(move |s: &mut App, tx: &mut Tx| seen(s, &unread, tx))
    });
    let decisions = decide::grouped(s, &queue.fresh).into_iter().enumerate().filter_map(|(at, (name, points))| {
        let rows = points.iter().map(|own| decide::card::title(s, p, own, PAGE, on == Some(own.id()))).collect();
        group(format!("todo-project-{at}"), name, None, rows)
    });
    let list = col()
        .key("todo-list-body")
        .w_full()
        .px(10.0)
        .pt(20.0)
        .pb(18.0)
        .gap(18.0)
        .child(text(name()).key("todo-title").role("heading").font(TITLE).color(p.text).px(10.0))
        .children(group("todo-held".into(), tr("Agents held back", "Agents bloqués").into(), None, chats(&all.held)))
        .children(group("todo-failed".into(), tr("Failed", "En échec").into(), None, chats(&all.failed)))
        .children(decisions)
        .children(decide::card::folds(s, p, &queue, PAGE, on))
        .children(group("todo-read".into(), tr("To read", "À lire").into(), read_all, chats(&all.read)))
        .children(group("todo-waiting".into(), tr("Waiting for something else", "En attente d’autre chose").into(), None, chats(&all.waiting)));

    let shown = chat.map(|item| whole(s, p, item)).or(point.map(|own| decide::whole(s, p, own)));
    let foot = decide::card::foot(s, p, PAGE);
    let view = || col().w_full().grow(1.0).shrink().min_h(0.0);
    let scroll = |key: &'static str, body: El| opencode_ui::scroller::scroller(key).build::<App>(p, view(), body);
    if width < SPLIT {
        let top = col().w_full().px(20.0).pt(20.0).gap(16.0).children(shown).children(foot);
        return page.child(scroll("todo-scroll", col().w_full().child(top).child(list)));
    }
    let body = col().key("todo-whole").w_full().max_w(520.0).pt(64.0).pb(24.0).gap(18.0).children(shown).children(foot);
    let body = row().w_full().px(32.0).justify_center().child(body);
    let side = col().w(LIST).h_full().min_h(0.0).child(scroll("todo-list", list));
    let main = col().grow(1.0).shrink().min_w(0.0).h_full().min_h(0.0).child(scroll("todo-scroll", body));
    let rule = el().w(1.0).h_full().fill(p.border_muted);
    page.child(row().w_full().grow(1.0).shrink().min_h(0.0).items_stretch().child(side).child(rule).child(main))
}

fn seen(s: &mut App, keys: &[(ServerKey, SharedStr)], tx: &mut Tx) {
    sidebar::project_head::mark_read(s, keys);
    tx.instant();
}

pub(super) fn action(p: &Pal, key: String, name: &'static str) -> El {
    el().key(key)
        .role("button")
        .label_static(name)
        .px(8.0)
        .h(24.0)
        .center()
        .radius(6.0)
        .focus_default(p)
        .hover(p.hover)
        .press(p.pressed)
        .child(text(name).font(UI).color(p.muted).nowrap())
}

pub(super) fn ago(s: &App, at: i64) -> String {
    // The clock moves by the minute: what just happened is later than it.
    let now = s.now_minute_ms();
    if now - at < 60_000 {
        return tr("just now", "à l’instant").to_owned();
    }
    opencode_feature_automations::format::relative_time(at, now)
}

/// How long an agent has been held back.
fn held(s: &App, at: i64) -> String {
    let minutes = (s.now_minute_ms() - at) / 60_000;
    let long = match minutes {
        ..1 => return tr("blocked just now", "bloqué à l’instant").to_owned(),
        1..60 => format!("{minutes} min"),
        60..1440 => format!("{} h", minutes / 60),
        _ => format!("{} {}", minutes / 1440, tr("d", "j")),
    };
    format!("{} {long}", tr("blocked for", "bloqué depuis"))
}

fn line(s: &App, p: &Pal, item: &Item, on: bool) -> El {
    let own = item.session;
    let id = own.id.to_string();
    let dot = match (&item.need, own.status) {
        (Need::Answer(_), _) => Some(Dot::Attention),
        (Need::Broken(_), _) | (Need::Read, Status::Failed) => Some(Dot::Failed),
        (Need::Read, _) => Some(Dot::Unread),
        (Need::Wait(_), _) => None,
    };
    let sign = match dot {
        Some(dot) => status_dot(p, dot, DOT),
        // As wide as a dot in the row, so that the titles stay in line.
        None => icon(&crate::automations::CLOCK, 13.0).color(p.icon_muted).mx(-3.0),
    };
    decide::card::entry(p, format!("todo-{id}"), &own.title, on)
        .on_press(move |s: &mut App, tx: &mut Tx| decide::card::go(s, PAGE, &id, tx))
        .child(sign)
        .child(text(own.title.to_string()).font(UI).color(p.text).truncate_fade().grow(1.0).shrink().min_w(0.0))
        .child(text(ago(s, since(item))).font(UI).color(p.faint).nowrap())
}

/// A conversation, with what it needs.
fn whole(s: &App, p: &Pal, item: &Item) -> El {
    let own = item.session;
    let (server, id) = (own.server.clone(), own.id.clone());
    let preview = s.kernel.slots.get(&SPACE).replies.get(&*own.id);
    let words = |words: String, ink: Color| text(words).font(UI).color(ink).w_full().wrap();
    let when = match item.need {
        Need::Answer(_) => held(s, since(item)),
        _ => ago(s, since(item)),
    };
    let start = decide::origin(s, p, item.project.unwrap_or_default(), &own.title, &own.id);
    let head = row()
        .w_full()
        .h(28.0)
        .gap(12.0)
        .center_y()
        .child(start.grow(1.0).shrink().min_w(0.0))
        .child(text(when).font(UI).color(p.faint).nowrap());
    let title = text(own.title.to_string()).role("heading").font(TITLE).color(p.text).w_full().wrap();
    let body = col().key(format!("todo-whole-{}", own.id)).w_full().gap(8.0).child(head).child(title);
    let kit = &opencode_ui::palette::kit(p);
    let open = widgets::button(tr("Open the conversation", "Ouvrir la conversation"), ButtonVariant::Contrast)
        .on_press({
            let (server, id) = (server.clone(), id.clone());
            move |s: &mut App, tx: &mut Tx| s.open_session(&server, &id, tx)
        })
        .build(kit)
        .key("todo-open");
    let foot = row().pt(8.0).gap(8.0).center_y().child(open);
    match &item.need {
        Need::Answer(pending) => body.children(request(s, p, own, pending)),
        Need::Read => {
            let keys = [(server, id)];
            let read = widgets::button(tr("Mark as read", "Marquer comme lu"), ButtonVariant::Neutral)
                .on_press(move |s: &mut App, tx: &mut Tx| seen(s, &keys, tx))
                .build(kit)
                .key("todo-read-one");
            let error = preview.and_then(|own| own.error.as_deref()).map(session_view::turn_errors::unwrap_error);
            let told = match error {
                Some(why) => Some(words(why, p.danger)),
                None => preview.filter(|own| !own.text.is_empty()).map(|own| words(own.text.clone(), p.muted)),
            };
            body.children(told).child(foot.child(read))
        }
        Need::Broken(why) => body.child(words(why.clone(), p.danger)).child(foot),
        Need::Wait(why) => body.child(words(why.clone(), p.muted)).child(foot),
    }
}

/// The command to allow, when it shows whole. Anything else is decided in its conversation.
fn command(pending: &Pending) -> Option<&str> {
    let Pending::Permission { action, resources, input, automation: None, .. } = pending else { return None };
    if !matches!(action.as_str(), "shell" | "bash") {
        return None;
    }
    let command = match input.as_deref() {
        Some(PermissionInput::Shell { command, .. }) if !command.is_empty() => command,
        _ => match resources.as_slice() {
            [command] => command,
            _ => return None,
        },
    };
    (command.lines().count() <= LINES && command.chars().count() <= LONGEST).then_some(command)
}

/// What an agent asks, and the answers that can be given here.
fn request(s: &App, p: &Pal, own: &NavSession, pending: &Pending) -> Vec<El> {
    let kit = &opencode_ui::palette::kit(p);
    let words = |words: String| text(words).font(UI).color(p.muted).w_full().max_lines(2);
    let sent = s.kernel.slots.get(&crate::permission::PERMISSION_SENT).for_server(&own.server).contains(pending.id());
    let go = |name: &'static str| {
        let (server, id) = (own.server.clone(), own.id.clone());
        widgets::button(name, ButtonVariant::Neutral)
            .on_press(move |s: &mut App, tx: &mut Tx| s.open_session(&server, &id, tx))
            .build(kit)
            .key(format!("todo-open-{}", own.id))
    };
    let answers = |answers: Vec<El>| row().pt(6.0).gap(8.0).center_y().children(answers);
    let Some(command) = command(pending) else {
        let (said, name) = match pending {
            Pending::Form { fields, title, .. } => {
                let asked = fields.first().map(|field| if field.description.is_empty() { &field.title } else { &field.description });
                // What explains the question is read in the conversation.
                let asked = asked.filter(|own| !own.is_empty()).unwrap_or(title);
                let asked = asked.trim().rsplit("\n\n").next().unwrap_or_default();
                (asked.to_owned(), tr("Answer", "Répondre"))
            }
            Pending::Permission { action, .. } => {
                let asked = tr("Needs your approval.", "Demande votre accord.");
                (session_view::dock::permission::description(action).unwrap_or(asked).to_owned(), tr("See the request", "Voir la demande"))
            }
        };
        return vec![words(said), answers(vec![go(name)])];
    };
    let shown = text(command.to_owned())
        .font(COMMAND)
        .color(p.text)
        .wrap_anywhere()
        .dir(rune::Direction::Ltr);
    let shown = col().grow(1.0).shrink().min_w(0.0).px(9.0).py(5.0).radius(6.0).fill(p.layer1).child(shown);
    let decide = |key: &str, name: &'static str, variant, decision: &'static str| {
        let (server, id) = (own.server.clone(), pending.id().to_owned());
        widgets::button(name, variant)
            .disabled(sent)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                if crate::servers::runtime::with_server(s, &server, |s| s.reply_permission(&id, decision)).is_none() {
                    return;
                }
                tx.instant();
            })
            .build(kit)
            .key(format!("todo-{key}-{}", own.id))
    };
    let buttons = vec![
        shown,
        decide("deny", tr("Deny", "Refuser"), ButtonVariant::Neutral, "reject"),
        decide("allow", tr("Allow", "Autoriser"), ButtonVariant::Contrast, "once"),
    ];
    let why = match pending {
        Pending::Permission { review: Some(why), .. } if !why.is_empty() => why.clone(),
        _ => tr("Wants to run a command:", "Souhaite lancer une commande :").to_owned(),
    };
    vec![words(why), answers(buttons).w_full()]
}
