//! A spoken conversation: what the user says becomes messages, and the replies are read aloud. The
//! Mac listens and speaks, `voice_macos`; the agent and its model are the ones of the conversation.
//!
//! The call belongs to one conversation. Elsewhere the microphone is off, so that nothing said is
//! sent where the user does not look. A request is never approved by voice.
use super::*;
use crate::session::inbox::send::SubmitMode;
use opencode_feature_settings::FollowUp;
use opencode_kernel::{KernelBuilder, Slot};
use opencode_kit::model::{Message, Part, Pending, ToolStatus};
use crate::storage;
use opencode_ui::style;
use serde_json::json;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use voice_macos::{Call, Heard, Input, Trouble, words};

const STORE: &str = "arc.live";
/// The conversation in a call, so that one that ended with the app is not left told of it.
const LAST: &str = "call.v1";
/// Set once the user was shown where better voices are.
const VOICES: &str = "call.voices.v1";
/// The name of what the model is told during a call.
const ENTRY: &str = "voice-call";
const TOLD: &str = "The user is on a voice call with you. What they write was spoken and transcribed, so allow for misheard words. What you write is read aloud by the voice of their computer.\n\
- Answer in the language they speak, in one to three short sentences meant for the ear. No lists, tables, code, addresses or file paths, unless they ask: those belong on the screen.\n\
- Begin with the answer itself, in a short sentence: they wait for your first words.\n\
- Before work that takes time, say in one short sentence what you are about to do. Then work without comments, and end with the outcome in a sentence or two.\n\
- Nothing is approved by voice. When you need an approval, the user gives it on the screen.";
/// What is read of one answer. The rest is on the screen.
const LONGEST: usize = 900;
/// A request can be answered by itself within this time.
const SETTLED_MS: i64 = 1500;
/// Stands for a recording in place of the microphone, in trials without a window.
const SOUND: &str = "SEER_CALL_SOUND";

static CALL: Slot<Option<Live>> = Slot::new();
static NEXT: AtomicU64 = AtomicU64::new(1);

static WAVE: Icon = Icon {
    name: "arc-call",
    view: 16.0,
    body: r#"<path d="M2 6.500v3M5 4v8M8 2v12M11 5v6M14 6.500v3" fill="none" stroke="currentColor" stroke-width="1.400" stroke-linecap="round"/>"#,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Ears {
    Opening,
    Fetching,
    Open,
}

struct Live {
    id: u64,
    call: Call,
    /// Where it takes place: a new conversation has only its draft until the first words.
    place: Place,
    ears: Ears,
    muted: bool,
    /// The user looks at something else.
    away: bool,
    /// Whether the model knows that it is a call. A new conversation is told once the service has it.
    told: bool,
    began: i64,
    /// Only the replies that started later are read.
    since: i64,
    /// How far each part of a reply was read.
    read: HashMap<(String, usize), usize>,
    /// How much of the answer was read, and whether the rest is left to the eyes.
    length: usize,
    words: String,
    speaking: bool,
    /// macOS has a better voice to download, and the user was not told yet.
    basic: bool,
    /// The request already told, and when it was first seen.
    asked: Option<(String, i64, bool)>,
    /// What shows, to draw it again only when it changes.
    shown: u64,
}

#[derive(Clone, PartialEq)]
enum Place {
    Draft(String),
    Session(String),
}

/// What the conversation does, in the line over the composer.
#[derive(Hash)]
struct Doing {
    title: &'static str,
    detail: String,
    works: bool,
    bars: [u8; 6],
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&CALL);
}

/// Whether the conversation on screen can be spoken.
pub(crate) fn offered(s: &App) -> bool {
    static KNOWN: LazyLock<bool> = LazyLock::new(voice_macos::available);
    enabled() && projects::local(s) && !s.narrow() && *KNOWN
}

fn here(s: &App) -> Option<Place> {
    match rune::Tracked::untracked(&s.route) {
        Route::Session { id, .. } => Some(Place::Session(id.clone())),
        Route::Draft(id) => Some(Place::Draft(id.clone())),
        Route::Home | Route::Automations => None,
    }
}

/// Whether the call belongs to what the composer writes to.
pub(crate) fn on(s: &App) -> bool {
    s.kernel.slots.get(&CALL).as_ref().is_some_and(|own| Some(&own.place) == here(s).as_ref())
}

