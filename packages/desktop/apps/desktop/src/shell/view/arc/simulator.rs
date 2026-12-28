//! The iPhone simulator of the project, live beside the conversation. The user touches it, and sees
//! where the agent does. PhoneSimulator runs it and shares it with the agents: see `phone_simulator`.
use super::*;
use opencode_feature_panels::{PanelLauncherDesc, PanelRegistration, PanelSessionCtx, PanelTabDesc, PanelViewCtx, SessionPane};
use opencode_kernel::{KernelBuilder, Slot};
use opencode_kit::model::Attachment;
use phone_simulator::{Command, Input, Link, Phone, State};
use rune_kit::ScrollBar as _;
use rune::{Drag, Key, KeyEvent, Phase, Pixels, SurfaceFit, WheelEvent};
use serde_json::Value;
use std::cell::RefCell;
use std::path::PathBuf;

pub(crate) const PLUGIN: &str = "arc-simulator";
/// A conversation has one.
const TAB: &str = "open";
const KEY: &str = "arc-simulator:open";
/// After Browser (15) and Terminal (20).
const ORDER: i32 = 22;
const WIDTH: f32 = 380.0;
const HEAD: f32 = 40.0;
const BEZEL: f32 = 7.0;
const FINGER: f32 = 26.0;
/// PhoneSimulator names the simulators it made so.
const MADE: &str = "PhoneSimulator · ";
/// Tools whose words can speak of the simulator without using it.
const OTHERS: [&str; 10] = ["read", "edit", "write", "patch", "apply_patch", "grep", "glob", "subagent", "question", "todowrite"];

static ICON: Icon = Icon {
    name: "arc-phone",
    view: 16.0,
    body: r#"<rect x="4" y="1.5" width="8" height="13" rx="2" fill="none" stroke="currentColor" stroke-width="1.25"/><path d="M7 12.25h2" fill="none" stroke="currentColor" stroke-linecap="round" stroke-width="1.25"/>"#,
};

/// The screens of one window, let go when their tab or the window closes.
#[derive(Default)]
pub(crate) struct Screens {
    open: Vec<Screen>,
    /// Calls under way, until they end.
    calls: RefCell<Vec<Call>>,
    /// Where the agent of a conversation works on the phone, when it is not the conversation's folder.
    folders: Vec<(String, PathBuf)>,
    /// Conversations whose panel opened by itself: closed by the user, it stays closed.
    offered: Vec<String>,
}

struct Call {
    id: String,
    tool: String,
    folder: Option<PathBuf>,
}

struct Screen {
    session: String,
    link: Link,
    image: Pixels,
}

static SCREENS: Slot<Screens> = Slot::new();

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&SCREENS);
    b.schedule(crate::tick::stage::REACT_SHELL, "arc.simulator", |s, _, _| keep(s));
}

pub(crate) fn registration() -> PanelRegistration {
    PanelRegistration::new(PLUGIN, ORDER, SessionPane::Side, true).with_default_width(WIDTH)
}

pub(crate) fn version(s: &App) -> u64 {
    s.kernel.slots.version(&SCREENS)
}

fn title() -> &'static str {
    tr("iPhone simulator", "Simulateur iPhone")
}

pub(crate) fn launchers(ctx: &PanelSessionCtx<'_>) -> Vec<PanelLauncherDesc> {
    if !enabled() || phone_simulator::found().is_none() {
        return Vec::new();
    }
    let about = tr("See and touch the app of the project", "Voir et toucher l’app du projet");
    let own = PanelLauncherDesc::new(TAB, title(), &ICON, ORDER);
    vec![own.description(Some(about.to_owned())).opened(!ctx.open_ids.is_empty())]
}

pub(crate) fn list(ctx: &PanelSessionCtx<'_>) -> Vec<PanelTabDesc> {
    let own = ctx.open_ids.iter().take(1);
    own.map(|id| PanelTabDesc::new(id.clone(), title()).icon(&ICON).transient()).collect()
}

pub(crate) fn closed(s: &mut App, session: &str) {
    let root = s.panel_root(session).to_owned();
    s.kernel.slots.get_mut(&SCREENS).open.retain(|own| own.session != root);
}

