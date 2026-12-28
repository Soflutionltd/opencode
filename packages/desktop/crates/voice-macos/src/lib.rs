//! A spoken conversation on a Mac. Apple's recogniser turns the sound into words on the computer
//! (`ears.swift`, since only Swift has it), and a system voice reads the answers. That voice is
//! taken out of what the microphone hears (`echo`), so that the user can talk over it.
//!
//! One thread owns the audio. It hears of everything through one channel, so that nothing else
//! has to be locked.
#![cfg(target_os = "macos")]

pub mod dictation;
pub mod echo;
mod engine;
pub mod words;

use engine::Engine;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// In a noisy room the silence never comes: the words stop changing.
const STILL: Duration = Duration::from_millis(2600);
/// What the room gives back of the voice comes a little after it.
const ECHO: Duration = Duration::from_millis(1500);
const TICK: Duration = Duration::from_millis(50);
const BEAT: Duration = Duration::from_millis(120);

#[derive(Debug, PartialEq)]
pub enum Heard {
    /// The recogniser downloads the language, once.
    Fetching,
    Ready,
    /// What the user is saying, so far.
    Words(String),
    /// What they said, once they stopped.
    Said(String),
    /// They talked over the answer, which stopped.
    Interrupted,
    /// Everything asked for was read.
    Quiet,
    /// The Mac only has a basic voice for this language. macOS offers better ones.
    Basic,
    /// Comes several times a second, for what shows of the call.
    Beat,
    Failed(Trouble),
}

#[derive(Debug, PartialEq)]
pub enum Trouble {
    /// macOS does not let the app use the microphone.
    Refused,
    /// The recogniser does not know the language.
    Language,
    Other(String),
}

pub enum Input {
    Microphone,
    /// Samples at 16 kHz in place of the microphone, for tests. Nothing is played either.
    Sound(PathBuf),
}

enum Msg {
    Say(String),
    Hush,
    Mute(bool),
    /// Everything was said.
    Finish,
    End,
    Allowed(bool),
    Ears(i32, String),
    /// What the voice says next, for the reading of this number.
    Voice { reading: u64, samples: Vec<f32>, rate: f64, ended: bool },
}

/// What the audio threads tell without waiting.
#[derive(Default)]
struct Meter {
    level: AtomicU32,
    /// When the user was last loud, in milliseconds since `start`.
    loud: AtomicU64,
    muted: AtomicBool,
}

type Told = extern "C" fn(u64, i32, *const c_char);

unsafe extern "C" {
    fn arc_ears_exist() -> bool;
    fn arc_ears_start(id: u64, language: *const c_char, told: Told) -> *mut c_void;
    fn arc_ears_hear(ears: *mut c_void, samples: *const f32, count: isize, rate: f64);
    fn arc_ears_finish(ears: *mut c_void);
    fn arc_ears_settle(ears: *mut c_void);
    fn arc_ears_end(ears: *mut c_void);
}

/// Who hears of each pair of ears. Words that come after its end find nobody.
static EARS: LazyLock<Mutex<HashMap<u64, Sender<Msg>>>> = LazyLock::new(Mutex::default);
static NEXT: AtomicU64 = AtomicU64::new(1);

fn listeners() -> MutexGuard<'static, HashMap<u64, Sender<Msg>>> {
    EARS.lock().unwrap_or_else(PoisonError::into_inner)
}

extern "C" fn told(id: u64, kind: i32, words: *const c_char) {
    // SAFETY: the recogniser passes a string that lives as long as this call.
    let words = unsafe { CStr::from_ptr(words) }.to_string_lossy().into_owned();
    if let Some(heard) = listeners().get(&id) {
        heard.send(Msg::Ears(kind, words)).ok();
    }
}

struct Ears {
    id: u64,
    own: *mut c_void,
}

// SAFETY: every function of the recogniser takes its own lock.
unsafe impl Send for Ears {}
// SAFETY: as above.
unsafe impl Sync for Ears {}

impl Ears {
    fn open(language: &str, heard: Sender<Msg>) -> Option<Self> {
        let language = CString::new(language).ok()?;
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        listeners().insert(id, heard);
        // SAFETY: the string outlives the call, and `told` lives forever.
        let own = unsafe { arc_ears_start(id, language.as_ptr(), told) };
        let ears = Self { id, own };
        (!own.is_null()).then_some(ears)
    }

    fn hear(&self, samples: &[f32], rate: f64) {
        // SAFETY: the samples are copied during the call.
        unsafe { arc_ears_hear(self.own, samples.as_ptr(), samples.len() as isize, rate) }
    }

    fn finish(&self) {
        // SAFETY: `own` lives until `drop`.
        unsafe { arc_ears_finish(self.own) }
    }

    fn settle(&self) {
        // SAFETY: `own` lives until `drop`.
        unsafe { arc_ears_settle(self.own) }
    }
}

impl Drop for Ears {
    fn drop(&mut self) {
        listeners().remove(&self.id);
        if !self.own.is_null() {
            // SAFETY: the last use of `own`.
            unsafe { arc_ears_end(self.own) }
        }
    }
}

