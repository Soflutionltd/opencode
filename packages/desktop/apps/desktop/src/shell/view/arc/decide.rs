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
use std::collections::HashSet;
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(15);

static SPACE: Slot<Space> = Slot::new();

static BUBBLE: Icon = Icon {
    name: "arc-decide",
    view: 16.0,
    body: r#"<path d="M2.250 3.250h11.500v8H7.500L4.750 13.500v-2.250h-2.500z" fill="none" stroke="currentColor" stroke-linejoin="round"/>"#,
};

struct Space {
    points: Vec<Point>,
    /// Whether the service may know better.
    stale: bool,
    reading: bool,
    writing: Option<(String, TextEdit)>,
    /// Those whose answer or change is on its way.
    sent: HashSet<String>,
}

impl Default for Space {
    fn default() -> Self {
        Self { points: vec![], stale: true, reading: false, writing: None, sent: HashSet::new() }
    }
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Point {
    id: String,
    #[serde(rename = "sessionID")]
    session: String,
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
            space.sent.retain(|id| points.iter().any(|own| own.id == *id));
            if space.writing.as_ref().is_some_and(|(id, _)| !points.iter().any(|own| own.id == *id)) {
                space.writing = None;
            }
            space.points = points;
            tx.instant();
        }) as crate::jobs::Apply
    });
    false
}

/// How many wait now. Those put aside do not count.
pub(super) fn count(s: &App) -> usize {
    s.kernel.slots.get(&SPACE).points.iter().filter(|own| !own.later).count()
}

pub(super) fn any(s: &App) -> bool {
    !s.kernel.slots.get(&SPACE).points.is_empty()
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
                Ok(_) => {
                    space.points.retain(|own| own.id != id);
                    space.writing.take_if(|(own, _)| *own == id);
                }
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

/// The two groups of the page: what waits, then what was put aside. One card for each conversation,
/// the one with the newest point first.
pub(super) fn groups(s: &App, p: &Pal, input: &ViewInput) -> (Vec<El>, Vec<El>) {
    let points = &s.kernel.slots.get(&SPACE).points;
    let of = |later: bool| {
        let mut cards: Vec<Vec<&Point>> = vec![];
        for own in points.iter().filter(|own| own.later == later) {
            match cards.iter_mut().find(|card| card.iter().any(|known| known.session == own.session)) {
                Some(card) => card.push(own),
                None => cards.push(vec![own]),
            }
        }
        cards.iter().filter_map(|card| Some(conversation(s, p, input, card.first()?, card))).collect()
    };
    (of(false), of(true))
}

/// A conversation, named at the top of what it left to decide. A press on its name opens it.
fn conversation(s: &App, p: &Pal, input: &ViewInput, newest: &Point, points: &[&Point]) -> El {
    let here = crate::servers::runtime::active(s);
    // The sidebar follows a new name at once.
    let known = input.sessions.iter().find(|own| own.server == *here && *own.id == *newest.session);
    let title = known.map_or_else(|| newest.title.clone(), |own| own.title.to_string());
    let directory = known.map_or(newest.directory.as_str(), |own| &*own.directory);
    let project = projects::find(&input.groups, directory).map(|group| group.name.as_str());
    let project = project.or_else(|| known.filter(|own| own.project_id.is_some()).map(|own| &*own.project_name));
    let project = project.or_else(|| directory.rsplit('/').next()).unwrap_or_default().to_owned();
    let (server, session) = (crate::servers::runtime::active(s).clone(), newest.session.clone());
    let side = if newest.later { "later" } else { "now" };
    let named = row()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(7.0)
        .child(text(title.clone()).font(UI_MED).color(p.text).truncate_fade().shrink().min_w(0.0))
        .child(text(project).font(UI).color(p.faint).nowrap());
    let heading = row()
        .key(format!("decide-open-{side}-{}", newest.session))
        .role("button")
        .label(format!("{}, {}", tr("Open the conversation", "Ouvrir la conversation"), title))
        .w_full()
        .px(14.0)
        .py(9.0)
        .gap(9.0)
        .center_y()
        .fill(p.layer1)
        .focus_inset(p)
        .hover(p.hover)
        .press(p.pressed)
        .on_press(move |s: &mut App, tx: &mut Tx| s.open_session(&server, &session, tx))
        .child(icon(&BUBBLE, 16.0).color(p.icon_muted))
        .child(named)
        .child(text(todo::ago(s, newest.created)).font(UI).color(p.faint).nowrap())
        .child(icon(&ic::CHEVRON_RIGHT, 14.0).color(p.icon_muted).mirror_in_rtl());
    let lines = points.iter().map(|own| {
        col().key(format!("decide-line-{}", own.id)).w_full().child(rune::hairline(p.border_muted)).child(line(s, p, own))
    });
    col()
        .key(format!("decide-card-{side}-{}", newest.session))
        .w_full()
        .radius(10.0)
        .box_shadow(Pal::ring_in(p.border))
        .clip_corners([10.0; 4])
        .child(heading)
        .children(lines)
}

fn line(s: &App, p: &Pal, own: &Point) -> El {
    let kit = &opencode_ui::palette::kit(p);
    let space = s.kernel.slots.get(&SPACE);
    let sent = space.sent.contains(&own.id);
    let heading = text(own.question.clone()).font(UI_MED).color(p.text).w_full().wrap();
    let mut body = col().key(format!("decide-{}", own.id)).w_full().px(14.0).py(12.0).gap(4.0).child(heading);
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
    body.child(row().key("decide-answers").w_full().pt(6.0).gap(12.0).center_y().child(answers).child(quiet))
}