/// Changes with what the composer shows of a call.
pub(crate) fn stamp(s: &App) -> u64 {
    s.kernel.slots.get(&CALL).as_ref().filter(|_| on(s)).map_or(0, |own| own.shown)
}

pub(crate) fn placeholder() -> &'static str {
    tr("Speak, or write…", "Parlez, ou écrivez…")
}

/// Beside the microphone, which writes a message.
pub(crate) fn button(p: &Pal) -> El {
    let name = tr("Start a voice call", "Lancer un appel vocal");
    super::button(p, "arc-call", name)
        .size(28.0, 28.0)
        .center()
        .help(name)
        .child(icon(&WAVE, 16.0).color(p.icon_muted))
        .on_press(start)
}

fn start(s: &mut App, tx: &mut Tx) {
    let Some(place) = here(s) else { return };
    if s.kernel.slots.untracked(&CALL).is_some() {
        end(s, tx);
    }
    crate::dictation::cancel(s);
    let input = match std::env::var_os(SOUND) {
        Some(path) => Input::Sound(path.into()),
        // A window nobody sees never opens the microphone.
        None if crate::headless() => return fail(s, tr("There is no microphone here.", "Il n’y a pas de micro ici."), tx),
        None => Input::Microphone,
    };
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let deliver = s.deliverer();
    let language = if opencode_i18n::locale().id() == "fr" { "fr-FR" } else { "en-US" };
    let call = Call::start(language, input, move |own| {
        deliver(Box::new(move |s: &mut App, tx: &mut Tx| heard(s, id, own, tx)));
    });
    let call = match call {
        Ok(call) => call,
        Err(why) => return fail(s, &why.to_string(), tx),
    };
    let now = opencode_platform::wall_ms();
    *s.kernel.slots.get_mut(&CALL) = Some(Live {
        id,
        call,
        place,
        ears: Ears::Opening,
        muted: false,
        away: false,
        told: false,
        began: now,
        since: now,
        read: HashMap::new(),
        length: 0,
        words: String::new(),
        speaking: false,
        basic: false,
        asked: None,
        shown: 1,
    });
    tx.instant();
}

/// Hangs up. The conversation and its work go on.
fn end(s: &mut App, tx: &mut Tx) {
    if let Some(own) = s.kernel.slots.get_mut(&CALL).take()
        && let Place::Session(session) = own.place
    {
        tell(s, &session, false);
    }
    tx.instant();
}

/// The next call takes the best voice there is.
fn voices(s: &mut App, tx: &mut Tx) {
    storage::set_json(STORE, VOICES, &json!(true));
    if let Some(own) = live(s) {
        own.basic = false;
    }
    crate::status_toast::say(
        s,
        tr("Choose a better voice", "Choisir une meilleure voix"),
        tr(
            "Beside System voice, open Manage voices, then download a Premium or Enhanced one. The next call uses it.",
            "À côté de Voix du système, ouvrez Gérer les voix, puis téléchargez une voix Premium ou améliorée. Le prochain appel l’utilisera.",
        )
        .to_owned(),
    );
    system::open_voices();
    beat(s, tx);
}

fn fail(s: &mut App, why: &str, tx: &mut Tx) {
    crate::status_toast::fail(s, tr("The call ended", "L’appel est terminé"), why.to_owned());
    tx.instant();
}

/// Tells the model how to answer during a call, and that it ended.
fn tell(s: &App, session: &str, on: bool) {
    storage::set_json(STORE, LAST, &if on { json!(session) } else { json!(null) });
    let route = format!("/api/experimental/session/{session}/instructions/entries/{ENTRY}");
    s.job_async(move |server| async move {
        let sent = match on {
            true => server.write("PUT", &route, Some(json!({ "value": TOLD }))).await,
            false => server.write("DELETE", &route, None).await,
        };
        Box::new(move |_: &mut App, _: &mut Tx| {
            if let Err(why) = sent {
                eprintln!("ArcCode: the call was not told to the model: {why}");
            }
        }) as crate::jobs::Apply
    });
}

/// A call that ended with the app left its conversation told of it.
pub(crate) fn recover(s: &App) {
    let left = storage::text(STORE, LAST).and_then(|own| serde_json::from_str::<Option<String>>(&own).ok()).flatten();
    if let Some(session) = left {
        tell(s, &session, false);
    }
}

