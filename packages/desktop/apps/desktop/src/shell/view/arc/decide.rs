//! What the agents left the user to decide, in every project: answered here, the answer goes back to
//! the conversation that asked.
use super::*;
use crate::session_menu::SessionMenuHost as _;
use crate::shell::navigation::model::ViewInput;
use opencode_kernel::{KernelBuilder, Slot};
use opencode_ui::style::DOT;
use opencode_ui::widgets;
use rune::TextEdit;
use rune_kit::{ButtonVariant, TextInput};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

pub(crate) mod beside;

const PATIENCE: Duration = Duration::from_secs(15);
/// Up to this many characters, where a question comes from is told beside it.
const SHORT: usize = 56;

static SPACE: Slot<Space> = Slot::new();

struct Space {
    points: Vec<Point>,
    /// Changes with the points.
    revision: u64,
    prepared: beside::Prepared,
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
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&SPACE);
    b.schedule(crate::tick::stage::REACT_SHELL, "arc.decide", |s, _, _| read(s));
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
fn send(s: &mut App, id: &str, method: &'static str, path: &str, body: Option<Value>, tx: &mut Tx) {
    if !s.kernel.slots.get_mut(&SPACE).sent.insert(id.to_owned()) {
        return;
    }
    let (id, route) = (id.to_owned(), format!("/api/experimental/point/{id}{path}"));
    s.job_async(move |server| async move {
        let done = server.write(method, &route, body).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            let space = s.kernel.slots.get_mut(&SPACE);
            space.sent.remove(&id);
            space.stale = true;
            match done {
                Ok(_) if method == "PUT" => {}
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

fn answer(s: &mut App, id: &str, words: &str, tx: &mut Tx) {
    let words = words.trim();
    if !words.is_empty() {
        send(s, id, "POST", "/answer", Some(json!({"text":words})), tx);
    }
}

fn submit(s: &mut App, tx: &mut Tx) {
    let writing = s.kernel.slots.get(&SPACE).writing.as_ref();
    if let Some((id, words)) = writing.map(|(id, edit)| (id.clone(), edit.text.clone())) {
        answer(s, &id, &words, tx);
    }
}

/// Those that wait, or those put aside, the oldest first: nothing is forgotten under what is new.
pub(super) fn points(s: &App, later: bool) -> Vec<&Point> {
    let mut points: Vec<&Point> = s.kernel.slots.get(&SPACE).points.iter().filter(|own| own.later == later).collect();
    points.sort_by_key(|own| own.created);
    points
}

/// The project and the conversation it comes from.
fn place(s: &App, input: &ViewInput, own: &Point) -> String {
    let here = crate::servers::runtime::active(s);
    // The sidebar follows a new name at once.
    let known = input.sessions.iter().find(|nav| nav.server == *here && *nav.id == *own.session);
    let title = known.map_or(own.title.as_str(), |nav| &*nav.title);
    let directory = known.map_or(own.directory.as_str(), |nav| &*nav.directory);
    let project = projects::find(&input.groups, directory).map(|group| group.name.as_str());
    let project = project.or_else(|| known.filter(|nav| nav.project_id.is_some()).map(|nav| &*nav.project_name));
    let project = project.or_else(|| directory.rsplit('/').next()).unwrap_or_default();
    if project.is_empty() { title.to_owned() } else { format!("{project} · {title}") }
}

/// A decision with its answers. A press beside them opens its conversation.
pub(super) fn line(s: &App, p: &Pal, input: &ViewInput, own: &Point) -> El {
    let kit = &opencode_ui::palette::kit(p);
    let space = s.kernel.slots.get(&SPACE);
    let sent = space.sent.contains(&own.id);
    let place = place(s, input, own);
    let (server, session) = (crate::servers::runtime::active(s).clone(), own.session.clone());
    let asked = text(own.question.clone()).font(UI_MED).color(p.text);
    let from = text(place.clone()).font(UI).color(p.faint).truncate_fade().shrink().min_w(0.0);
    let when = text(todo::ago(s, own.created)).font(UI).color(p.faint).nowrap();
    // A long question keeps its lines to itself.
    let (asked, below) = if own.question.chars().count() > SHORT {
        (row().child(asked.w_full().wrap()), Some(from.w_full()))
    } else {
        (row().gap(7.0).child(asked.nowrap()).child(from), None)
    };
    let heading = row().w_full().gap(12.0).child(asked.grow(1.0).shrink().min_w(0.0)).child(when);
    let mut body = col().grow(1.0).shrink().min_w(0.0).gap(3.0).child(heading).children(below);
    if !own.context.is_empty() {
        body = body.child(text(own.context.clone()).font(UI).color(p.muted).w_full().wrap());
    }

    let quiet = |key: &str, name: &'static str| todo::action(p, format!("decide-{key}-{}", own.id), name).disabled(sent);
    let mut answers = row().grow(1.0).shrink().min_w(0.0).gap(8.0).flex_wrap().center_y();
    for (index, option) in own.options.iter().enumerate() {
        let (id, words) = (own.id.clone(), option.clone());
        // The first one is what the agent recommends.
        let variant = if index == 0 { ButtonVariant::Contrast } else { ButtonVariant::Neutral };
        let button = widgets::button(option.clone(), variant)
            .disabled(sent)
            .on_press(move |s: &mut App, tx: &mut Tx| answer(s, &id, &words, tx));
        answers = answers.child(button.build(kit).key(format!("decide-option-{index}-{}", own.id)));
    }
    let writing = space.writing.as_ref().filter(|(id, _)| *id == own.id);
    if writing.is_none() {
        let id = own.id.clone();
        let write = widgets::button(tr("Answer…", "Répondre…"), ButtonVariant::Neutral).disabled(sent).on_press(move |s: &mut App, tx: &mut Tx| {
            let mut edit = TextEdit::new("");
            edit.focused = true;
            s.kernel.slots.get_mut(&SPACE).writing = Some((id.clone(), edit));
            tx.instant();
        });
        answers = answers.child(write.build(kit).key(format!("decide-write-{}", own.id)));
    }
    let (id, later) = (own.id.clone(), !own.later);
    let name = if own.later { tr("Bring back", "Remettre") } else { tr("Later", "Plus tard") };
    let aside = quiet("later", name).on_press(move |s: &mut App, tx: &mut Tx| send(s, &id, "PUT", "", Some(json!({"later":later})), tx));
    let id = own.id.clone();
    let drop = quiet("drop", tr("Give up", "Abandonner")).on_press(move |s: &mut App, tx: &mut Tx| send(s, &id, "DELETE", "", None, tx));
    if let Some((_, edit)) = writing {
        let hint = tr("Your answer", "Votre réponse");
        let field = TextInput::new(edit)
            .label(hint)
            .placeholder(hint)
            .width(None)
            .large()
            .selection_style(p.field_selection)
            .on_edit_opt(|s: &mut App| s.kernel.slots.get_mut(&SPACE).writing.as_mut().map(|(_, edit)| edit))
            .on_submit(submit)
            .build(kit)
            .key(format!("decide-field-{}", own.id))
            .autofocus();
        let button = widgets::button(tr("Send", "Envoyer"), ButtonVariant::Contrast)
            .disabled(sent || edit.text.trim().is_empty())
            .on_press(submit)
            .build(kit)
            .key(format!("decide-send-{}", own.id));
        body = body.child(row().key("decide-writing").w_full().pt(6.0).gap(8.0).center_y().child(field.grow(1.0).shrink().min_w(0.0)).child(button));
    }
    let quiet = row().center_y().child(aside).child(drop);
    let body = body.child(row().key("decide-answers").w_full().pt(6.0).gap(12.0).center_y().child(answers).child(quiet));
    let ring = el().key("open").size(DOT, DOT).radius(DOT / 2.0).border(1.5, p.icon_muted).mt(6.5).a11y_hidden();
    row()
        .key(format!("decide-{}", own.id))
        .role("button")
        .label(format!("{}, {place}", own.question))
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(11.0)
        .focus_inset(p)
        .hover(p.hover)
        .on_press(move |s: &mut App, tx: &mut Tx| s.open_session(&server, &session, tx))
        .child(ring)
        .child(body)
}
