//! Asks one question to several models and shows their answers side by side.
//!
//! The service runs each model in a session of its own, which only reads. Here the user picks the
//! models over the prompt, reads the answers in the conversation's place, and keeps one.
use super::*;
use crate::storage;
use opencode_kernel::{KernelBuilder, Slot};
use opencode_kit::client::{Prepared, Prompt, Server};
use opencode_kit::model::{ModelRef, SessionInfo};
use opencode_kit::wire_error::WireError;
use opencode_ui::widgets;
use rune::time::Instant;
use rune_kit::ButtonVariant;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// Its row in the composer's + menu.
pub(crate) const MENU: &str = "arc.compare";
const SAVED: &str = "compare.models.v1";
const MOST: usize = 4;
const TICK: Duration = Duration::from_millis(500);
/// A read that never came back.
const LOST: Duration = Duration::from_secs(15);
const COLUMN: f32 = 270.0;

static SPACE: Slot<Space> = Slot::new();
static WATCH: Slot<Watch> = Slot::new();

#[derive(Default)]
struct Space {
    /// The models picked over each prompt, as `provider/model#variant`.
    picks: HashMap<String, Vec<String>>,
    /// The comparison of each conversation shown so far.
    rounds: HashMap<String, Round>,
    /// The conversations whose answers show in their place.
    open: HashSet<String>,
    sending: bool,
}

/// When the comparison of the conversation on screen was read. Never redraws anything.
#[derive(Default)]
struct Watch {
    shown: RefCell<String>,
    at: Cell<Option<Instant>>,
    reading: Cell<bool>,
}

#[derive(Clone, PartialEq)]
struct Round {
    text: String,
    rivals: Vec<Rival>,
}

#[derive(Clone, PartialEq)]
struct Rival {
    session: String,
    model: ModelRef,
    running: bool,
    text: String,
    doing: Option<String>,
    error: Option<String>,
    stopped: bool,
    cost: f64,
    started: i64,
    ended: Option<i64>,
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&SPACE);
    b.register_slot(&WATCH);
    b.schedule(crate::tick::stage::REACT_SHELL, "arc.compare", |s, _, tx| watch(s, tx));
}

impl Round {
    fn read(reply: &Value) -> Option<Round> {
        let found = reply.get("data").filter(|found| found.is_object())?;
        Some(Round {
            text: found["text"].as_str()?.to_owned(),
            rivals: found["rivals"].as_array()?.iter().filter_map(Rival::read).collect(),
        })
    }

    fn running(&self) -> bool {
        self.rivals.iter().any(|rival| rival.running)
    }
}

impl Rival {
    fn read(rival: &Value) -> Option<Rival> {
        let text = |value: &Value| value.as_str().filter(|text| !text.is_empty()).map(str::to_owned);
        let model = &rival["model"];
        Some(Rival {
            session: text(&rival["session"])?,
            model: ModelRef {
                id: text(&model["id"])?,
                provider: text(&model["providerID"])?,
                variant: text(&model["variant"]).unwrap_or_default(),
            },
            running: rival["running"] == true,
            text: text(&rival["text"]).unwrap_or_default(),
            doing: doing(&rival["doing"]),
            error: text(&rival["error"]),
            stopped: rival["stopped"] == true,
            cost: rival["cost"].as_f64().unwrap_or_default(),
            started: rival["started"].as_i64().unwrap_or_default(),
            ended: rival["ended"].as_i64(),
        })
    }
}

fn doing(call: &Value) -> Option<String> {
    let name = call["name"].as_str()?;
    let given = ["path", "filePath", "pattern", "query", "url"].into_iter();
    let given = given.filter_map(|key| call["input"][key].as_str()).find(|text| !text.is_empty());
    let verb = match name {
        "read" => tr("Reads", "Lit"),
        "grep" | "glob" | "search" => tr("Looks for", "Cherche"),
        _ => name,
    };
    Some(given.map_or_else(|| verb.to_owned(), |given| format!("{verb} {given}")))
}

/// Whether this window can compare: only ArcCode's own service knows how.
pub(crate) fn offered(s: &App) -> bool {
    enabled() && s.live() && s.persists() && projects::local(s)
}

