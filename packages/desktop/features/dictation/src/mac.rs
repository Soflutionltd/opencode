//! The recogniser of the Mac, driven like Hex.
use std::path::PathBuf;
use std::sync::mpsc::Receiver;

use hex_client::{Cmd, Fix, Heard, Problem};
use opencode_i18n::t;
use voice_macos::dictation::{Dictation, Heard as Own};
use voice_macos::{Input, Trouble};

fn problem(says: &str) -> Heard {
    Heard::Failed(Problem { says: says.to_owned(), fix: None })
}

/// `cmds` ends it, or drops it when its sender goes away.
pub(crate) fn dictate(sound: Option<PathBuf>, cmds: Receiver<Cmd>, heard: impl Fn(Heard) + Clone + Send + 'static) {
    let language = match opencode_i18n::locale().id() {
        "fr" => "fr-FR",
        "en" => "en-US",
        // The recogniser finds the country.
        own => own,
    };
    let (nothing, unknown, refused) = (t!("rune.dictation.heardNothing"), t!("rune.dictation.language"), t!("rune.dictation.refused"));
    let tell = heard.clone();
    let own = Dictation::start(language, sound.map_or(Input::Microphone, Input::Sound), move |own| {
        tell(match own {
            // Still being prepared.
            Own::Fetching => return,
            Own::Ready => Heard::Ready,
            Own::Partial { stable, tentative } => Heard::Partial { stable, tentative },
            Own::Words(words) if words.is_empty() => problem(nothing),
            Own::Words(words) => Heard::Words(words),
            Own::Failed(Trouble::Refused) => Heard::Failed(Problem { says: refused.to_owned(), fix: Some(Fix::MicSettings) }),
            Own::Failed(Trouble::Language) => problem(unknown),
            Own::Failed(Trouble::Other(why)) => problem(&why),
        });
    });
    let own = match own {
        Ok(own) => own,
        Err(why) => return heard(problem(&why.to_string())),
    };
    let waits = std::thread::Builder::new().name("dictation-commands".into()).spawn(move || {
        while let Ok(Cmd::Stop) = cmds.recv() {
            own.finish();
        }
    });
    if let Err(why) = waits {
        heard(problem(&why.to_string()));
    }
}
