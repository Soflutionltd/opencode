//! Compiled patterns, kept for the life of the process, and the whitespace JavaScript recognizes.
use regex::{Captures, Regex};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, PoisonError},
};

/// Only constant patterns get in, so this stays small and every pattern is known to compile.
static COMPILED: LazyLock<Mutex<HashMap<(usize, usize), &'static Regex>>> =
    LazyLock::new(Default::default);

fn compiled(pattern: &'static str) -> &'static Regex {
    let key = (pattern.as_ptr() as usize, pattern.len());
    COMPILED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(key)
        .or_insert_with(|| Box::leak(Box::new(Regex::new(pattern).expect("a constant pattern"))))
}

pub fn found(pattern: &'static str, text: &str) -> bool {
    compiled(pattern).is_match(text)
}

pub fn matched<'t>(pattern: &'static str, text: &'t str) -> Option<Captures<'t>> {
    compiled(pattern).captures(text)
}

pub fn space(letter: char) -> bool {
    letter == '\u{feff}' || (letter != '\u{85}' && letter.is_whitespace())
}

pub fn trim(text: &str) -> &str {
    text.trim_matches(space)
}