fn live(s: &mut App) -> Option<&mut Live> {
    s.kernel.slots.get_mut(&CALL).as_mut()
}

fn heard(s: &mut App, id: u64, own: Heard, tx: &mut Tx) {
    // Without a change nothing is drawn again: the slot is only written below.
    if s.kernel.slots.untracked(&CALL).as_ref().is_none_or(|own| own.id != id) {
        return;
    }
    if own == Heard::Beat {
        return beat(s, tx);
    }
    let Some(call) = live(s) else { return };
    match own {
        Heard::Fetching => call.ears = Ears::Fetching,
        Heard::Ready => call.ears = Ears::Open,
        Heard::Words(words) => call.words = words,
        Heard::Quiet => call.speaking = false,
        Heard::Basic => call.basic = storage::text(STORE, VOICES).is_none(),
        Heard::Interrupted => {
            call.speaking = false;
            // The rest of the answer is not read once the user stops.
            call.since = i64::MAX;
        }
        Heard::Said(words) => {
            call.words.clear();
            say(s, &words, tx);
        }
        Heard::Failed(why) => {
            end(s, tx);
            match why {
                Trouble::Refused => {
                    fail(s, tr("Let ArcCode use the microphone in Settings › Permissions.", "Autorisez le micro pour ArcCode dans Réglages › Autorisations."), tx);
                    system::request(s, crate::settings::pages::access::Access::Microphone, tx);
                }
                Trouble::Language => fail(s, tr("This Mac cannot understand this language.", "Ce Mac ne comprend pas cette langue."), tx),
                Trouble::Other(why) => fail(s, &why, tx),
            }
            return;
        }
        Heard::Beat => {}
    }
    beat(s, tx);
}

/// Sends what the user said.
fn say(s: &mut App, words: &str, tx: &mut Tx) {
    // Spoken words are never a command, a mention or a shell line.
    let words = words.trim_start_matches(['/', '!', '@', '#', ' ']);
    let shell = s.kernel.slots.untracked(&crate::add_menu::ADD_MENU).shell();
    if words.is_empty() || here(s) != s.kernel.slots.untracked(&CALL).as_ref().map(|own| own.place.clone()) {
        return;
    }
    if shell {
        s.exit_shell();
    }
    if let Some(Place::Session(session)) = here(s)
        && s.busy(&session)
        && only_talks(s, &session)
    {
        // An answer the user talks over ends. Work goes on, and the words reach it on the way.
        s.stop_tx(tx);
    }
    // They always reach the work under way, whatever a typed message does.
    let mode = if s.settings.follow_up == FollowUp::Queue { SubmitMode::Alternate } else { SubmitMode::Default };
    let sent = s.send_apart(None, words, mode, None, tx).is_some();
    if !sent && s.composer.text.is_empty() {
        // What was said is not lost.
        *s.composer = rune::TextEdit::new(words);
    }
    let now = opencode_platform::wall_ms();
    let place = here(s);
    let Some(call) = live(s) else { return };
    call.since = now;
    call.length = 0;
    call.read.clear();
    if let (Place::Draft(_), Some(Place::Session(session))) = (&call.place, &place) {
        // The first words made the conversation.
        call.place = Place::Session(session.clone());
    }
}

/// Whether the work under way has only been words since the last message.
fn only_talks(s: &App, session: &str) -> bool {
    let Some(own) = s.transcripts.get(session) else { return false };
    let last = own.messages.iter().rev().take_while(|own| !matches!(own, Message::User { .. }));
    let mut parts = last.filter_map(|own| match own {
        Message::Assistant(own) => Some(own.parts.iter()),
        _ => None,
    });
    let used = |part: &Part| matches!(part, Part::Tool(_));
    !parts.any(|mut own| own.any(used))
}