pub(crate) fn menu_title() -> &'static str {
    tr("Compare models", "Comparer des modèles")
}

fn picks(s: &App) -> Option<&Vec<String>> {
    let key = crate::restore::draft_key_ref(&s.route)?;
    s.kernel.slots.get(&SPACE).picks.get(key)
}

/// Whether the prompt on screen goes to several models.
pub(crate) fn active(s: &App) -> bool {
    picks(s).is_some()
}

/// Changes with everything the composer shows of a comparison.
pub(crate) fn stamp(s: &App) -> u64 {
    s.kernel.slots.version(&SPACE)
}

fn set_picks(s: &mut App, models: Option<Vec<String>>, tx: &mut Tx) {
    let Some(key) = crate::restore::draft_key(&s.route) else { return };
    if let Some(models) = models.as_ref().filter(|models| models.len() > 1) {
        storage::set_json("arc.live", SAVED, &json!(models));
    }
    let picks = &mut s.kernel.slots.get_mut(&SPACE).picks;
    match models {
        Some(models) => drop(picks.insert(key, models)),
        None => drop(picks.remove(&key)),
    }
    tx.follow_edge();
}

fn parse(name: &str) -> Option<ModelRef> {
    let (provider, rest) = name.split_once('/')?;
    let (id, variant) = rest.split_once('#').unwrap_or((rest, ""));
    Some(ModelRef { id: id.to_owned(), provider: provider.to_owned(), variant: variant.to_owned() })
}

fn named(model: &ModelRef) -> String {
    let name = format!("{}/{}", model.provider, model.id);
    if opencode_kit::model::is_default_effort(&model.variant) { name } else { format!("{name}#{}", model.variant) }
}

/// Starts from the models compared last time, or from the one of the conversation.
pub(crate) fn begin(s: &mut App, tx: &mut Tx) {
    let saved = storage::text("arc.live", SAVED).and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok());
    let known = |name: &String| parse(name).is_some_and(|model| s.composer_ext.pickers.is_model_available(&model));
    let mut models: Vec<String> = saved.unwrap_or_default().into_iter().filter(known).take(MOST).collect();
    if models.len() < 2 {
        let current = s.selection().model;
        models = if current.id.is_empty() { Vec::new() } else { vec![named(&current)] };
    }
    set_picks(s, Some(models), tx);
    s.composer.focused = true;
}

fn model_label(s: &App, model: &ModelRef) -> (String, String) {
    let pickers = &s.composer_ext.pickers;
    let maker = opencode_pickers::presets::view::composer_provider(pickers, model);
    (pickers.model_name(model), maker.unwrap_or(&model.provider).to_owned())
}

