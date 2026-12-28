//! One message dictated: the microphone from the press to the stop, and its words.
use super::engine::{self, Microphone};
use super::{Ears, Input, Meter, Msg, TICK, Trouble, play};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

/// The microphone gives its sound by parts, and people press as they say the last word.
const TAIL: Duration = Duration::from_millis(250);
const CHECK: Duration = Duration::from_secs(1);

#[derive(Debug, PartialEq)]
pub enum Heard {
    /// The recogniser downloads the language, once.
    Fetching,
    Ready,
    /// The words so far: `stable` will not change, `tentative` may.
    Partial { stable: String, tentative: String },
    /// All of them. Nothing comes after, nor after `Failed`.
    Words(String),
    Failed(Trouble),
}

/// A dictation in progress. Dropping it throws the words away.
pub struct Dictation {
    tell: Sender<Msg>,
}

impl Dictation {
    /// `heard` runs on the thread of the dictation.
    pub fn start(language: &str, input: Input, mut heard: impl FnMut(Heard) + Send + 'static) -> std::io::Result<Self> {
        let (tell, inbox) = channel();
        let (language, own) = (language.to_owned(), tell.clone());
        std::thread::Builder::new().name("voice-dictation".into()).spawn(move || {
            match run(&language, &input, &own, &inbox, &mut heard) {
                Ok(Some(words)) => heard(Heard::Words(words)),
                Ok(None) => {}
                Err(why) => heard(Heard::Failed(why)),
            }
        })?;
        Ok(Self { tell })
    }

    /// The microphone closes, and `Words` follows.
    pub fn finish(&self) {
        self.tell.send(Msg::Finish).ok();
    }
}

impl Drop for Dictation {
    fn drop(&mut self) {
        self.tell.send(Msg::End).ok();
    }
}

fn join(stable: &mut String, words: &str) {
    let words = words.trim();
    if !stable.is_empty() && !words.is_empty() {
        stable.push(' ');
    }
    stable.push_str(words);
}

/// The words, or `None` when nobody waits for them any more.
fn run(language: &str, input: &Input, tell: &Sender<Msg>, inbox: &Receiver<Msg>, heard: &mut dyn FnMut(Heard)) -> Result<Option<String>, Trouble> {
    let sound = match input {
        Input::Microphone => None,
        Input::Sound(path) => Some(std::fs::read(path).map_err(|why| Trouble::Other(why.to_string()))?),
    };
    if sound.is_none() && !engine::allowed(tell, inbox)? {
        return Ok(None);
    }
    let ears = Ears::open(language, tell.clone()).map(Arc::new).ok_or(Trouble::Language)?;
    let mut microphone = match sound {
        None => Some(Microphone::start(&ears)?),
        Some(sound) => {
            play(sound, ears.clone(), Arc::<Meter>::default(), Instant::now(), tell.clone());
            None
        }
    };
    let mut stable = String::new();
    let mut checked = Instant::now();
    // When the microphone closes, then whether it did.
    let (mut closes, mut closed) = (None, false);
    loop {
        match inbox.recv_timeout(TICK) {
            Ok(Msg::End) | Err(RecvTimeoutError::Disconnected) => return Ok(None),
            Ok(Msg::Finish) => closes = closes.or(Some(Instant::now() + TAIL)),
            Ok(Msg::Ears(0, _)) => heard(Heard::Ready),
            Ok(Msg::Ears(1, _)) => heard(Heard::Fetching),
            Ok(Msg::Ears(2, words)) => {
                let space = if stable.is_empty() { "" } else { " " };
                heard(Heard::Partial { stable: stable.clone(), tentative: format!("{space}{}", words.trim()) });
            }
            Ok(Msg::Ears(3, words)) => {
                join(&mut stable, &words);
                heard(Heard::Partial { stable: stable.clone(), tentative: String::new() });
            }
            Ok(Msg::Ears(4, _)) => return Ok(Some(stable)),
            Ok(Msg::Ears(_, why)) if why == "language" => return Err(Trouble::Language),
            Ok(Msg::Ears(_, why)) => return Err(Trouble::Other(why)),
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
        }
        if !closed && closes.is_some_and(|at| at <= Instant::now()) {
            closed = true;
            drop(microphone.take());
            ears.finish();
        }
        // Headphones that come or go stop the engine.
        if checked.elapsed() > CHECK {
            checked = Instant::now();
            if microphone.as_ref().is_some_and(|own| !own.running()) {
                drop(microphone.take());
                microphone = Some(Microphone::start(&ears)?);
            }
        }
    }
}
