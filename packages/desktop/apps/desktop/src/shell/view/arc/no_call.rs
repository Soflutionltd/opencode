//! Only a Mac listens and speaks by itself: elsewhere there is no voice call.
use super::*;

pub(crate) fn offered(_: &App) -> bool {
    false
}

pub(crate) fn on(_: &App) -> bool {
    false
}

pub(crate) fn stamp(_: &App) -> u64 {
    0
}

pub(crate) fn placeholder() -> &'static str {
    ""
}

pub(crate) fn button(_: &Pal) -> El {
    el()
}

pub(crate) fn tray(_: &App, _: &Pal) -> Option<El> {
    None
}