/// The models to ask, over the prompt.
pub(crate) fn chips(s: &App, p: &Pal) -> Option<El> {
    let models = picks(s)?;
    let remove = tr("Remove", "Retirer");
    let cross = |key: String, name: String| {
        el().key(key)
            .role("button")
            .label(name.clone())
            .help(name)
            .size(18.0, 18.0)
            .radius(4.0)
            .center()
            .focus_default(p)
            .hover(p.hover)
            .press(p.pressed)
            .child(icon(&ic::XMARK_SMALL, 16.0).color(p.icon_muted))
    };
    let chips = models.iter().enumerate().filter_map(|(index, name)| Some((index, parse(name)?))).map(|(index, model)| {
        let (name, maker) = model_label(s, &model);
        row()
            .key(format!("compare-{}", named(&model)))
            .h(26.0)
            .pl(9.0)
            .pr(4.0)
            .gap(6.0)
            .center_y()
            .radius(7.0)
            .fill(p.layer2)
            .child(text(name.clone()).font(UI_MED).color(p.text).nowrap())
            .child(text(maker).font(UI).color(p.muted).nowrap())
            .child(cross(format!("compare-remove-{index}"), format!("{remove} {name}")).on_press(
                move |s: &mut App, tx: &mut Tx| {
                    let mut models = picks(s).cloned().unwrap_or_default();
                    if index < models.len() {
                        models.remove(index);
                    }
                    set_picks(s, Some(models), tx);
                },
            ))
    });
    let add = (models.len() < MOST).then(|| {
        let name = tr("Add a model", "Ajouter un modèle");
        button(p, "compare-add", name)
            .h(26.0)
            .px(7.0)
            .gap(4.0)
            .child(icon(&ic::PLUS_SMALL, 16.0).color(p.icon_muted))
            .child(text(if models.is_empty() { name } else { t!("ui.common.add") }).font(UI).color(p.muted))
            .menu_button("compare-add", |s: &mut App, tx: &mut Tx| {
                let menu = models_menu(s);
                popup::open_drawn(s, menu, "compare-add".to_owned(), tx, |s, choice, tx| {
                    let Some(key) = choice else { return };
                    let effort = s.model_effort(key).unwrap_or_default();
                    let models = &s.composer_ext.pickers.catalog.models;
                    let Some(model) = models.find_first_key(key) else { return };
                    let model =
                        ModelRef { id: model.id().to_owned(), provider: model.provider().to_owned(), variant: effort };
                    let mut models = picks(s).cloned().unwrap_or_default();
                    models.push(named(&model));
                    set_picks(s, Some(models), tx);
                });
            })
    });
    let stop = tr("Ask one model", "Interroger un seul modèle");
    Some(
        col()
            .key("compare-models")
            .w_full()
            .child(
                row()
                    .w_full()
                    .px(12.0)
                    .pt(12.0)
                    .pb(10.0)
                    .gap(6.0)
                    .center_y()
                    .child(row().grow(1.0).shrink().min_w(0.0).gap(6.0).flex_wrap().center_y().children(chips).children(add))
                    .child(
                        cross("compare-stop".into(), stop.into())
                            .on_press(|s: &mut App, tx: &mut Tx| set_picks(s, None, tx)),
                    ),
            )
            .child(rune::hairline(p.border_muted)),
    )
}

/// One submenu per provider, without the models already there.
fn models_menu(s: &App) -> Menu {
    let pickers = &s.composer_ext.pickers;
    let taken: Vec<ModelRef> = picks(s).into_iter().flatten().filter_map(|name| parse(name)).collect();
    let mut makers: Vec<(&str, String, Menu)> = Vec::new();
    for model in pickers.catalog.models.iter() {
        if model.is_speed()
            || !pickers.visible(model)
            || taken.iter().any(|own| own.id == model.id() && own.provider == model.provider())
        {
            continue;
        }
        let place = makers.iter().position(|(provider, ..)| *provider == model.provider()).unwrap_or_else(|| {
            let own = ModelRef { id: model.id().to_owned(), provider: model.provider().to_owned(), ..ModelRef::default() };
            let name = model_label(s, &own).1;
            makers.push((model.provider(), name.clone(), Menu::new(name).rows_before_scroll(12.5)));
            makers.len() - 1
        });
        let (.., menu) = &mut makers[place];
        *menu = std::mem::replace(menu, Menu::new("")).item(Item::new(model.key.to_string(), model.name.to_string()));
    }
    let menu = Menu::new(tr("Models", "Modèles"));
    makers.into_iter().fold(menu, |menu, (provider, name, own)| menu.submenu(format!("maker:{provider}"), name, own))
}

/// In place of Send. Stop stays while the conversation works.
pub(crate) fn submit(s: &App, p: &Pal) -> Option<El> {
    let count = picks(s)?.len();
    let idle = !matches!(&*s.route, Route::Session { id, .. } if s.busy(id));
    if !idle || s.kernel.slots.get(&crate::add_menu::ADD_MENU).shell() {
        return None;
    }
    let sending = s.kernel.slots.get(&SPACE).sending;
    let label = match (sending, count) {
        (true, _) => tr("Sending…", "Envoi…").to_owned(),
        (_, 0 | 1) => tr("Compare", "Comparer").to_owned(),
        _ => format!("{} {count} {}", tr("Compare", "Comparer"), tr("models", "modèles")),
    };
    let live = count > 1 && !sending;
    let face = row().key("submit").role("button").label(label.clone()).h(28.0).px(12.0).radius(6.0).center();
    let face = widgets::submit_surface(face, p, live)
        .child(text(label).font(UI_MED).nowrap().color(widgets::submit_ink(p, p.bg_base, live)));
    Some(if live { face.on_press(|s: &mut App, tx: &mut Tx| s.send(tx)) } else { face.disabled(true) })
}

