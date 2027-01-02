//! What the agents left the user to decide, in every project: answered here, the answer goes back to
//! the conversation that asked.
use super::*;
use crate::session_menu::SessionMenuHost as _;
use crate::shell::navigation::model::ViewInput;
use opencode_kernel::{KernelBuilder, Slot};
use opencode_ui::widgets;
use rune::TextEdit;
use rune_kit::{ButtonVariant, TextInput};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

pub(crate) mod beside;
pub(crate) mod card;

const PATIENCE: Duration = Duration::from_secs(15);
const STORE: &str = "arc.live";
/// The answers that did not leave yet, which outlive the app.
const ANSWERS: &str = "points.answers";

static SPACE: Slot<Space> = Slot::new();

struct Space {
    points: Vec<Point>,
    /// Changes with the points.
    revision: u64,
    prepared: card::Prepared,
    /// Whether the service may know better.
    stale: bool,
    reading: bool,
    writing: Option<(String, TextEdit)>,
    /// Those whose answer or change is on its way.
    sent: HashSet<String>,
}

impl Default for Space {
    fn default() -> Self {
        Self { points: vec![], revision: 0, prepared: Default::default(), stale: true, reading: false, writing: None, sent: HashSet::new() }
    }
}

impl Space {
    /// Keeps the points that `keep` keeps.
    fn replace(&mut self, keep: impl Fn(&Point) -> bool) {
        self.points.retain(keep);
        self.settle();
    }

    /// Forgets what was prepared for points that are gone.
    fn settle(&mut self) {
        self.revision += 1;
        self.sent.retain(|id| self.points.iter().any(|own| own.id == *id));
        self.writing.take_if(|(id, _)| !self.points.iter().any(|own| own.id == *id));
        self.prepared.keep(&self.points);
    }
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Point {
    id: String,
    #[serde(rename = "sessionID")]
    session: String,
    /// The reply that raised it, when it is known.
    #[serde(rename = "messageID", default)]
    message: Option<String>,
    title: String,
    directory: String,
    question: String,
    context: String,
    options: Vec<String>,
    created: i64,
    later: bool,
    /// When one put aside comes back.
    until: Option<i64>,
}

impl Point {
    pub(super) fn id(&self) -> &str {
        &self.id
    }
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&SPACE);
    b.schedule(crate::tick::stage::REACT_SHELL, "arc.decide", |s, _, _| {
        if card::kept(s) { read(s) } else { false }
    });
}

/// They may have changed: an agent said so, or the service came back.
pub(crate) fn refresh(s: &mut App) {
    if !s.kernel.slots.untracked(&SPACE).stale {
        s.kernel.slots.get_mut(&SPACE).stale = true;
    }
}

pub(crate) fn on_event(s: &mut App, ty: &str, deleted: &[String]) {
    if !deleted.is_empty() || matches!(ty, "points.changed" | "session.archived" | "session.unarchived") {
        refresh(s);
    }
}

fn read(s: &mut App) -> bool {
    let space = s.kernel.slots.untracked(&SPACE);
    if !space.stale || space.reading || !todo::offered(s) {
        return false;
    }
    let space = s.kernel.slots.get_mut(&SPACE);
    (space.stale, space.reading) = (false, true);
    s.job_async(move |server| async move {
        let reply = server.get_within("/api/experimental/point", PATIENCE).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            let space = s.kernel.slots.get_mut(&SPACE);
            space.reading = false;
            // Without an answer, what was known stays until the service comes back.
            let Some(points) = reply.ok().and_then(|own| serde_json::from_value::<Vec<Point>>(own["data"].clone()).ok()) else { return };
            space.points = points;
            space.settle();
            tx.instant();
        }) as crate::jobs::Apply
    });
    false
}