/// Opens the screen of a tab shown for the first time, and rests those out of sight.
fn keep(s: &mut App) -> bool {
    let shown = active(s).filter(|_| s.side_tab_visible(KEY)).map(|id| s.panel_root(id).to_owned());
    let Screens { open, folders, .. } = s.kernel.slots.untracked(&SCREENS);
    for own in open {
        own.link.watch(shown.as_ref() == Some(&own.session));
    }
    let Some(id) = shown.filter(|id| open.iter().all(|own| own.session != *id)) else { return false };
    let folder = folders.iter().find(|(own, _)| *own == id).map(|(_, folder)| folder.clone());
    let Some(folder) = folder.or_else(|| s.session_untracked(&id).map(|own| PathBuf::from(&own.directory))) else { return false };
    let image = Pixels::new();
    let (tell, tell_size, drawn) = (s.deliverer(), s.deliverer(), image.clone());
    let touch = || -> crate::jobs::Apply {
        Box::new(|s: &mut App, tx: &mut Tx| {
            s.kernel.slots.get_mut(&SCREENS);
            tx.instant();
        })
    };
    let link = phone_simulator::open(
        folder,
        move || tell(touch()),
        move |frame| {
            let before = drawn.size();
            drawn.set(frame.width, frame.height, frame.pixels);
            // The image shows by itself; its place only changes with its shape.
            if before != drawn.size() {
                tell_size(touch());
            }
        },
    );
    match link {
        Ok(link) => s.kernel.slots.get_mut(&SCREENS).open.push(Screen { session: id, link, image }),
        Err(why) => crate::status_toast::fail(s, tr("The simulator did not open", "Le simulateur ne s’est pas ouvert"), why.to_string()),
    }
    true
}

/// Shows the panel once the agent of a conversation has a simulator running.
pub(crate) fn on_event(s: &mut App, ty: &str, session: &str, data: &Value) {
    let id = data["id"].as_str().unwrap_or_default();
    let mut calls = s.kernel.slots.untracked(&SCREENS).calls.borrow_mut();
    match ty {
        "session.tool.input.started" => {
            calls.push(Call { id: id.to_owned(), tool: data["name"].as_str().unwrap_or_default().to_owned(), folder: None });
            let extra = calls.len().saturating_sub(64);
            calls.drain(..extra);
        }
        // Its whole input: `called` only keeps what a conversation shows.
        "session.tool.input.ended" => {
            let Some(at) = calls.iter().position(|own| own.id == id) else { return };
            let tool = calls[at].tool.as_str();
            let words = data["text"].as_str().unwrap_or_default();
            let used = tool.starts_with("sim_") || tool.contains("phonesimulator") || words.contains("phonesimulator");
            if used && !OTHERS.contains(&tool) {
                calls[at].folder = serde_json::from_str(words).ok().as_ref().and_then(working_folder);
            } else {
                calls.swap_remove(at);
            }
        }
        "session.tool.success" | "session.tool.failed" => {
            let Some(at) = calls.iter().position(|own| own.id == id) else { return };
            let call = calls.swap_remove(at);
            drop(calls);
            if ty == "session.tool.success" {
                offer(s, session, call.folder);
            }
        }
        _ => {}
    }
}

/// The folder a call names for itself: an app often has its own inside the project.
fn working_folder(input: &Value) -> Option<PathBuf> {
    let own = ["working_dir", "workdir"].iter().find_map(|key| input[*key].as_str()).map(PathBuf::from);
    own.filter(|own| own.is_absolute() && own.is_dir()).or_else(|| match input {
        Value::Array(all) => all.iter().find_map(working_folder),
        Value::Object(all) => all.values().find_map(working_folder),
        _ => None,
    })
}

fn active(s: &App) -> Option<&str> {
    match &*s.route {
        Route::Session { id, .. } => Some(id),
        _ => None,
    }
}