/// Asks the picked models. The prompt stays in the composer until the service took it.
pub(crate) fn ask(s: &mut App, prompt: Prompt, tx: &mut Tx) {
    let models = picks(s).cloned().unwrap_or_default();
    let title = tr("Comparison not started", "Comparaison non lancée");
    if s.kernel.slots.get(&SPACE).sending {
        return;
    }
    if models.len() < 2 {
        let words = tr("Choose at least two models.", "Choisissez au moins deux modèles.");
        return crate::status_toast::fail(s, title, words);
    }
    let Some(key) = crate::restore::draft_key(&s.route) else { return };
    let (sid, place) = match &*s.route {
        Route::Session { id, .. } if s.busy(id) => {
            let words = tr("Wait for the end of the current work.", "Attendez la fin du travail en cours.");
            return crate::status_toast::fail(s, title, words);
        }
        Route::Session { id, .. } => (id.clone(), None),
        Route::Draft(_) => (opencode_kit::client::session_id(), Some(s.start_place())),
        _ => return,
    };
    if place.is_some() && !access::promote(s, &sid) {
        return;
    }
    s.kernel.slots.get_mut(&SPACE).sending = true;
    let typed = s.composer.text.clone();
    s.job_async(move |server| async move {
        let asked = post(&server, &sid, place, &prompt, &models).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            s.kernel.slots.get_mut(&SPACE).sending = false;
            match asked {
                Ok((made, round)) => landed(s, &key, &typed, sid, made, round, tx),
                Err(error) => {
                    let why = crate::errors::said(s, "", &error);
                    crate::status_toast::fail(s, title, why);
                    tx.instant();
                }
            }
        }) as crate::jobs::Apply
    });
    tx.instant();
}

type Asked = (Option<SessionInfo>, Option<Round>);

async fn post(
    server: &Server,
    sid: &str,
    place: Option<opencode_runtime::machines::new_session::Place>,
    prompt: &Prompt,
    models: &[String],
) -> Result<Asked, WireError> {
    use opencode_runtime::machines::new_session::Place;
    let directory = match place {
        Some(Place::New { project, from, branch }) => Some(server.create_worktree(&project, &from, branch.as_deref()).await?),
        Some(Place::Existing(directory)) => Some(directory),
        None => None,
    };
    let made = match &directory {
        Some(directory) => {
            Some(server.create_session_as(sid, directory, prompt.agent.as_deref(), prompt.model.as_ref()).await?)
        }
        None => None,
    };
    let body = match server.prepare(sid, prompt).await {
        Prepared::Prompt(body) | Prepared::Command(body) => body,
    };
    let mut body: Value = serde_json::from_slice(&body).map_err(|error| WireError::from(error.to_string().as_str()))?;
    let mut wish = json!({ "models": models });
    for name in ["text", "files", "skills", "metadata"] {
        if !body[name].is_null() {
            wish[name] = body[name].take();
        }
    }
    let reply = server.write("POST", &route(sid), Some(wish)).await;
    match reply {
        Ok(reply) => {
            if made.is_some() {
                let words: String = prompt.display_text.as_ref().unwrap_or(&prompt.text).chars().take(60).collect();
                let title = words.lines().next().unwrap_or_default().trim();
                if !title.is_empty() {
                    // Without it the list shows the usual name of a new conversation.
                    server.rename_session(sid, title).await.ok();
                }
            }
            Ok((made, Round::read(&reply)))
        }
        Err(error) => {
            if made.is_some() {
                // Nothing was said in it.
                server.delete_session(sid).await.ok();
            }
            Err(error)
        }
    }
}

fn route(sid: &str) -> String {
    format!("/api/experimental/session/{sid}/compare")
}