fn beat(s: &mut App, tx: &mut Tx) {
    let place = here(s);
    let Some(call) = s.kernel.slots.untracked(&CALL) else { return };
    let away = place.as_ref() != Some(&call.place) || s.settings_open();
    if away != call.away {
        let now = opencode_platform::wall_ms();
        let Some(call) = live(s) else { return };
        call.away = away;
        call.words.clear();
        call.speaking = false;
        call.since = if away { i64::MAX } else { now };
        call.call.mute(away || call.muted);
        call.call.hush();
    }
    if !away {
        read(s);
    }
    let known = s.kernel.slots.untracked(&CALL).as_ref().filter(|own| !own.told).and_then(|own| match &own.place {
        Place::Session(session) if !s.queue.starts.has_for(crate::servers::runtime::active(s), session) => Some(session.clone()),
        _ => None,
    });
    if let Some(session) = known {
        tell(s, &session, true);
        if let Some(call) = live(s) {
            call.told = true;
        }
    }
    let Some(call) = s.kernel.slots.untracked(&CALL) else { return };
    let mut now = std::hash::DefaultHasher::new();
    (doing(s, call), call.muted, call.basic, away).hash(&mut now);
    let now = now.finish() | 1;
    if now != call.shown {
        if let Some(call) = live(s) {
            call.shown = now;
        }
        tx.instant();
    }
}

/// Reads aloud what came since the user spoke, and says when something waits on the screen.
fn read(s: &mut App) {
    let now = opencode_platform::wall_ms();
    let Some(call) = s.kernel.slots.untracked(&CALL) else { return };
    let Place::Session(session) = &call.place else { return };
    let mut aloud: Vec<String> = Vec::new();
    let mut read: Vec<((String, usize), usize)> = Vec::new();
    let mut length = call.length;
    let messages = s.transcripts.get(session).map(|own| own.messages.as_slice()).unwrap_or_default();
    let newer = messages.iter().rev().take(40).filter_map(|own| match own {
        Message::Assistant(own) if own.created >= call.since => Some(own),
        _ => None,
    });
    let newer: Vec<_> = newer.collect();
    for own in newer.into_iter().rev() {
        for (index, part) in own.parts.iter().enumerate() {
            let Part::Text { text } = part else { continue };
            let key = (own.id.clone(), index);
            let from = call.read.get(&key).copied().unwrap_or(0);
            if from >= text.len() {
                continue;
            }
            let text = text.to_string();
            let whole = own.completed.is_some() || index + 1 < own.parts.len();
            let Some(rest) = text.get(from..) else { continue };
            let (mut found, mut taken) = words::sentences(rest, whole);
            // The first words of an answer are awaited: a part of the sentence is enough.
            if found.is_empty() && length == 0
                && let Some((part, end)) = words::opening(rest)
            {
                (found, taken) = (vec![part], end);
            }
            if taken == 0 {
                continue;
            }
            read.push((key, from + taken));
            for sentence in found {
                if length < LONGEST {
                    length += sentence.len();
                    aloud.push(sentence);
                    if length >= LONGEST {
                        aloud.push(tr("The rest is on the screen.", "La suite est à l’écran.").to_owned());
                    }
                }
            }
        }
    }
    let waits = s.pending.iter().find(|own| s.root_of(own.session()) == session);
    let mut asked = waits.map(|own| match &call.asked {
        Some(known) if known.0 == own.id() => known.clone(),
        _ => (own.id().to_owned(), now, false),
    });
    if let (Some(own), Some(waits)) = (&mut asked, waits)
        && !own.2
        && now - own.1 > SETTLED_MS
    {
        own.2 = true;
        aloud.push(question(waits));
    }
    if aloud.is_empty() && read.is_empty() && asked == call.asked {
        return;
    }
    let Some(call) = live(s) else { return };
    call.asked = asked;
    call.length = length;
    call.read.extend(read);
    for own in aloud {
        call.speaking = true;
        call.call.say(own);
    }
}

fn question(own: &Pending) -> String {
    let Pending::Form { fields, .. } = own else {
        return tr("I need your approval. It is on the screen.", "J’ai besoin de votre accord. C’est à l’écran.").to_owned();
    };
    let Some(field) = fields.first() else {
        return tr("I have a question. It is on the screen.", "J’ai une question. Elle est à l’écran.").to_owned();
    };
    let asked = if field.description.is_empty() { &field.title } else { &field.description };
    let asked = asked.trim().rsplit("\n\n").next().unwrap_or_default();
    let (mut said, _) = words::sentences(asked, true);
    said.extend(field.options.iter().map(|own| format!("{}.", own.label)));
    said.join(" ")
}

