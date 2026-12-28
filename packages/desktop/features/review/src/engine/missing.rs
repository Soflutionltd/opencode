//! The files of a review whose text is not there yet.
use super::*;

pub(super) fn missing_file_range(sr: &SessionReview) -> std::ops::Range<usize> {
    let len = sr.diffs.files().len();
    sr.diffs.only().map_or(0..len, |f| f..f.saturating_add(1).min(len))
}

pub(super) fn needs_file_text(sr: &SessionReview, f: usize) -> bool {
    let fd = &sr.diffs.files()[f];
    !sr.diffs.can_expand(f)
        && fd.status != FileStatus::Deleted
        && !fd.binary
        && !fd.hunks.is_empty()
        && (0..=fd.hunks.len()).any(|g| {
            let hidden = sr.diffs.hidden(f, g);
            hidden.is_some_and(|n| n > 0) || (hidden.is_none() && fd.status != FileStatus::Added)
        })
}

pub(super) fn count_missing_file_texts(sr: &SessionReview) -> usize {
    missing_file_range(sr).filter(|&f| needs_file_text(sr, f)).count()
}

pub(super) fn matches_server(sr: &SessionReview, server_base: &str) -> bool {
    sr.server_base.is_empty() || sr.server_base == server_base
}

pub(super) fn next_unblocked_file(sr: &SessionReview) -> Option<&str> {
    if sr.file_text_failures.is_budget_exhausted() {
        return None;
    }
    let files = sr.diffs.files();
    missing_file_range(sr)
        .find(|&f| needs_file_text(sr, f) && !sr.file_text_failures.is_blocked(f))
        .map(|f| files[f].path())
}

pub(super) fn first_missing_file_text<'a>(sr: &'a SessionReview, server_base: &str) -> Option<&'a str> {
    (sr.diffs.expand_mode() == ExpandMode::Expand && matches_server(sr, server_base))
        .then(|| next_unblocked_file(sr))
        .flatten()
}

pub(super) fn has_deferred_file_texts(review: &ReviewPane) -> bool {
    review.sessions.values().any(|sr| sr.file_text_failures.is_deferred())
}