fn landed(
    s: &mut App,
    key: &str,
    typed: &str,
    sid: String,
    made: Option<SessionInfo>,
    round: Option<Round>,
    tx: &mut Tx,
) {
    let space = s.kernel.slots.get_mut(&SPACE);
    space.picks.remove(key);
    if let Some(round) = round {
        space.rounds.insert(sid.clone(), round);
        space.open.insert(sid.clone());
    }
    let here = crate::restore::draft_key_ref(&s.route) == Some(key);
    // What the user changed meanwhile is a new prompt.
    if here && s.composer.text == typed {
        s.composer_ext.attach.files.clear();
        s.composer_ext.attach.paths.clear();
        s.composer_ext.attach.context.clear();
        s.kernel.slots.get_mut(&crate::quote::QUOTE).take();
        s.clear_line_comments(&sid);
        s.composer.clear();
        s.cancel_pending_draft_blobs(key);
        crate::plugin_host::services::composer_state::on_composer_edit(s);
    }
    if let Some(info) = made {
        if s.session(&sid).is_none() {
            s.sessions.insert(0, info);
        }
        if here {
            let directory = s.session(&sid).map(|own| own.directory.to_string()).unwrap_or_default();
            s.promote_draft(&sid, &directory, tx);
            s.cancel_pending_draft_blobs(&sid);
            s.open(&sid, tx);
        }
    }
    tx.instant();
}

/// Reads the comparison of the conversation on screen, twice a second while a model answers.
fn watch(s: &mut App, tx: &mut Tx) -> bool {
    let Route::Session { id, .. } = rune::Tracked::untracked(&s.route) else {
        return false;
    };
    if s.window.is_settings() || !offered(s) {
        return false;
    }
    let watch = s.kernel.slots.untracked(&WATCH);
    let now = Instant::now();
    if *watch.shown.borrow() != *id {
        watch.shown.replace(id.clone());
        watch.at.set(None);
        watch.reading.set(false);
    }
    if let Some(at) = watch.at.get() {
        let running = s.kernel.slots.untracked(&SPACE).rounds.get(id).is_some_and(Round::running);
        let every = if watch.reading.get() { LOST } else { TICK };
        if !running && !watch.reading.get() {
            return false;
        }
        if at + every > now {
            tx.wake_after(at + every - now);
            return false;
        }
    }
    watch.at.set(Some(now));
    watch.reading.set(true);
    let id = id.clone();
    s.job_async(move |server| async move {
        let reply = server.get_within(&route(&id), LOST).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            let watch = s.kernel.slots.untracked(&WATCH);
            if *watch.shown.borrow() == id {
                watch.reading.set(false);
            }
            // An older service has no comparison. The next one read says more than a warning here.
            let Ok(reply) = reply else { return };
            let round = Round::read(&reply);
            let known = s.kernel.slots.untracked(&SPACE).rounds.get(&id);
            // While one runs, its time goes on.
            if known == round.as_ref() && !round.as_ref().is_some_and(Round::running) {
                return;
            }
            let space = s.kernel.slots.get_mut(&SPACE);
            match round {
                Some(round) => drop(space.rounds.insert(id, round)),
                None => {
                    space.rounds.remove(&id);
                    space.open.remove(&id);
                }
            }
            tx.instant();
        }) as crate::jobs::Apply
    });
    false
}

fn round<'a>(s: &'a App, sid: &str) -> Option<&'a Round> {
    s.kernel.slots.get(&SPACE).rounds.get(sid)
}

fn show(s: &mut App, sid: &str, on: bool, tx: &mut Tx) {
    let open = &mut s.kernel.slots.get_mut(&SPACE).open;
    if on {
        open.insert(sid.to_owned());
    } else {
        open.remove(sid);
    }
    tx.instant();
}

#[derive(Clone)]
enum Choice {
    Keep(String),
    Stop(String),
    Forget,
}