fn offer(s: &mut App, session: &str, folder: Option<PathBuf>) {
    let root = s.root_of(session).to_owned();
    if !enabled() || active(s) != Some(root.as_str()) || phone_simulator::found().is_none() {
        return;
    }
    let screens = s.kernel.slots.untracked(&SCREENS);
    let open = screens.open.iter().find(|own| own.session == root).map(|own| own.link.state());
    if matches!(open, Some(State::On { .. })) || (open.is_none() && screens.offered.contains(&root)) {
        return;
    }
    let Some(folder) = folder.or_else(|| s.session_untracked(session).map(|own| PathBuf::from(&own.directory))) else { return };
    let deliver = s.deliverer();
    let look = move || {
        if phone_simulator::showing(&folder).is_none() {
            return;
        }
        deliver(Box::new(move |s: &mut App, tx: &mut Tx| {
            if active(s) != Some(root.as_str()) {
                return;
            }
            let screens = s.kernel.slots.get_mut(&SCREENS);
            // One that shows nothing yet follows the agent.
            screens.open.retain(|own| own.session != root || matches!(own.link.state(), State::On { .. }));
            screens.folders.retain(|(own, _)| *own != root);
            screens.folders.push((root.clone(), folder));
            if !screens.offered.contains(&root) {
                screens.offered.push(root.clone());
            }
            s.show_side_tab(&root, KEY, Some(SessionPane::Side));
            tx.follow_edge();
        }));
    };
    if let Err(why) = std::thread::Builder::new().name("simulator-look".into()).spawn(look) {
        eprintln!("ArcCode: {why}");
    }
}

fn with(s: &App, id: &str, run: impl FnOnce(&Screen)) {
    if let Some(own) = s.kernel.slots.untracked(&SCREENS).open.iter().find(|own| own.session == id) {
        run(own);
    }
}

fn called(phone: &Phone) -> String {
    phone.name.strip_prefix(MADE).unwrap_or(&phone.name).to_owned()
}

pub(crate) fn render(s: &App, p: &Pal, ctx: &PanelViewCtx<'_>) -> El {
    let id = s.panel_root(ctx.session_id);
    let screen = s.kernel.slots.get(&SCREENS).open.iter().find(|own| own.session == id);
    let state = screen.map_or(State::Opening, |own| own.link.state());
    let pane = col().key("arc-simulator").w_full().h_full();
    let waits = |words: String| {
        let line = row().role("status").label(words.clone()).gap(8.0).center_y();
        middle().child(line.child(opencode_ui::style::activity_ring(p)).child(text(words).font(UI).color(p.muted)))
    };
    match (&state, screen) {
        (State::On { phone, ready: true }, Some(own)) if own.image.size().0 > 0 => pane.child(head(p, id, phone, true)).child(live(p, own, ctx.pane_size)),
        (State::On { phone, .. }, _) => pane.child(head(p, id, phone, false)).child(waits(format!("{} {}…", tr("Starting", "Démarrage de"), called(phone)))),
        (State::Choosing(phones), _) => pane.child(choices(p, id, phones)),
        (State::Off(phone), _) => pane.child(head(p, id, phone, false)).child(
            middle()
                .child(text(tr("The simulator is off", "Le simulateur est éteint")).font(UI).color(p.muted))
                .child(ask(p, id, "arc-simulator-on", tr("Turn on", "Allumer"), true, || Command::Again)),
        ),
        (State::Failed(why), _) => pane.child(
            middle()
                .px(24.0)
                .child(text(tr("The simulator is not available", "Le simulateur n’est pas disponible")).font(UI_MED).color(p.text))
                .child(text(why.clone()).font(UI_SMALL).color(p.muted).wrap())
                .child(
                    row()
                        .gap(6.0)
                        .child(ask(p, id, "arc-simulator-again", tr("Try again", "Réessayer"), true, || Command::Again))
                        .child(ask(p, id, "arc-simulator-other", tr("Choose another", "En choisir un autre"), false, || Command::Others)),
                ),
        ),
        _ => pane.child(waits(tr("Looking for the simulator…", "Recherche du simulateur…").to_owned())),
    }
}

fn middle() -> El {
    col().key("arc-simulator-body").w_full().grow(1.0).min_h(0.0).gap(12.0).center()
}

fn ask(p: &Pal, id: &str, key: &str, name: &str, strong: bool, command: impl Fn() -> Command + 'static) -> El {
    let id = id.to_owned();
    crate::go_limit::small_button(p, key.to_owned(), name.to_owned(), strong).on_press(move |s: &mut App, _: &mut Tx| with(s, &id, |own| own.link.ask(command())))
}

