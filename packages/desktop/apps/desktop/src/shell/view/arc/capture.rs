//! Attaches the window of another app to the message being written: its image, and the text the app
//! exposes. A system-wide shortcut takes it, and nothing leaves the composer before Send.
use super::*;
use opencode_kernel::{AppOverlays as _, KernelBuilder, OverlayRegistration, Slot};
use opencode_kit::model::Attachment;
use rune::SurfaceFit;
use rune_kit::ScrollBar as _;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const PREVIEW: &str = "overlay.arc-capture";
/// Undo and parked drafts can bring back a capture taken earlier.
const KEPT: usize = 8;
const THUMB: (f32, f32) = (100.0, 64.0);
const CARD_W: f32 = 268.0;
const PREVIEW_W: f32 = 720.0;
const PREVIEW_H: f32 = 270.0;
/// Enough to check what was read. The whole text is attached.
const PREVIEW_CHARS: usize = 6_000;

/// What the card shows beside the two plain attachments it stands for. Without it, as after a
/// restart, they show as the usual chips.
#[derive(Clone)]
struct Shot {
    app: String,
    title: String,
    image: Arc<[u8]>,
    text: Text,
}

#[derive(Clone)]
enum Text {
    Read(Arc<[u8]>),
    /// The app exposes none.
    Empty,
    /// The Accessibility permission is missing.
    NotAllowed,
}

static SHOTS: Mutex<Vec<Shot>> = Mutex::new(Vec::new());
/// The image of the capture shown large.
static OPEN: Slot<Option<Arc<[u8]>>> = Slot::new();

fn shots() -> MutexGuard<'static, Vec<Shot>> {
    SHOTS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn same(a: &Arc<[u8]>, b: &Arc<[u8]>) -> bool {
    Arc::ptr_eq(a, b) || a == b
}

fn of_image(bytes: &Arc<[u8]>) -> Option<Shot> {
    shots().iter().find(|shot| same(&shot.image, bytes)).cloned()
}

impl Shot {
    fn text(&self) -> Option<&Arc<[u8]>> {
        match &self.text {
            Text::Read(bytes) => Some(bytes),
            Text::Empty | Text::NotAllowed => None,
        }
    }

    fn text_file(&self) -> Option<Attachment> {
        self.text().map(|bytes| Attachment {
            mime: "text/plain".into(),
            name: format!("{}.txt", self.app),
            bytes: bytes.clone(),
            media: None,
        })
    }

    fn sends_text(&self, files: &[Attachment]) -> bool {
        self.text().is_some_and(|text| files.iter().any(|file| same(&file.bytes, text)))
    }
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&OPEN);
    b.register_overlay(
        OverlayRegistration::<App>::new(PREVIEW)
            .with_render(crate::overlays::layer::SURFACE_POPOVER, preview)
            .with_dismiss(close),
    );
    #[cfg(target_os = "macos")]
    take::register(b);
}

/// Removing the image removes the text read from the same window.
pub(crate) fn on_removed(files: &mut Vec<Attachment>, removed: &Attachment) {
    if let Some(text) = of_image(&removed.bytes).and_then(|shot| shot.text().cloned()) {
        files.retain(|file| !same(&file.bytes, &text));
    }
}

fn set_text(s: &mut App, image: &Arc<[u8]>, on: bool) {
    let Some(shot) = of_image(image) else { return };
    let files = &mut s.composer_ext.attach.files;
    if let Some(text) = shot.text() {
        files.retain(|file| !same(&file.bytes, text));
    }
    let after = files.iter().position(|file| same(&file.bytes, image));
    if let (true, Some(index), Some(file)) = (on, after, shot.text_file()) {
        files.insert(index + 1, file);
    }
}

fn show(s: &mut App, image: &Arc<[u8]>, tx: &mut Tx) {
    if s.kernel.slots.get(&OPEN).as_ref().is_some_and(|open| same(open, image)) {
        close(s, tx);
        return;
    }
    *s.kernel.slots.get_mut(&OPEN) = Some(image.clone());
    s.on_overlay_opened(PREVIEW, None);
    tx.instant();
}

