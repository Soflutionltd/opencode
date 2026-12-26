//! Text comparisons shared by the edit and patch tools.
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub const BOM: char = '\u{feff}';

/// One character in, one character out, so positions stay aligned with the source.
pub fn plain(letter: char) -> char {
    match letter {
        '‘' | '’' | '‚' | '‛' => '\'',
        '“' | '”' | '„' | '‟' => '"',
        '‐' | '‑' | '‒' | '–' | '—' | '―' | '−' => '-',
        '\u{a0}' | '\u{2002}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}' => ' ',
        letter => letter,
    }
}

pub fn plain_text(text: &str) -> String {
    text.chars().map(plain).collect()
}

/// Letters without their accents.
pub fn letters(text: &str) -> impl Iterator<Item = char> {
    text.nfd().filter(|letter| !is_combining_mark(*letter))
}

pub fn composed(text: &str) -> String {
    text.nfc().map(plain).collect()
}

/// A leading byte order mark, and the text after it.
pub fn split_bom(text: &str) -> (bool, &str) {
    match text.strip_prefix(BOM) {
        Some(rest) => (true, rest),
        None => (false, text),
    }
}

pub fn join_bom(bom: bool, text: &str) -> String {
    let (_, text) = split_bom(text);
    if bom {
        format!("{BOM}{text}")
    } else {
        text.to_owned()
    }
}