/// Whether this Mac can listen: macOS 26 or later.
pub fn available() -> bool {
    // SAFETY: takes and keeps nothing.
    unsafe { arc_ears_exist() }
}

/// A call in progress. Dropping it hangs up.
pub struct Call {
    tell: Sender<Msg>,
    meter: Arc<Meter>,
}

impl Call {
    /// `heard` runs on the thread of the call.
    pub fn start(language: &str, input: Input, heard: impl Fn(Heard) + Send + 'static) -> std::io::Result<Self> {
        let (tell, inbox) = channel();
        let meter = Arc::<Meter>::default();
        let (language, own, known) = (language.to_owned(), tell.clone(), meter.clone());
        std::thread::Builder::new().name("voice-call".into()).spawn(move || {
            if let Err(why) = run(&language, input, own, &inbox, &known, &heard) {
                heard(Heard::Failed(why));
            }
        })?;
        Ok(Self { tell, meter })
    }

    pub fn say(&self, words: String) {
        self.tell.send(Msg::Say(words)).ok();
    }

    pub fn hush(&self) {
        self.tell.send(Msg::Hush).ok();
    }

    pub fn mute(&self, on: bool) {
        self.meter.muted.store(on, Ordering::Release);
        self.tell.send(Msg::Mute(on)).ok();
    }

    /// How loud the user is, from 0 to 1.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.meter.level.load(Ordering::Relaxed))
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        self.tell.send(Msg::End).ok();
    }
}

/// What enters the microphone, on the thread of the audio.
fn listen(ears: &Ears, meter: &Meter, start: Instant, floor: &mut f32, samples: &[f32], rate: f64) {
    if meter.muted.load(Ordering::Acquire) {
        meter.level.store(0, Ordering::Relaxed);
        return;
    }
    let power = samples.iter().map(|own| own * own).sum::<f32>() / samples.len().max(1) as f32;
    let level = power.sqrt();
    // The noise of the room: quick to fall, slow to rise.
    *floor = if level < *floor { level } else { *floor + (level - *floor) * 0.002 };
    if level > (*floor * 3.0).max(0.006) {
        meter.loud.store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
    }
    meter.level.store((level * 9.0).min(1.0).to_bits(), Ordering::Relaxed);
    ears.hear(samples, rate);
}

/// What the user is saying, and what the voice reads.
struct Turn {
    finals: String,
    partial: String,
    changed: Instant,
    settling: bool,
    /// The reading. Its number changes when it is cut short.
    reading: u64,
    /// Sentences that still have to become sound.
    waiting: usize,
    /// When the sound already asked for ends.
    until: Option<Instant>,
    spoken: String,
    spoke: Instant,
    /// What the voice was reading when these words began, which may be its own.
    during: Option<String>,
    /// The user talked over it.
    over: bool,
}

impl Turn {
    fn words(&self) -> String {
        format!("{} {}", self.finals.trim(), self.partial.trim()).trim().to_owned()
    }

    /// The voice goes on for `more`.
    fn lasts(&mut self, more: Duration) {
        let now = Instant::now();
        self.until = Some(self.until.map_or(now, |own| own.max(now)) + more);
    }

    fn speaking(&self) -> bool {
        self.waiting > 0 || self.until.is_some()
    }

    /// What the user is saying, without what the microphone heard of the voice.
    fn own_words(&self) -> Option<String> {
        let words = self.words();
        let Some(spoken) = &self.during else { return (!words.is_empty()).then_some(words) };
        match words::over(&words, spoken) {
            Some(own) => Some(own.to_owned()),
            None if self.over || self.speaking() || words::is_echo(&words, spoken) => None,
            // A short answer to the end of a sentence.
            None => (!words.is_empty()).then_some(words),
        }
    }
}