fn close(s: &mut App, tx: &mut Tx) {
    if s.kernel.slots.get_mut(&OPEN).take().is_some() {
        s.on_overlay_closed(PREVIEW);
        tx.instant();
    }
}

/// `Some(None)` for the text its card already stands for.
pub(crate) fn chip(s: &App, p: &Pal, files: &[Attachment], file: &Attachment) -> Option<Option<El>> {
    let shot = {
        let shots = shots();
        let covered = |shot: &&Shot| {
            shot.text().is_some_and(|text| same(text, &file.bytes))
                && files.iter().any(|other| same(&other.bytes, &shot.image))
        };
        if shots.iter().any(|shot| covered(&shot)) {
            return Some(None);
        }
        shots.iter().find(|shot| same(&shot.image, &file.bytes)).cloned()?
    };
    let id = crate::attachments::identity(file);
    let large = shot.image.clone();
    let mut thumb = el().key("capture-thumb").size(THUMB.0, THUMB.1).radius(6.0).fill(p.layer2);
    if let Some(image) = s.composer_ext.attach.store.image_sized(file, 160.0).filter(|image| image.is_ready()) {
        thumb = thumb.pixels_fit(image.pixels(), SurfaceFit::Fill);
    }
    let thumb = thumb
        .role("button")
        .label(format!("{}: {}", tr("Show the capture", "Afficher la capture"), shot.app))
        .focus_default(p)
        .on_press(move |s: &mut App, tx: &mut Tx| show(s, &large, tx));
    let title = (!shot.title.is_empty())
        .then(|| text(shot.title.clone()).font(UI_SMALL).color(p.muted).truncate_fade().w_full());
    let remove = {
        let (id, name) = (id.clone(), tr("Remove the capture", "Retirer la capture"));
        el().key("capture-remove")
            .role("button")
            .label_static(name)
            .help(name)
            .absolute(CARD_W - 24.0, 4.0)
            .size(20.0, 20.0)
            .radius(4.0)
            .center()
            .focus_default(p)
            .hover(p.hover)
            .press(p.pressed)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                close(s, tx);
                session_view::composer::ComposerHost::composer_remove_attachment(s, &id);
                tx.follow_edge();
            })
            .child(icon(&ic::XMARK_SMALL, 16.0).color(p.icon_muted))
    };
    Some(Some(
        row()
            .key(format!("capture-{id}"))
            .w(CARD_W)
            .padding(6.0)
            .gap(10.0)
            .radius(8.0)
            .center_y()
            .fill(p.bg_base)
            .box_shadow(Pal::ring_in(p.border))
            .child(thumb)
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(shot.app.clone()).font(UI_MED).color(p.text).truncate_fade().w_full().pr(20.0))
                    .children(title)
                    .child(text_row(p, &shot, shot.sends_text(files))),
            )
            .child(remove),
    ))
}

fn text_row(p: &Pal, shot: &Shot, on: bool) -> El {
    let line = row().key("capture-text").h(22.0).gap(6.0).center_y();
    let note = |words: &'static str| text(words).font(UI_SMALL).color(p.muted);
    let label = tr("Attach the text", "Joindre le texte");
    match shot.text {
        Text::Read(_) => {
            let image = shot.image.clone();
            line.role("switch")
                .label_static(label)
                .checked(on)
                .cursor(rune::Cursor::Pointer)
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    set_text(s, &image, !on);
                    tx.animated();
                })
                .child(rune_kit::Switch::new(on).web().build(&opencode_ui::palette::kit(p)).key("capture-switch").inert().a11y_hidden())
                .child(note(label))
        }
        Text::Empty => line.child(note(tr("No readable text", "Aucun texte lisible"))),
        Text::NotAllowed => {
            let ask = tr("Allow text", "Autoriser le texte");
            #[cfg(target_os = "macos")]
            let line = line.on_press(|_: &mut App, _: &mut Tx| {
                window_capture_macos::request_text();
            });
            line.role("button").label_static(ask).cursor(rune::Cursor::Pointer).child(text(ask).font(UI_SMALL).color(p.accent))
        }
    }
}