fn choose(s: &mut App, sid: String, choice: Choice, tx: &mut Tx) {
    s.job_async(move |server| async move {
        let done = match &choice {
            Choice::Keep(rival) => {
                server.write("POST", &format!("{}/keep", route(&sid)), Some(json!({ "session": rival }))).await.map(drop)
            }
            Choice::Stop(rival) => server.interrupt(rival).await,
            Choice::Forget => server.write("DELETE", &route(&sid), None).await.map(drop),
        };
        Box::new(move |s: &mut App, tx: &mut Tx| {
            match done {
                Ok(()) if matches!(choice, Choice::Stop(_)) => {}
                Ok(()) => {
                    let space = s.kernel.slots.get_mut(&SPACE);
                    space.rounds.remove(&sid);
                    space.open.remove(&sid);
                }
                Err(error) => {
                    let why = crate::errors::said(s, "", &error);
                    crate::status_toast::fail(s, t!("common.requestFailed"), why);
                }
            }
            tx.instant();
        }) as crate::jobs::Apply
    });
    tx.instant();
}

/// Changes with what [`tray`] shows for `session`; `None` while it has no comparison.
pub(crate) fn dock_stamp(s: &App, session: &str) -> Option<u64> {
    round(s, session).map(|_| stamp(s))
}