fn head(p: &Pal, id: &str, phone: &Phone, on: bool) -> El {
    let own = row().key("arc-simulator-head").w_full().h(HEAD).pl(12.0).pr(8.0).gap(2.0).center_y();
    let name = called(phone);
    let words = format!("{name}  {}", phone.system);
    let other = id.to_owned();
    let title = row()
        .key("arc-simulator-name")
        .role("button")
        .label(words.clone())
        .help(tr("Choose another iPhone", "Choisir un autre iPhone"))
        .h(24.0)
        .px(4.0)
        .radius(4.0)
        .shrink()
        .min_w(0.0)
        .center_y()
        .focus_default(p)
        .hover(p.hover)
        .press(p.pressed)
        .on_press(move |s: &mut App, _: &mut Tx| with(s, &other, |own| own.link.ask(Command::Others)))
        .child(text(words).font(UI).color(p.muted).spans(vec![rune::Span::new(0, name.len()).weight(530.0).color(p.text)]).truncate_fade().shrink().min_w(0.0));
    let own = own.child(title).child(el().grow(1.0));
    let line = rune::hairline(p.border_muted);
    if !on {
        return col().key("arc-simulator-top").w_full().child(own).child(line);
    }
    let dark = phone.dark;
    let (look, take) = (id.to_owned(), id.to_owned());
    let button = |key: &str, name: &str| crate::go_limit::small_button(p, key.to_owned(), name.to_owned(), false);
    let own = own
        .child(
            button("arc-simulator-look", if dark { tr("Dark", "Sombre") } else { tr("Light", "Clair") })
                .help(if dark { tr("Switch to light", "Passer en clair") } else { tr("Switch to dark", "Passer en sombre") })
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    with(s, &look, |own| own.link.send(&Input::Dark(!dark)));
                    s.kernel.slots.get_mut(&SCREENS);
                    tx.instant();
                }),
        )
        .child(
            button("arc-simulator-capture", tr("Capture", "Capture"))
                .help(tr("Attach the screen to the message", "Joindre l’écran au message"))
                .on_press(move |s: &mut App, tx: &mut Tx| capture(s, &take, tx)),
        )
        .child(ask(p, id, "arc-simulator-off", tr("Turn off", "Éteindre"), false, || Command::TurnOff));
    col().key("arc-simulator-top").w_full().child(own).child(line)
}

fn choices(p: &Pal, id: &str, phones: &[Phone]) -> El {
    let title = if phones.is_empty() { tr("Xcode has no iPhone simulator", "Xcode n’a aucun simulateur iPhone") } else { tr("Which iPhone for this project?", "Quel iPhone pour ce projet ?") };
    let rows = phones.iter().map(|phone| {
        let (session, pick) = (id.to_owned(), phone.id.clone());
        let name = called(phone);
        let about = if phone.on { format!("{} · {}", phone.system, tr("on", "allumé")) } else { phone.system.clone() };
        row()
            .key(format!("arc-simulator-{}", phone.id))
            .role("button")
            .label(format!("{name}, {about}"))
            .w_full()
            .h(32.0)
            .px(8.0)
            .gap(8.0)
            .radius(6.0)
            .center_y()
            .focus_default(p)
            .hover(p.hover)
            .press(p.pressed)
            .on_press(move |s: &mut App, _: &mut Tx| with(s, &session, |own| own.link.ask(Command::Choose(pick.clone()))))
            .child(icon(&ICON, 16.0).color(p.icon_muted))
            .child(text(name).font(UI).color(p.text).truncate_fade().grow(1.0).shrink().min_w(0.0))
            .child(text(about).font(UI_SMALL).color(p.muted))
    });
    let list = col().w_full().px(8.0).pb(12.0).children(rows);
    col()
        .key("arc-simulator-choices")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(text(title).font(UI_MED).color(p.text).px(16.0).pt(16.0).pb(8.0))
        .child(col().w_full().grow(1.0).shrink().min_h(0.0).child(list).scroll_bar_hover("arc-simulator-list"))
}