/// Width over height, from the PNG header.
fn aspect(png: &[u8]) -> f32 {
    let side = |at: usize| png.get(at..at + 4).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes);
    match (side(16), side(20)) {
        (Some(w), Some(h)) if w > 0 && h > 0 => w as f32 / h as f32,
        _ => 1.6,
    }
}

fn preview(s: &App, cx: &mut Cx<App>) -> Vec<El> {
    let Some(open) = s.kernel.slots.get(&OPEN) else {
        return vec![];
    };
    // Sent, removed, or left behind in another conversation.
    let Some(file) = s.composer_ext.attach.files.iter().find(|file| same(&file.bytes, open)) else {
        return vec![];
    };
    let Some(shot) = of_image(open) else {
        return vec![];
    };
    let p = &crate::palette::pal(s.dark(cx));
    let width = opencode_ui::style::dock_w().min(PREVIEW_W).min(cx.window_size().0 - 26.0);
    // Too narrow for both: the text goes under the image.
    let stacked = width < 520.0;
    let (words_w, tall) = if stacked { (width, 150.0) } else { ((width * 0.38).round(), PREVIEW_H + 24.0) };
    let side_text = shot.text().map(|bytes| {
        let words = String::from_utf8_lossy(bytes);
        // Its first line only tells the agent where the text comes from.
        let words = words.split_once("\n\n").map_or(&*words, |(_, read)| read);
        let mut shown: String = words.chars().take(PREVIEW_CHARS).collect();
        if shown.len() < words.len() {
            shown.push('…');
        }
        col()
            .key("capture-words")
            .w(words_w)
            .h(tall)
            .padding(12.0)
            .gap(6.0)
            .child(text(tr("Text read in the window", "Texte lu dans la fenêtre")).font(UI_MED).color(p.text).truncate_fade().w_full())
            .child(
                col().w_full().grow(1.0).shrink().min_h(0.0).child(
                    text(shown).key("capture-read").font(UI_SMALL).color(p.muted).w_full().wrap(),
                ).scroll_bar_hover("capture-scroll"),
            )
    });
    let room = if side_text.is_some() && !stacked { width - words_w } else { width } - 24.0;
    let limit = if stacked { 180.0 } else { PREVIEW_H };
    let ratio = aspect(&file.bytes);
    let (w, h) = if room / ratio <= limit { (room, room / ratio) } else { (limit * ratio, limit) };
    let mut large = el().key("capture-large").label(shot.app.clone()).size(w.round(), h.round()).radius(6.0).fill(p.layer2);
    if let Some(image) = s.composer_ext.attach.store.image_sized(file, PREVIEW_W).filter(|image| image.is_ready()) {
        large = large.pixels_fit(image.pixels(), SurfaceFit::Fit);
    }
    let heading = row()
        .w_full()
        .px(12.0)
        .h(38.0)
        .gap(6.0)
        .center_y()
        .child(text(shot.app.clone()).font(UI_MED).color(p.text))
        .child(text(shot.title.clone()).font(UI).color(p.muted).truncate_fade().grow(1.0).shrink().min_w(0.0));
    let scrim = el()
        .key("capture-dismiss")
        .a11y_hidden()
        .transition(rune::Transition::none())
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .focusable(false)
        .on_press(close);
    let card = col()
        .key("capture-preview")
        .role("dialog")
        .label(shot.app.clone())
        .above("attachments", 8.0)
        .w(width)
        .radius(10.0)
        .fill(p.layer1)
        .elevate(p.floating)
        .on_press(|_: &mut App| {})
        .child(heading)
        .child(rune::hairline(p.border_muted))
        .child(
            if stacked { col() } else { row() }
                .w_full()
                .child(el().size(room + 24.0, limit + 24.0).center().child(large))
                .children(side_text.map(|side| {
                    let line = el().fill(p.border_muted);
                    if stacked { col().child(line.w(width).h(1.0)).child(side) } else { row().child(line.w(1.0).h(tall)).child(side) }
                })),
        );
    vec![scrim, card]
}

