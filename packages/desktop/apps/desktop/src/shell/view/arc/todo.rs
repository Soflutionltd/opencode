//! What waits for the user in every project: what they have to decide, what holds an agent back, then
//! the replies not read yet.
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
use rune_kit::{ButtonVariant, ScrollBar};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// How many replies are read at once.
const MOST: usize = 50;
const PATIENCE: Duration = Duration::from_secs(15);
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

/// What the user has to see, the newest first: at most one line per conversation.
fn items<'a>(s: &'a App, input: &'a ViewInput) -> Vec<Item<'a>> {
    let here = crate::servers::runtime::active(s);
    let mut asked: HashMap<&str, &Pending> = HashMap::new();
    for pending in s.pending.iter() {
        asked.entry(s.root_of(pending.session())).or_insert(pending);
    }
    let roots = input.sessions.iter().filter(|own| own.server == *here && own.parent_id.as_deref().is_none());
    let found = roots.filter(|own| !own.archived && !own.hidden).filter_map(|own| {
        let need = match asked.get(&*own.id) {
            Some(pending) => Need::Answer(pending),
            None if matches!(own.status, Status::Unread | Status::Failed) => Need::Read,
            None => return None,
        };
        let group = projects::find(&input.groups, &own.directory).map(|group| group.name.as_str());
        let project = group.or_else(|| own.project_id.as_ref().map(|_| &*own.project_name));
        Some(Item { session: own, project, need })
    });
    let mut found: Vec<Item> = found.collect();
    found.sort_by_key(|item| std::cmp::Reverse(since(item)));
    found
}

fn since(item: &Item) -> i64 {
    match item.need {
        Need::Answer(_) => item.session.request_since.unwrap_or(item.session.activity),
        Need::Read => item.session.activity,
    }
}

pub(super) fn name() -> &'static str {
    tr("To do", "À traiter")
}