/// The screen, as large as the pane lets it be.
fn live(p: &Pal, own: &Screen, (width, height): (f32, f32)) -> El {
    let (across, down) = own.image.size();
    let ratio = across as f32 / down.max(1) as f32;
    let (room_w, room_h) = ((width - 2.0 * (16.0 + BEZEL)).max(80.0), (height - HEAD - 1.0 - 2.0 * (16.0 + BEZEL)).max(80.0));
    let (w, h) = if room_w / ratio <= room_h { (room_w, room_w / ratio) } else { (room_h * ratio, room_h) };
    let (w, h) = (w.round(), h.round());
    let round = (w.min(h) * 0.145).round();
    let (drag, wheel, keys, paste) = (own.session.clone(), own.session.clone(), own.session.clone(), own.session.clone());
    let points = own.link.finger();
    let last = points.len().saturating_sub(1);
    let finger = points.into_iter().enumerate().map(move |(at, [x, y])| {
        // A swipe goes from the pale ones to the last.
        let strong = if at == last { 1.0 } else { 0.4 };
        el().key(format!("arc-simulator-finger-{at}"))
            .a11y_hidden()
            .inert()
            .absolute(x * w - FINGER / 2.0, y * h - FINGER / 2.0)
            .size(FINGER, FINGER)
            .radius(FINGER / 2.0)
            .fill(rune::Color::BLACK.alpha(0.3 * strong))
            .box_shadow(Pal::ring_in(rune::Color::WHITE.alpha(0.9 * strong)))
    });
    let screen = el()
        .key("arc-simulator-screen")
        .label(tr("Screen of the simulator", "Écran du simulateur"))
        .size(w, h)
        .radius(round)
        .clip_soft(0.0)
        .focusable(true)
        .pixels_fit(&own.image, SurfaceFit::Fill)
        .on_drag(move |s: &mut App, d: &mut Drag, tx: &mut Tx| {
            let (x, y) = (d.x / d.w.max(1.0), d.y / d.h.max(1.0));
            if d.phase == Phase::Down {
                s.composer.focused = false;
            }
            with(s, &drag, |own| {
                own.link.send(&match d.phase {
                    Phase::Down => Input::Down(x, y),
                    Phase::Move => Input::Move(x, y),
                    Phase::Up if d.cancelled => Input::Cancel(x, y),
                    Phase::Up => Input::Up(x, y),
                });
            });
            tx.live_only();
        })
        .on_wheel(move |s: &mut App, turn: WheelEvent, tx: &mut Tx| {
            // The simulator adds its own glide.
            if !turn.momentum && turn.dy != 0.0 {
                with(s, &wheel, |own| own.link.send(&Input::Scroll(turn.x / w, turn.y / h, -turn.dy)));
            }
            tx.live_only();
            true
        })
        .on_paste(move |s: &mut App, words: &str, tx: &mut Tx| {
            with(s, &paste, |own| own.link.send(&Input::Text(words)));
            tx.live_only();
        })
        .on_key(move |s: &mut App, key: &KeyEvent, tx: &mut Tx| {
            let Some(input) = typed(key) else { return false };
            with(s, &keys, |own| own.link.send(&input));
            tx.live_only();
            true
        })
        .children(finger);
    let case = el()
        .padding(BEZEL)
        .radius(round + BEZEL)
        .fill(rune::Color::BLACK)
        .box_shadow(Pal::ring_in(p.border))
        .child(screen);
    col().key("arc-simulator-live").w_full().grow(1.0).min_h(0.0).center().child(case)
}

/// What a key says to the phone. The shortcuts of the app stay its own, and ⇧⇥ leaves the screen.
fn typed(key: &KeyEvent) -> Option<Input<'_>> {
    if key.mods.cmd || key.mods.ctrl {
        return None;
    }
    Some(match &key.key {
        Key::Text(words) => Input::Text(words),
        Key::Enter => Input::Key("return"),
        Key::Backspace => Input::Key("delete"),
        Key::Escape => Input::Key("escape"),
        Key::Tab if !key.mods.shift => Input::Key("tab"),
        Key::Left => Input::Key("left"),
        Key::Right => Input::Key("right"),
        Key::Up => Input::Key("up"),
        Key::Down => Input::Key("down"),
        _ => return None,
    })
}

/// Attaches the image on screen to the message being written.
fn capture(s: &mut App, id: &str, tx: &mut Tx) {
    let failed = tr("Screen not captured", "Écran non capturé");
    if !crate::dropzone::accepts_attachments(s) {
        return crate::status_toast::fail(s, failed, tr("Open a conversation, then try again.", "Ouvrez une conversation, puis réessayez."));
    }
    let mut taken = None;
    with(s, id, |own| {
        let name = match own.link.state() {
            State::On { phone, .. } => called(&phone),
            _ => title().to_owned(),
        };
        taken = Some((name, own.image.to_png()));
    });
    match taken {
        Some((name, Ok(png))) => {
            s.composer_ext.attach.files.push(Attachment { mime: "image/png".into(), name: format!("{name}.png"), bytes: png.into(), media: None });
            s.composer.focused = true;
            tx.follow_edge();
        }
        Some((_, Err(why))) => crate::status_toast::fail(s, failed, why.to_string()),
        None => {}
    }
}