/// Takes the capture. macOS only for now.
#[cfg(target_os = "macos")]
mod take {
    use super::*;
    use crate::keymap;
    use opencode_kernel::CommandEntry;
    use rune::{Shortcut, ShortcutError, ShortcutId};
    use std::sync::atomic::{AtomicBool, Ordering};
    use window_capture_macos::{Capture, Error};

    const COMMAND: &str = "window.capture";
    const NOTICE: &str = "capture.text-asked.v1";
    static BUSY: AtomicBool = AtomicBool::new(false);
    static ASKED: AtomicBool = AtomicBool::new(false);

    /// The system-wide shortcut, which one window holds for the whole app.
    struct Held {
        window: String,
        keys: u64,
        id: Option<ShortcutId>,
    }

    static HELD: Mutex<Option<Held>> = Mutex::new(None);

    pub(super) fn register(b: &mut KernelBuilder<App>) {
        b.add_command(
            CommandEntry::<App>::from_key(COMMAND, opencode_i18n::key!("rune.arc.capture"), crate::commands::order::WINDOW_CAPTURE, press)
                .describe(opencode_i18n::key!("rune.arc.captureAbout"))
                .keybind("ctrl+alt+c")
                .when(|_| enabled()),
        );
        b.schedule(crate::tick::stage::REACT_SHELL, "arc.capture", |s, _, _| {
            hold(s);
            false
        });
    }

    /// Keeps the shortcut registered while any window is open, with the keys chosen in Settings.
    fn hold(s: &mut App) {
        if !enabled() || !s.persists() || s.window.is_settings() {
            return;
        }
        let keys = keymap::overrides::version();
        let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
        let owner = held.as_ref().and_then(|held| crate::windows::app_handle_of(&held.window));
        if owner.is_some() && held.as_ref().is_some_and(|held| held.keys == keys) {
            return;
        }
        let Some(app) = s.app_handle() else { return };
        if let (Some(owner), Some(id)) = (owner, held.take().and_then(|held| held.id)) {
            // It fails only when the window already let go of it.
            owner.unregister_shortcut(id).ok();
        }
        let chord = keymap::command_chord(s, COMMAND);
        let wanted = chord.and_then(|chord| chord.to_string().parse::<Shortcut>().ok());
        let mut taken = false;
        let id = match wanted.map(|keys| app.register_shortcut(keys, press)) {
            Some(Ok(id)) => Some(id),
            // Starting up: the next pass tries again.
            Some(Err(ShortcutError::NotRunning)) => return,
            Some(Err(_)) => {
                taken = true;
                None
            }
            None => None,
        };
        *held = Some(Held { window: s.window.id.to_string(), keys, id });
        drop(held);
        if let (true, Some(chord)) = (taken, chord) {
            crate::status_toast::fail(
                s,
                format!("{} {}", tr("Shortcut unavailable:", "Raccourci indisponible :"), keymap::base::label(chord)),
                tr(
                    "Another app uses it. Choose other keys in Settings › Shortcuts to capture a window.",
                    "Une autre app l’utilise. Choisissez d’autres touches dans Réglages › Raccourcis pour capturer une fenêtre.",
                ),
            );
        }
    }

    fn press(s: &mut App, _: &mut Tx) {
        let Some(app) = crate::windows::focused_main().map(|(_, _, app)| app).or_else(|| s.app_handle()) else {
            return;
        };
        if BUSY.swap(true, Ordering::AcqRel) {
            return;
        }
        let spawned = std::thread::Builder::new().name("window-capture".into()).spawn(move || {
            let taken = window_capture_macos::front_window();
            if matches!(taken, Err(Error::NotAllowed)) {
                // macOS shows its own request once. After that only Settings can grant it.
                let asked = ASKED.swap(true, Ordering::AcqRel);
                if !window_capture_macos::request_screen() && asked {
                    window_capture_macos::open_screen_settings().ok();
                }
            }
            BUSY.store(false, Ordering::Release);
            let front = !matches!(taken, Err(Error::NotAllowed));
            app.update(move |s, tx| land(s, taken, tx));
            // The request must stay in front of ArcCode.
            if front {
                app.open();
            }
        });
        if spawned.is_err() {
            BUSY.store(false, Ordering::Release);
        }
    }

