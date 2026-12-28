//! Key presses sent to one process.

use crate::text::Reference;
use core_foundation::base::{CFType, TCFType};
use std::thread::sleep;
use std::time::Duration;

const SHIFT: u64 = 1 << 17;
const CONTROL: u64 = 1 << 18;
const OPTION: u64 = 1 << 19;
const COMMAND: u64 = 1 << 20;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreateKeyboardEvent(source: Reference, code: u16, down: bool) -> Reference;
    fn CGEventKeyboardSetUnicodeString(event: Reference, length: usize, text: *const u16);
    fn CGEventSetFlags(event: Reference, flags: u64);
    fn CGEventPostToPid(pid: i32, event: Reference);
}

#[derive(Debug, PartialEq, Eq)]
pub struct Chord {
    pub command: bool,
    /// Lowercase. `None` for a key that writes nothing.
    pub letter: Option<char>,
    code: u16,
    flags: u64,
}

impl Chord {
    /// The marks of a menu shortcut: Shift, Option and Control as bits, Command being implied.
    pub fn marks(&self) -> i64 {
        [(SHIFT, 1), (OPTION, 2), (CONTROL, 4)].iter().filter(|(flag, _)| self.flags & flag != 0).map(|(_, bit)| bit).sum()
    }
}

/// Codes by place on a US keyboard.
const LETTERS: [(char, u16); 47] = [
    ('a', 0), ('s', 1), ('d', 2), ('f', 3), ('h', 4), ('g', 5), ('z', 6), ('x', 7), ('c', 8), ('v', 9), ('b', 11), ('q', 12),
    ('w', 13), ('e', 14), ('r', 15), ('y', 16), ('t', 17), ('1', 18), ('2', 19), ('3', 20), ('4', 21), ('6', 22), ('5', 23),
    ('=', 24), ('9', 25), ('7', 26), ('-', 27), ('8', 28), ('0', 29), (']', 30), ('o', 31), ('u', 32), ('[', 33), ('i', 34),
    ('p', 35), ('l', 37), ('j', 38), ('\'', 39), ('k', 40), (';', 41), ('\\', 42), (',', 43), ('/', 44), ('n', 45), ('m', 46),
    ('.', 47), ('`', 50),
];

/// A chord such as `cmd+shift+s`, `return` or `down`.
pub fn parse(chord: &str) -> Result<Chord, String> {
    let mut flags = 0;
    let mut own = None;
    let chord = chord.trim().to_lowercase();
    // A plus sign is a key too.
    let (rest, plus) = chord.strip_suffix("++").map_or((chord.as_str(), chord == "+"), |rest| (rest, true));
    for part in rest.split('+').map(str::trim).filter(|part| !part.is_empty()) {
        let flag = match part {
            "cmd" | "command" | "meta" | "super" => COMMAND,
            "shift" => SHIFT,
            "alt" | "option" | "opt" => OPTION,
            "ctrl" | "control" => CONTROL,
            _ => 0,
        };
        if flag != 0 {
            flags |= flag;
        } else if own.replace(part).is_some() {
            return Err(format!("{chord:?} names two keys. Send them one after the other."));
        }
    }
    let own = if plus { "+" } else { own.ok_or_else(|| format!("{chord:?} names no key."))? };
    let named = match own {
        "return" | "enter" => 36,
        "tab" => 48,
        "space" => 49,
        "delete" | "backspace" => 51,
        "escape" | "esc" => 53,
        "forwarddelete" => 117,
        "home" => 115,
        "end" => 119,
        "pageup" => 116,
        "pagedown" => 121,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        _ => u16::MAX,
    };
    let command = flags & COMMAND != 0;
    if named != u16::MAX {
        return Ok(Chord { command, letter: None, code: named, flags });
    }
    let mut letters = own.chars();
    let (Some(letter), None) = (letters.next(), letters.next()) else {
        return Err(format!("No key {own:?}. Use a character, return, tab, space, delete, escape, home, end, pageup, pagedown or an arrow."));
    };
    let code = LETTERS.iter().find(|(own, _)| *own == letter).map_or(0, |(_, code)| *code);
    Ok(Chord { command, letter: Some(letter), code, flags })
}

fn send(pid: i32, code: u16, flags: u64, text: Option<&[u16]>) {
    for down in [true, false] {
        // SAFETY: no source is needed; the result is null or an owned event.
        let event = unsafe { CGEventCreateKeyboardEvent(std::ptr::null(), code, down) };
        if event.is_null() {
            return;
        }
        // SAFETY: non-null and owned, see above.
        let event = unsafe { CFType::wrap_under_create_rule(event) };
        // SAFETY: the event and the text are live. It goes to this process only.
        unsafe {
            CGEventSetFlags(event.as_CFTypeRef(), flags);
            if let Some(text) = text {
                CGEventKeyboardSetUnicodeString(event.as_CFTypeRef(), text.len(), text.as_ptr());
            }
            CGEventPostToPid(pid, event.as_CFTypeRef());
        }
        sleep(Duration::from_millis(8));
    }
}

pub fn press(pid: i32, chord: &Chord) {
    let text = chord.letter.map(|letter| {
        let upper = chord.flags & SHIFT != 0;
        let text = if upper { letter.to_uppercase().to_string() } else { letter.to_string() };
        text.encode_utf16().collect::<Vec<_>>()
    });
    send(pid, chord.code, chord.flags, text.as_deref());
}

/// Types text whatever the keyboard. Line ends are the Return key.
pub fn write(pid: i32, words: &str) {
    for (index, line) in words.split('\n').enumerate() {
        if index > 0 {
            send(pid, 36, 0, None);
        }
        let line: Vec<u16> = line.encode_utf16().collect();
        if !line.is_empty() {
            send(pid, 0, 0, Some(&line));
        }
    }
}
