//! The change record the desktop draws: a unified patch with four lines of context.
use serde_json::{Value, json};
use similar::{ChangeTag, TextDiff};
use std::fmt::Write;

/// Past this much work the diff turns approximate, which only makes the patch longer.
const DEADLINE: std::time::Duration = std::time::Duration::from_secs(2);

pub fn file(name: &str, before: &str, after: &str, status: &str) -> Value {
    let mut patch = format!(
        "Index: {name}\n{}\n--- {name}\n+++ {name}\n",
        "=".repeat(67)
    );
    let (mut additions, mut deletions) = (0, 0);
    // Only a newline ends a line: a lone carriage return is text.
    let old = before.split_inclusive('\n').collect::<Vec<_>>();
    let new = after.split_inclusive('\n').collect::<Vec<_>>();
    let diff = TextDiff::configure()
        .timeout(DEADLINE)
        .diff_slices(&old, &new);
    for group in diff.grouped_ops(4) {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        let old = first.old_range().start..last.old_range().end;
        let new = first.new_range().start..last.new_range().end;
        let start = |range: &std::ops::Range<usize>| range.start + usize::from(!range.is_empty());
        let _ = writeln!(
            patch,
            "@@ -{},{} +{},{} @@",
            start(&old),
            old.len(),
            start(&new),
            new.len()
        );
        for change in group.iter().flat_map(|op| diff.iter_changes(op)) {
            let sign = match change.tag() {
                ChangeTag::Delete => {
                    deletions += 1;
                    '-'
                }
                ChangeTag::Insert => {
                    additions += 1;
                    '+'
                }
                ChangeTag::Equal => ' ',
            };
            let line = change.value();
            let _ = writeln!(patch, "{sign}{}", line.strip_suffix('\n').unwrap_or(line));
            if !line.ends_with('\n') {
                patch.push_str("\\ No newline at end of file\n");
            }
        }
    }
    json!({"file":name,"patch":patch,"status":status,"additions":additions,"deletions":deletions})
}