    fn land(s: &mut App, taken: Result<Capture, Error>, tx: &mut Tx) {
        let title = tr("Window not captured", "Fenêtre non capturée");
        let taken = match taken {
            Ok(taken) if taken.png.len() <= session_view::composer::attachments::MAX_BYTES => taken,
            Ok(_) => return crate::status_toast::fail(s, title, tr("Its image is over 20 MB.", "Son image dépasse 20 Mo.")),
            Err(Error::NotAllowed) => {
                return crate::status_toast::fail(
                    s,
                    title,
                    tr(
                        "Allow ArcCode under Screen Recording in System Settings, then try again. macOS may ask to reopen ArcCode.",
                        "Autorisez ArcCode dans Réglages Système › Enregistrement de l’écran, puis réessayez. macOS peut demander de rouvrir ArcCode.",
                    ),
                );
            }
            Err(Error::NoWindow) => {
                return crate::status_toast::fail(s, title, tr("No other app shows a window.", "Aucune autre app n’affiche de fenêtre."));
            }
            Err(Error::Image(reason)) => return crate::status_toast::fail(s, title, reason),
        };
        if !s.has_composer() {
            s.new_session(tx);
        }
        if !crate::dropzone::accepts_attachments(s) {
            return crate::status_toast::fail(
                s,
                title,
                tr("Open a conversation, then try again.", "Ouvrez une conversation, puis réessayez."),
            );
        }
        let denied = taken.text.is_none();
        attach(s, taken.app, taken.title, taken.png, taken.text);
        s.composer.focused = true;
        tx.follow_edge();
        // Asked once, after the first image shows what the text would add to.
        if denied && crate::storage::text("arc.live", NOTICE).is_none() {
            crate::storage::set_json("arc.live", NOTICE, &serde_json::Value::Bool(true));
            window_capture_macos::request_text();
        }
    }
}

#[cfg(target_os = "macos")]
fn attach(s: &mut App, app: String, title: String, png: Vec<u8>, read: Option<String>) {
    let shot = Shot {
        title,
        image: png.into(),
        text: match read {
            Some(read) if read.trim().is_empty() => Text::Empty,
            // The same words read twice stay two captures: each text names its own window.
            Some(read) => Text::Read(format!("Text read in the window of {app}:\n\n{read}").into_bytes().into()),
            None => Text::NotAllowed,
        },
        app,
    };
    let image = Attachment { mime: "image/png".into(), name: format!("{}.png", shot.app), bytes: shot.image.clone(), media: None };
    let text = shot.text_file();
    {
        let mut shots = shots();
        shots.push(shot);
        let extra = shots.len().saturating_sub(KEPT);
        shots.drain(..extra);
    }
    let files = &mut s.composer_ext.attach.files;
    files.push(image);
    files.extend(text);
}

#[cfg(target_os = "macos")]
rune_register::register!(crate::scenes::SCENE_LIST: crate::scenes::Scene = [
    ("arc-capture", |s| {
        crate::scenes::open_settled(s);
        let Some(png) = std::env::var_os("ARC_CAPTURE_PNG").and_then(|path| std::fs::read(path).ok()) else { return };
        let words = "Payment could not be saved\nRequest failed with status 422. Check the fields below.\ninvalid_currency\nExpected a three letter code, received \"euro\".\nAmount 120.00\nCurrency euro\nRetry";
        attach(s, "Safari".into(), "Payment".into(), png, Some(words.into()));
    }),
]);