fn run(language: &str, input: Input, tell: Sender<Msg>, inbox: &Receiver<Msg>, meter: &Arc<Meter>, heard: &dyn Fn(Heard)) -> Result<(), Trouble> {
    let start = Instant::now();
    if matches!(input, Input::Microphone) && !engine::allowed(&tell, inbox)? {
        return Ok(());
    }
    let ears = Ears::open(language, tell.clone()).map(Arc::new).ok_or(Trouble::Language)?;
    let mut engine = match &input {
        Input::Microphone => Some(Engine::start(&ears, meter, start)?),
        Input::Sound(path) => {
            let sound = std::fs::read(path).map_err(|why| Trouble::Other(why.to_string()))?;
            play(sound, ears.clone(), meter.clone(), start, tell.clone());
            None
        }
    };
    let mut voice = engine::Voice::new(language, tell);
    if voice.basic() {
        heard(Heard::Basic);
    }
    let mut turn = Turn {
        finals: String::new(),
        partial: String::new(),
        changed: start,
        settling: false,
        reading: 0,
        waiting: 0,
        until: None,
        spoken: String::new(),
        spoke: start,
        during: None,
        over: false,
    };
    let (mut checked, mut beat) = (Instant::now(), Instant::now());
    loop {
        match inbox.recv_timeout(TICK) {
            Ok(Msg::End) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
            Ok(Msg::Say(words)) => {
                if !turn.speaking() {
                    turn.spoken.clear();
                }
                turn.spoken.push_str(&words);
                turn.spoken.push(' ');
                if engine.is_some() {
                    turn.waiting += 1;
                    voice.say(&words, turn.reading);
                } else {
                    // Nothing is played, for as long as it would take.
                    turn.lasts(Duration::from_millis(65 * words.chars().count() as u64));
                }
            }
            Ok(Msg::Hush) => hush(&mut turn, &mut voice, engine.as_ref()),
            Ok(Msg::Mute(on)) => {
                if on && !turn.settling && !turn.words().is_empty() {
                    turn.settling = true;
                    ears.settle();
                }
            }
            Ok(Msg::Voice { reading, samples, rate, ended }) if reading == turn.reading => {
                turn.waiting -= usize::from(ended && turn.waiting > 0);
                turn.lasts(Duration::from_secs_f64(samples.len() as f64 / rate.max(1.0)));
                if let Some(engine) = engine.as_mut().filter(|_| !samples.is_empty()) {
                    engine.play(&samples, rate)?;
                }
            }
            Ok(Msg::Ears(kind, words)) => match kind {
                0 => heard(Heard::Ready),
                1 => heard(Heard::Fetching),
                2 | 3 => {
                    if kind == 3 {
                        turn.finals.push_str(&words);
                        turn.finals.push(' ');
                        turn.partial.clear();
                    } else {
                        turn.partial = words;
                    }
                    turn.changed = Instant::now();
                    if turn.during.is_none() && !turn.spoken.is_empty() && (turn.speaking() || turn.spoke.elapsed() < ECHO) {
                        turn.during = Some(turn.spoken.clone());
                    }
                    if let Some(words) = turn.own_words() {
                        if turn.speaking() {
                            turn.over = true;
                            hush(&mut turn, &mut voice, engine.as_ref());
                            heard(Heard::Interrupted);
                        }
                        heard(Heard::Words(words));
                    }
                }
                4 => {
                    turn.settling = false;
                    let words = turn.own_words();
                    turn.finals.clear();
                    turn.partial.clear();
                    (turn.during, turn.over) = (None, false);
                    if let Some(words) = words {
                        heard(Heard::Said(words));
                    }
                }
                _ if words == "language" => return Err(Trouble::Language),
                _ => return Err(Trouble::Other(words)),
            },
            Ok(Msg::Voice { .. } | Msg::Allowed(_) | Msg::Finish) | Err(RecvTimeoutError::Timeout) => {}
        }
        if turn.waiting == 0 && turn.until.is_some_and(|own| own <= Instant::now()) {
            turn.until = None;
            turn.spoke = Instant::now();
            heard(Heard::Quiet);
            // What was heard of the voice is not the start of what the user says next.
            if !turn.settling && turn.during.is_some() && turn.own_words().is_none() {
                turn.settling = true;
                ears.settle();
            }
        }
        let loud = Duration::from_millis(meter.loud.load(Ordering::Relaxed));
        let silent = start.elapsed().saturating_sub(loud) > words::pause(&turn.words()) || turn.changed.elapsed() > STILL;
        if silent && !turn.settling && !turn.words().is_empty() {
            turn.settling = true;
            ears.settle();
        }
        if beat.elapsed() > BEAT {
            beat = Instant::now();
            heard(Heard::Beat);
        }
        // Headphones that come or go stop the engine.
        if checked.elapsed() > Duration::from_secs(1) {
            checked = Instant::now();
            if engine.as_ref().is_some_and(|own| !own.running()) {
                drop(engine.take());
                engine = Some(Engine::start(&ears, meter, start)?);
            }
        }
    }
}

fn hush(turn: &mut Turn, voice: &mut engine::Voice, engine: Option<&Engine>) {
    turn.reading += 1;
    turn.waiting = 0;
    if turn.until.take().is_some() {
        turn.spoke = Instant::now();
    }
    voice.stop();
    if let Some(engine) = engine {
        engine.hush();
    }
}

/// Gives a recording to the ears at the pace of a microphone, then silence until the call ends.
fn play(sound: Vec<u8>, ears: Arc<Ears>, meter: Arc<Meter>, start: Instant, tell: Sender<Msg>) {
    let samples: Vec<f32> = sound.as_chunks::<4>().0.iter().map(|own| f32::from_le_bytes(*own)).collect();
    let weak = Arc::downgrade(&ears);
    drop(ears);
    let sent = std::thread::Builder::new().name("voice-sound".into()).spawn(move || {
        let mut floor = 0.01;
        let mut parts = samples.chunks(800);
        while let Some(ears) = weak.upgrade() {
            let part = parts.next().unwrap_or(&[0.0; 800]);
            listen(&ears, &meter, start, &mut floor, part, 16_000.0);
            drop(ears);
            std::thread::sleep(TICK);
        }
    });
    if let Err(why) = sent {
        tell.send(Msg::Ears(5, why.to_string())).ok();
    }
}