fn doing(s: &App, call: &Live) -> Doing {
    let none = [0; 6];
    let still = |title: &'static str, detail: String| Doing { title, detail, works: false, bars: none };
    let seconds = (opencode_platform::wall_ms() - call.began).max(0) / 1000;
    let time = format!("{}:{:02}", seconds / 60, seconds % 60);
    match call.ears {
        Ears::Opening => return still(tr("Gets ready to listen", "Prépare l’écoute"), String::new()),
        Ears::Fetching => return still(tr("Downloads your language, once", "Télécharge votre langue, une seule fois"), String::new()),
        Ears::Open => {}
    }
    if !call.words.is_empty() {
        return Doing { title: tr("Listens", "Vous écoute"), detail: call.words.clone(), works: false, bars: bars(call) };
    }
    if call.speaking {
        return still(tr("Speaks", "Parle"), time);
    }
    let session = match &call.place {
        Place::Session(session) => session.as_str(),
        Place::Draft(_) => "",
    };
    if call.asked.as_ref().is_some_and(|own| own.2) {
        return still(tr("Waits for your answer", "Attend votre réponse"), time);
    }
    if s.busy(session) {
        let last = s.transcripts.get(session).and_then(|own| own.messages.iter().rev().find_map(|own| match own {
            Message::Assistant(own) => Some(own),
            _ => None,
        }));
        let tool = last.and_then(|own| own.parts.iter().rev().find_map(|part| match part {
            Part::Tool(own) if matches!(own.status, ToolStatus::Pending | ToolStatus::Running) => Some(own.title()),
            _ => None,
        }));
        let detail = match tool.filter(|own| !own.is_empty()) {
            Some(tool) => format!("{tool} · {time}"),
            None => time,
        };
        return Doing { title: tr("Works", "Travaille"), detail, works: true, bars: none };
    }
    if call.muted {
        return still(tr("Microphone off", "Micro coupé"), time);
    }
    Doing { title: tr("Listens", "Vous écoute"), detail: time, works: false, bars: bars(call) }
}

/// The heights of the bars, which follow the voice.
fn bars(call: &Live) -> [u8; 6] {
    let level = if call.muted { 0.0 } else { call.call.level() };
    [0.3, 0.65, 1.0, 0.5, 0.8, 0.35].map(|own| 1 + (own * level * 7.0).round() as u8)
}

/// Over the composer, for as long as the call lasts.
pub(crate) fn tray(s: &App, p: &Pal) -> Option<El> {
    let call = s.kernel.slots.get(&CALL).as_ref()?;
    let Doing { title, detail, works, bars } = doing(s, call);
    let label = format!("{title}   {detail}");
    let action = |key: &str, name: &'static str, contrast: bool| crate::go_limit::small_button(p, key.to_owned(), name.to_owned(), contrast);
    let mark = if works {
        style::activity_ring(p)
    } else {
        let bar = |own: u8| el().size(2.0, 2.0 + 2.0 * f32::from(own)).radius(1.0).fill(p.text);
        row().h(18.0).gap(2.0).center_y().children(bars.map(bar)).a11y_hidden()
    };
    let muted = call.muted;
    let better = call.basic.then(|| action("arc-call-voice", tr("Better voice", "Voix plus naturelle"), false).on_press(voices));
    Some(
        row()
            .key("arc-call-strip")
            .role("status")
            .label(title)
            .w_full()
            .max_w(style::dock_w())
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
            .child(row().key("arc-call-mark").w(22.0).justify_center().center_y().child(mark))
            .child(
                text(label)
                    .font(UI.features("\"tnum\""))
                    .color(p.muted)
                    .spans(vec![rune::Span::new(0, title.len()).weight(530.0).color(p.text)])
                    .truncate_fade()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .children(better)
            .child(
                action("arc-call-mute", if muted { tr("Turn on the microphone", "Rétablir le micro") } else { tr("Mute", "Couper le micro") }, false)
                    .on_press(|s: &mut App, tx: &mut Tx| {
                        if let Some(own) = live(s) {
                            own.muted = !own.muted;
                            own.words.clear();
                            own.call.mute(own.muted);
                        }
                        beat(s, tx);
                    }),
            )
            .child(action("arc-call-end", tr("Hang up", "Raccrocher"), true).on_press(end)),
    )
}