/// Its row in the sidebar, with how many conversations wait.
pub(super) fn entry(s: &App, p: &Pal) -> El {
    let (input, _) = navigation::cached_view(s);
    let count = items(s, &input).len() + decide::count(s);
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
    let wanted = items(s, &input).into_iter().filter(|item| matches!(item.need, Need::Read)).map(|item| item.session);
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

pub(crate) fn page(s: &App, p: &Pal) -> El {
    let (input, _) = navigation::cached_view(s);
    let (asked, done): (Vec<Item>, Vec<Item>) =
        items(s, &input).into_iter().partition(|item| matches!(item.need, Need::Answer(_)));
    let heading = |name: &str| text(name.to_owned()).font(UI_MED).color(p.muted);
    let list = |rows: Vec<El>| {
        let rows = rows.into_iter().enumerate().map(|(index, row)| {
            let line = (index > 0).then(|| rune::hairline(p.border_muted));
            let key = format!("todo-line-{index}");
            col().key(key).w_full().children(line).child(row)
        });
        col().w_full().radius(10.0).box_shadow(Pal::ring_in(p.border)).clip_corners([10.0; 4]).children(rows)
    };
    let mut body = col()
        .key("todo-body")
        .w_full()
        .max_w(760.0)
        .py(26.0)
        .gap(26.0)
        .child(text(tr("To do", "À traiter")).key("todo-title").role("heading").font(TITLE).color(p.text));
    if asked.is_empty() && done.is_empty() && !decide::any(s) {
        let empty = col()
            .key("todo-empty")
            .w_full()
            .py(60.0)
            .gap(4.0)
            .center()
            .child(text(tr("Nothing is waiting for you", "Rien ne vous attend")).font(TextStyle::new(15.0, 600.0).lh(24.0)).color(p.text))
            .child(text(tr("Decisions, questions from agents and finished replies arrive here.", "Les décisions à prendre, les questions des agents et les réponses finies arrivent ici.")).font(UI).color(p.muted));
        body = body.child(empty);
    }
    if !asked.is_empty() {
        let rows = asked.iter().map(|item| line(s, p, item)).collect();
        let title = row().w_full().px(14.0).child(heading(tr("Waiting for you", "Vous attend")));
        body = body.child(col().key("todo-asked").w_full().gap(8.0).child(title).child(list(rows)));
    }
    let (waiting, aside) = decide::groups(s, p, &input);
    if !waiting.is_empty() {
        let title = row().w_full().px(14.0).child(heading(tr("To decide", "À décider")));
        body = body.child(col().key("todo-decide").w_full().gap(8.0).child(title).child(col().w_full().gap(12.0).children(waiting)));
    }
    if !done.is_empty() {
        let keys: Vec<(ServerKey, SharedStr)> = done.iter().map(|item| (item.session.server.clone(), item.session.id.clone())).collect();
        let rows = done.iter().map(|item| line(s, p, item)).collect();
        let all = action(p, "todo-read-all".into(), tr("Mark all as read", "Tout marquer comme lu"))
            .on_press(move |s: &mut App, tx: &mut Tx| seen(s, &keys, tx));
        let title = row().w_full().pl(14.0).pr(6.0).center_y().child(heading(tr("Finished, not read yet", "Terminé, pas encore lu"))).child(spacer()).child(all);
        body = body.child(col().key("todo-done").w_full().gap(8.0).child(title).child(list(rows)));
    }
    if !aside.is_empty() {
        let title = row().w_full().px(14.0).child(heading(tr("Later", "Plus tard")));
        body = body.child(col().key("todo-aside").w_full().gap(8.0).child(title).child(col().w_full().gap(12.0).children(aside)));
    }
    let content = row().w_full().px(24.0).justify_center().child(body);
    col().key("todo-page").grow(1.0).shrink().min_h(0.0).w_full().child(content.scroll_bar_hover("todo-scroll"))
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

fn line(s: &App, p: &Pal, item: &Item) -> El {
    let own = item.session;
    let (server, id) = (own.server.clone(), own.id.clone());
    let preview = s.kernel.slots.get(&SPACE).replies.get(&*own.id);
    let error = preview.and_then(|own| own.error.clone());
    let dot = match (&item.need, own.status) {
        (Need::Answer(_), _) => Dot::Attention,
        (Need::Read, Status::Failed) => Dot::Failed,
        (Need::Read, _) => Dot::Unread,
    };
    let when = ago(s, since(item));
    let title = row()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(7.0)
        .child(text(own.title.to_string()).font(UI_MED).color(p.text).truncate_fade().shrink().min_w(0.0))
        .children(item.project.map(|name| text(name.to_owned()).font(UI).color(p.faint).nowrap()));
    let words = |words: String, ink: Color| text(words).font(UI).color(ink).w_full().max_lines(2);
    let mut body = col().grow(1.0).shrink().min_w(0.0).gap(3.0);
    let when = text(when).font(UI).color(p.faint).nowrap();
    let heading = row().w_full().gap(12.0).center_y().child(title);
    match &item.need {
        Need::Read => {
            let keys = [(server.clone(), id.clone())];
            let read = action(p, format!("todo-read-{}", own.id), tr("Mark as read", "Marquer comme lu"))
                .on_press(move |s: &mut App, tx: &mut Tx| seen(s, &keys, tx));
            // The button takes the place of the time under the pointer; its room is always kept.
            let end = row()
                .my(-3.0)
                .child(read.mr(-8.0).group_opacity(0.0, 1.0))
                .child(row().pin(None, Some(0.0), Some(0.0), Some(0.0)).center_y().child(when).group_opacity(1.0, 0.0));
            body = body.child(heading.child(end));
            let told = match error {
                Some(why) => Some(words(why, p.danger)),
                None => preview.filter(|own| !own.text.is_empty()).map(|own| words(own.text.clone(), p.muted)),
            };
            body = body.children(told);
        }
        Need::Answer(pending) => body = body.child(heading.child(when)).children(request(s, p, own, pending)),
    }
    row()
        .key(format!("todo-{}", own.id))
        .role("button")
        .label(own.title.to_string())
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(11.0)
        .focus_inset(p)
        .hover(p.hover)
        .press(p.pressed)
        .hover_group()
        .on_press(move |s: &mut App, tx: &mut Tx| s.open_session(&server, &id, tx))
        .child(status_dot(p, dot, DOT).mt(6.5))
        .child(body)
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