/// Asks the service for a change of one point.
fn send(s: &mut App, id: &str, method: &'static str, body: Option<Value>, tx: &mut Tx) {
    if !s.kernel.slots.get_mut(&SPACE).sent.insert(id.to_owned()) {
        return;
    }
    let later = body.as_ref().and_then(|own| own["later"].as_bool());
    let (id, route) = (id.to_owned(), format!("/api/experimental/point/{id}"));
    s.job_async(move |server| async move {
        let done = server.write(method, &route, body).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            let space = s.kernel.slots.get_mut(&SPACE);
            space.sent.remove(&id);
            space.stale = true;
            match done {
                Ok(_) if method == "PUT" => {
                    let later = later == Some(true);
                    // When it comes back is read with the points.
                    for own in space.points.iter_mut().filter(|own| own.id == id) {
                        (own.later, own.until) = (later, None);
                    }
                    if later {
                        space.prepared.forget(&id);
                        space.writing.take_if(|(own, _)| *own == id);
                    }
                    space.revision += 1;
                }
                Ok(_) => space.replace(|own| own.id != id),
                Err(error) => {
                    let why = crate::errors::said(s, "", &error);
                    crate::status_toast::fail(s, tr("This could not be done", "Cela n’a pas pu être fait"), why);
                }
            }
            tx.instant();
        }) as crate::jobs::Apply
    });
    tx.instant();
}

/// Those that wait, or those put aside, the oldest first: nothing is forgotten under what is new.
pub(super) fn points(s: &App, later: bool) -> Vec<&Point> {
    let now = s.now_minute_ms();
    let aside = |own: &Point| own.later && own.until.is_none_or(|until| now < until);
    let mut points: Vec<&Point> = s.kernel.slots.get(&SPACE).points.iter().filter(|own| aside(own) == later).collect();
    points.sort_by_key(|own| own.created);
    points
}

/// The project it comes from.
fn project(s: &App, input: &ViewInput, own: &Point) -> String {
    let here = crate::servers::runtime::active(s);
    // The sidebar follows a new name at once.
    let known = input.sessions.iter().find(|nav| nav.server == *here && *nav.id == *own.session);
    let directory = known.map_or(own.directory.as_str(), |nav| &*nav.directory);
    let project = projects::find(&input.groups, directory).map(|group| group.name.as_str());
    let project = project.or_else(|| known.filter(|nav| nav.project_id.is_some()).map(|nav| &*nav.project_name));
    project.or_else(|| directory.rsplit('/').next()).unwrap_or_default().to_owned()
}

/// By project, the one that waits for the longest first.
pub(super) fn grouped<'a>(s: &App, points: &[&'a Point]) -> Vec<(String, Vec<&'a Point>)> {
    let (input, _) = crate::shell::navigation::cached_view(s);
    let mut groups = Vec::<(String, Vec<&Point>)>::new();
    for own in points {
        let name = project(s, &input, own);
        match groups.iter_mut().find(|(known, _)| *known == name) {
            Some((_, points)) => points.push(own),
            None => groups.push((name, vec![own])),
        }
    }
    groups
}

/// Those of every project, as the page lists them.
pub(super) fn everywhere(s: &App) -> card::Queue<'_> {
    let mut queue = card::Queue::new(s, points(s, false), points(s, true));
    queue.fresh = grouped(s, &queue.fresh).into_iter().flat_map(|(_, points)| points).collect();
    queue
}

pub(super) fn now<'a>(s: &'a App, queue: &card::Queue<'a>) -> Option<&'a Point> {
    queue.now(s, card::PAGE)
}

/// The decision chosen on the page, under the conversation it comes from.
pub(super) fn whole(s: &App, p: &Pal, own: &Point) -> El {
    let (input, _) = crate::shell::navigation::cached_view(s);
    let here = crate::servers::runtime::active(s);
    let known = input.sessions.iter().find(|nav| nav.server == *here && *nav.id == *own.session);
    let title = known.map_or(own.title.as_str(), |nav| &*nav.title);
    card::card(s, p, own, card::PAGE, origin(s, p, &project(s, &input, own), title, &own.session))
}

/// Where something comes from. It opens that conversation.
pub(super) fn origin(s: &App, p: &Pal, project: &str, title: &str, session: &str) -> El {
    let (server, session) = (crate::servers::runtime::active(s).clone(), session.to_owned());
    let name = if project.is_empty() { title.to_owned() } else { format!("{project} / {title}") };
    let link = row()
        .key("todo-origin")
        .role("button")
        .label(format!("{}, {name}", tr("Open the conversation", "Ouvrir la conversation")))
        .h(28.0)
        .px(6.0)
        .ml(-6.0)
        .radius(6.0)
        .center_y()
        .shrink()
        .min_w(0.0)
        .focus_default(p)
        .hover(p.hover)
        .press(p.pressed)
        .on_press(move |s: &mut App, tx: &mut Tx| s.open_session(&server, &session, tx))
        .child(text(name).font(UI).color(p.muted).truncate_fade().shrink().min_w(0.0));
    row().child(link)
}