/// Over the composer, while the answers are put away.
pub(crate) fn tray(s: &App, p: &Pal, session: &str) -> Option<El> {
    let round = round(s, session)?;
    let count = round.rivals.len();
    let title = tr("Comparison", "Comparaison");
    let state = if round.running() {
        tr("models are answering", "modèles répondent")
    } else {
        tr("answers to read", "réponses à lire")
    };
    let label = format!("{title}  {count} {state}");
    let action = |key: &str, name: &str, contrast: bool| {
        crate::go_limit::small_button(p, key.to_owned(), name.to_owned(), contrast)
    };
    let (forget, view) = (session.to_owned(), session.to_owned());
    Some(
        row()
            .key("arc-compare")
            .role("status")
            .label(label.clone())
            .w_full()
            .max_w(opencode_ui::style::dock_w())
            .mb(-12.0)
            .pl(12.0)
            .pr(6.0)
            .pt(6.0)
            .pb(18.0)
            .gap(10.0)
            .radius(10.0)
            .fill(p.bg_base)
            .box_shadow(Pal::ring_in(p.border))
            .center_y()
            .child(
                text(label)
                    .font(UI)
                    .color(p.muted)
                    .spans(vec![rune::Span::new(0, title.len()).weight(530.0).color(p.text)])
                    .truncate_fade()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(
                action("arc-compare-forget", tr("Discard", "Abandonner"), false)
                    .on_press(move |s: &mut App, tx: &mut Tx| choose(s, forget.clone(), Choice::Forget, tx)),
            )
            .child(
                action("arc-compare-view", tr("Show", "Afficher"), true)
                    .on_press(move |s: &mut App, tx: &mut Tx| show(s, &view, true, tx)),
            ),
    )
}

fn seconds(ms: i64) -> String {
    let total = (ms / 1000).max(1);
    if total < 60 { format!("{total} s") } else { format!("{} min {} s", total / 60, total % 60) }
}

/// The answers side by side, in the place of the conversation they are about.
pub(crate) fn page(s: &App, p: &Pal, session: &str) -> Option<El> {
    let round = round(s, session).filter(|_| s.kernel.slots.get(&SPACE).open.contains(session))?;
    let kit = &opencode_ui::palette::kit(p);
    let close = session.to_owned();
    // Too narrow for all of them: they go one under the other.
    let side = round.rivals.len() as f32 * COLUMN;
    let stacked = rune::memo::layout_with("compare-page", move |r| r[2] < side).unwrap_or(false);
    let heading = row()
        .w_full()
        .gap(16.0)
        .center_y()
        .child(
            text(round.text.clone())
                .key("compare-question")
                .font(TextStyle::new(15.0, 600.0).lh(22.0))
                .color(p.text)
                .max_lines(2)
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            widgets::button(t!("common.close"), ButtonVariant::Ghost)
                .on_press(move |s: &mut App, tx: &mut Tx| show(s, &close, false, tx))
                .build(kit)
                .key("compare-close"),
        );
    let columns = round.rivals.iter().map(|rival| {
        let card = column(s, p, session, rival);
        if stacked { card.w_full().h(360.0) } else { card.grow(1.0).shrink().min_w(0.0).h_full() }
    });
    let columns = if stacked {
        let list = col().w_full().gap(12.0).children(columns);
        opencode_ui::scroller::scroller("compare-list").build::<App>(p, col().w_full().grow(1.0).shrink().min_h(0.0), list)
    } else {
        row().w_full().grow(1.0).shrink().min_h(0.0).gap(12.0).children(columns)
    };
    Some(
        col()
            .key("compare-page")
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .w_full()
            .px(20.0)
            .pt(session_view::style::HEADER_H + 6.0)
            .pb(20.0)
            .gap(14.0)
            .child(heading)
            .child(columns),
    )
}

fn column(s: &App, p: &Pal, session: &str, rival: &Rival) -> El {
    let kit = &opencode_ui::palette::kit(p);
    let key = |part: &str| format!("compare-{part}-{}", rival.session);
    let (name, maker) = model_label(s, &rival.model);
    let effort = Some(&rival.model.variant).filter(|own| !opencode_kit::model::is_default_effort(own));
    let about = effort.map_or(maker.clone(), |own| format!("{maker} / {}", opencode_kit::model::effort_label(own)));
    let heading = row()
        .w_full()
        .h(42.0)
        .px(14.0)
        .gap(8.0)
        .center_y()
        .child(text(name.clone()).font(UI_MED).color(p.text).nowrap())
        .child(text(about).font(UI).color(p.muted).truncate_fade().grow(1.0).shrink().min_w(0.0))
        .children(rival.running.then(|| opencode_ui::style::activity_ring_sized(p, 14.0)));
    let note = |words: String, ink| text(words).font(UI).color(ink).w_full().wrap();
    let failed = rival.error.clone().filter(|_| !rival.running);
    let answer = (!rival.text.is_empty()).then(|| {
        let style = session_view::style::markdown_style(p, p.text, 640.0);
        session_view::style::markdown_plugin::<App>(p, &rival.text, rival.running, style, &[], true, false, None)
    });
    let status = match (&failed, rival.running) {
        (Some(why), _) => Some(note(why.clone(), p.danger)),
        (None, true) => {
            let idle = || tr("Working…", "Travaille…").to_owned();
            (rival.text.is_empty() || rival.doing.is_some())
                .then(|| note(rival.doing.clone().unwrap_or_else(idle), p.muted))
        }
        (None, false) => (rival.stopped || answer.is_none()).then(|| note(tr("Stopped", "Arrêté").to_owned(), p.muted)),
    };
    let body = col().w_full().px(14.0).py(14.0).gap(10.0).children(answer).children(status);
    let end = if rival.running { crate::wall_ms() } else { rival.ended.unwrap_or(rival.started) };
    let mut spent = seconds(end - rival.started);
    // What it cost rounds to nothing under a cent.
    if rival.cost >= 0.005 {
        spent = format!("{spent} · {}", opencode_i18n::usd(rival.cost, 2));
    }
    let (owner, own) = (session.to_owned(), rival.session.clone());
    let press = move |choice: fn(String) -> Choice| {
        move |s: &mut App, tx: &mut Tx| choose(s, owner.clone(), choice(own.clone()), tx)
    };
    let action = if rival.running {
        let stop = widgets::button(tr("Stop", "Arrêter"), ButtonVariant::Neutral);
        Some(stop.on_press(press(Choice::Stop)).build(kit).key(key("stop")))
    } else {
        (!rival.text.is_empty()).then(|| {
            let keep = widgets::button(tr("Keep", "Garder"), ButtonVariant::Contrast);
            keep.on_press(press(Choice::Keep)).build(kit).key(key("keep"))
        })
    };
    col()
        .key(key("card"))
        .role("group")
        .label(name)
        .radius(10.0)
        .fill(p.layer1)
        .box_shadow(Pal::ring_in(p.border))
        .child(heading)
        .child(rune::hairline(p.border_muted))
        .child(opencode_ui::scroller::scroller(key("scroll")).build::<App>(p, col().w_full().grow(1.0).shrink().min_h(0.0), body))
        .child(rune::hairline(p.border_muted))
        .child(
            row()
                .w_full()
                .h(48.0)
                .px(14.0)
                .center_y()
                .child(text(spent).font(UI).color(p.muted))
                .child(spacer())
                .children(action),
        )
}
