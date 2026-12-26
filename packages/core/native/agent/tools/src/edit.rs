//! Whole-file writes and exact replacements.
use crate::{
    Ask, Call, Change, Failure, Output, Work, diff, files,
    path::{Kind, Root, Target, external},
    text::{BOM, join_bom, plain, plain_text, split_bom},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, ops::Range};

fn change(target: &Target, diff: Option<&Value>, outcome: Result<files::Batch, Failure>) -> Change {
    let metadata = diff.map_or_else(|| json!({}), |diff| json!({"files":[diff]}));
    Change {
        ask: Ask {
            action: "edit",
            resources: vec![target.resource.clone()],
            save: vec!["*".into()],
            metadata,
        },
        outcome,
    }
}

fn replace(
    target: &Target,
    seen: Option<Vec<u8>>,
    content: String,
    text: String,
    diff: Value,
) -> files::Batch {
    files::Batch {
        seen: vec![(target.absolute.clone(), seen)],
        steps: vec![(
            files::Step::Write {
                path: target.absolute.clone(),
                content,
            },
            target.resource.clone(),
        )],
        output: Some(Output {
            text,
            metadata: json!({"files":[diff]}),
            media: None,
        }),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteInput {
    path: String,
    content: String,
}

pub struct Write {
    input: WriteInput,
    target: Target,
}

impl Write {
    pub fn open(root: &Root, input: WriteInput) -> Call {
        let target = root.resolve(&input.path, Kind::File);
        Call {
            asks: Vec::from_iter(external(&[&target])),
            work: Work::Write(Self { input, target }),
        }
    }

    pub fn prepare(self) -> Result<Change, Failure> {
        let Self { input, target } = self;
        let current = files::current(&target.absolute)
            .map_err(|reason| format!("Unable to write {}: {reason}", input.path))?;
        let (marked, body) = split_bom(&input.content);
        let (before, bom, seen, verb, status) = match current {
            Some(file) => (
                file.text,
                file.bom || marked,
                Some(file.bytes),
                "Wrote",
                "modified",
            ),
            None => (String::new(), marked, None, "Created", "added"),
        };
        let diff = diff::file(&target.resource, &before, body, status);
        let text = format!("{verb} file successfully: {}", target.resource);
        let batch = replace(&target, seen, join_bom(bom, body), text, diff.clone());
        Ok(change(&target, Some(&diff), Ok(batch)))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct EditInput {
    path: String,
    old_string: String,
    new_string: String,
    #[serde(default)]
    replace_all: bool,
}

pub struct Edit {
    input: EditInput,
    target: Target,
}

impl Edit {
    pub fn open(root: &Root, input: EditInput) -> Result<Call, Failure> {
        if input.old_string == input.new_string {
            return Err("No changes to apply: oldString and newString are identical.".into());
        }
        if input.old_string.is_empty() {
            return Err(
                "oldString must not be empty. Use write to create or overwrite a file.".into(),
            );
        }
        let target = root.resolve(&input.path, Kind::File);
        Ok(Call {
            asks: Vec::from_iter(external(&[&target])),
            work: Work::Edit(Self { input, target }),
        })
    }

    pub fn prepare(self, readable: impl Fn(&str) -> bool) -> Result<Change, Failure> {
        let Self { input, target } = self;
        let path = &input.path;
        let file = files::editable(&target.absolute).map_err(|reason| match reason.as_str() {
            "file does not exist" => format!("File not found: {path}"),
            "path is a directory" => format!("Path is a directory, not a file: {path}"),
            _ => format!("Unable to edit {path}: {reason}"),
        })?;
        let source = &file.text;
        let endings = input.old_string.replace('\r', "") == input.new_string.replace('\r', "");
        let edits = if endings {
            source
                .match_indices(&input.old_string)
                .map(|(start, found)| (start..start + found.len(), input.new_string.clone()))
                .collect()
        } else {
            matches(source, &input.old_string, &input.new_string)
        };
        // What was found must wait for approval of the edit, or a denied edit would disclose it.
        let count = edits.len();
        if count == 0 {
            let hint = readable(&target.resource)
                .then(|| hint(source, &input.old_string, &input.new_string))
                .flatten()
                .map_or_else(String::new, |hint| format!("\n\n{hint}"));
            let reason = format!(
                "Could not find oldString in {path}. It must match exactly, including whitespace and indentation.{hint}"
            );
            return Ok(change(&target, None, Err(reason)));
        }
        if count > 1 && !input.replace_all {
            let reason = format!(
                "Found {count} matches for oldString, but expected exactly one. Add more surrounding context to make oldString unique, or set replaceAll to true to replace every occurrence."
            );
            return Ok(change(&target, None, Err(reason)));
        }
        let mut replaced = String::with_capacity(source.len());
        let mut end = 0;
        for (range, text) in edits {
            replaced.push_str(&source[end..range.start]);
            replaced.push_str(&text);
            end = range.end;
        }
        replaced.push_str(&source[end..]);
        if replaced == *source {
            let reason = if endings {
                format!("No changes to apply: {path} already has those line endings.")
            } else {
                format!(
                    "No changes to apply: the edit leaves {path} unchanged. Line endings follow the file; to change them, write \\r explicitly in oldString or newString."
                )
            };
            return Ok(change(&target, None, Err(reason)));
        }
        let diff = diff::file(&target.resource, source, &replaced, "modified");
        let text = format!(
            "Edited {} ({count} replacement{})",
            target.resource,
            if count == 1 { "" } else { "s" }
        );
        let content = if file.bom {
            format!("{BOM}{replaced}")
        } else {
            replaced
        };
        let batch = replace(&target, Some(file.bytes), content, text, diff.clone());
        Ok(change(&target, Some(&diff), Ok(batch)))
    }
}

/// Matches against the LF view the read tool shows, then maps positions back to the source.
fn matches(source: &str, old: &str, new: &str) -> Vec<(Range<usize>, String)> {
    let view = source.replace("\r\n", "\n");
    let search = old.replace("\r\n", "\n");
    let replacement = new.replace("\r\n", "\n");
    let mut found = view
        .match_indices(&search)
        .map(|(start, text)| start..start + text.len())
        .collect::<Vec<_>>();
    if found.is_empty() {
        found = lookalikes(&view, &search);
    }
    if found.is_empty() {
        found = trailing(&view, &search);
    }
    if view.len() == source.len() {
        return found
            .into_iter()
            .map(|range| (range, replacement.clone()))
            .collect();
    }
    let removed = source
        .match_indices("\r\n")
        .enumerate()
        .map(|(index, (at, _))| at - index)
        .collect::<Vec<_>>();
    let original = |at: usize| at + removed.partition_point(|&position| position < at);
    let ending = dominant(source, "\n");
    found
        .into_iter()
        .map(|range| {
            let range = original(range.start)..original(range.end);
            let region = &source[range.clone()];
            let text = with_endings(region, &replacement, dominant(region, ending));
            (range, text)
        })
        .collect()
}

/// Exact matches once typographic quotes, dashes and spaces are read as their plain forms.
fn lookalikes(view: &str, search: &str) -> Vec<Range<usize>> {
    let mut starts = Vec::with_capacity(view.len() + 1);
    let mut normal = String::with_capacity(view.len());
    for (at, letter) in view.char_indices() {
        let letter = plain(letter);
        starts.extend(std::iter::repeat_n(at, letter.len_utf8()));
        normal.push(letter);
    }
    starts.push(view.len());
    normal
        .match_indices(&plain_text(search))
        .map(|(start, text)| starts[start]..starts[start + text.len()])
        .collect()
}

/// Whole lines that match apart from trailing whitespace.
fn trailing(view: &str, search: &str) -> Vec<Range<usize>> {
    let key = |line: &str| plain_text(line.trim_end());
    let closed = search.ends_with('\n');
    let expected = search
        .strip_suffix('\n')
        .unwrap_or(search)
        .split('\n')
        .map(key)
        .collect::<Vec<_>>();
    let mut start = 0;
    let lines = view
        .split_inclusive('\n')
        .map(|line| {
            let at = start;
            start += line.len();
            (at, line, key(line))
        })
        .collect::<Vec<_>>();
    let mut found: Vec<Range<usize>> = Vec::new();
    for window in lines.windows(expected.len()) {
        let (Some(first), Some(last)) = (window.first(), window.last()) else {
            continue;
        };
        if !window
            .iter()
            .zip(&expected)
            .all(|(line, expected)| line.2 == *expected)
            || (closed && !last.1.ends_with('\n'))
            || found.last().is_some_and(|previous| previous.end > first.0)
        {
            continue;
        }
        let text = last.1.strip_suffix('\n').unwrap_or(last.1);
        let text = text.strip_suffix('\r').unwrap_or(text);
        found.push(first.0..last.0 + if closed { last.1.len() } else { text.len() });
    }
    found
}

fn dominant<'a>(text: &str, fallback: &'a str) -> &'a str {
    let pairs = text.matches("\r\n").count();
    let single = text.matches('\n').count() - pairs;
    match pairs.cmp(&single) {
        std::cmp::Ordering::Equal => fallback,
        std::cmp::Ordering::Greater => "\r\n",
        std::cmp::Ordering::Less => "\n",
    }
}

/// Joins the replacement's lines with the endings of the lines they keep or take the place of.
fn with_endings(region: &str, replacement: &str, fallback: &str) -> String {
    if !region.contains('\n') {
        return replacement.replace('\n', fallback);
    }
    let split = |line: &str| match line.strip_suffix('\n') {
        Some(line) if line.ends_with('\r') => (line[..line.len() - 1].to_owned(), Some("\r\n")),
        Some(line) => (line.to_owned(), Some("\n")),
        None => (line.to_owned(), None),
    };
    let mut before = region.split_inclusive('\n').map(split).collect::<Vec<_>>();
    if region.ends_with('\n') {
        before.push((String::new(), None));
    }
    // One kind of ending needs no alignment.
    if before
        .iter()
        .all(|(_, ending)| ending.is_none_or(|ending| ending == fallback))
    {
        return replacement.replace('\n', fallback);
    }
    let after = replacement.split('\n').collect::<Vec<_>>();
    let key = |line: &str| plain_text(line.trim_end());
    let sources = align(
        &before.iter().map(|(line, _)| key(line)).collect::<Vec<_>>(),
        &after.iter().map(|line| key(line)).collect::<Vec<_>>(),
    );
    let mut text = String::new();
    for (index, line) in after.iter().enumerate() {
        text.push_str(line);
        if index + 1 < after.len() {
            text.push_str(
                sources[index]
                    .and_then(|source| before[source].1)
                    .unwrap_or(fallback),
            );
        }
    }
    text
}

/// For each new line, the old line it keeps in the longest common subsequence or, between kept
/// lines, the one it takes the place of.
fn align(before: &[String], after: &[String]) -> Vec<Option<usize>> {
    let width = after.len() + 1;
    let mut table = vec![0u32; (before.len() + 1) * width];
    for (old, line) in before.iter().enumerate().rev() {
        for (new, other) in after.iter().enumerate().rev() {
            let at = old * width + new;
            table[at] = if line == other {
                table[at + width + 1] + 1
            } else {
                table[at + width].max(table[at + 1])
            };
        }
    }
    let mut result = vec![None; after.len()];
    let (mut old, mut new) = (0, 0);
    // Where the current run of changed lines started on each side.
    let mut gap = (0, 0);
    let fill = |result: &mut Vec<Option<usize>>, gap: (usize, usize), old: usize, new: usize| {
        for (source, line) in (gap.0..old).zip(gap.1..new) {
            result[line] = Some(source);
        }
    };
    while old < before.len() && new < after.len() {
        if before[old] == after[new] {
            fill(&mut result, gap, old, new);
            result[new] = Some(old);
            (old, new) = (old + 1, new + 1);
            gap = (old, new);
        } else if table[(old + 1) * width + new] >= table[old * width + new + 1] {
            old += 1;
        } else {
            new += 1;
        }
    }
    fill(&mut result, gap, before.len(), after.len());
    result
}

/// Helps the next attempt succeed without another read. Only lines that matched are shown.
fn hint(source: &str, old: &str, new: &str) -> Option<String> {
    const LINES: usize = 12;
    const LENGTH: usize = 200;
    let view = source.replace("\r\n", "\n");
    let replacement = new.replace("\r\n", "\n");
    if replacement.trim().chars().count() >= 20
        && plain_text(&view).contains(&plain_text(&replacement))
    {
        return Some(
            "newString is already in the file, so this edit may already be applied.".into(),
        );
    }
    let key = |line: &str| {
        plain_text(line)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let distinct = |line: &str| line.chars().any(char::is_alphanumeric);
    let lines = view.split('\n').collect::<Vec<_>>();
    let keys = lines.iter().map(|line| key(line)).collect::<Vec<_>>();
    let search = old
        .replace("\r\n", "\n")
        .split('\n')
        .map(key)
        .collect::<Vec<_>>();
    let mut positions = HashMap::<&str, Vec<usize>>::new();
    for (index, line) in keys.iter().enumerate().filter(|(_, line)| distinct(line)) {
        positions.entry(line).or_default().push(index);
    }
    // Each matching line votes for where the text would start. The first best start wins.
    let mut votes = HashMap::<isize, usize>::new();
    let mut order = Vec::new();
    let mut wanted = 0;
    for (offset, line) in search.iter().enumerate().filter(|(_, line)| distinct(line)) {
        wanted += 1;
        for &index in positions.get(line.as_str()).into_iter().flatten() {
            let start = index as isize - offset as isize;
            let count = votes.entry(start).or_default();
            if *count == 0 {
                order.push(start);
            }
            *count += 1;
        }
    }
    let start = order.into_iter().rev().max_by_key(|start| votes[start])?;
    if votes[&start] * 2 < wanted {
        return None;
    }
    let matched = search
        .iter()
        .enumerate()
        .filter_map(|(offset, line)| {
            let index = usize::try_from(start + offset as isize).ok()?;
            (!line.is_empty() && keys.get(index) == Some(line)).then_some(index)
        })
        .collect::<Vec<_>>();
    let from = *matched.first()?;
    let to = (matched.last()? + 1).min(from + LINES);
    let mut out = vec!["The closest lines in the file:".to_owned()];
    out.extend(lines[from..to].iter().enumerate().map(|(index, line)| {
        let cut = line.char_indices().nth(LENGTH).map(|(at, _)| at);
        let line = cut.map_or_else(|| (*line).to_owned(), |at| format!("{}…", &line[..at]));
        format!("{}: {line}", from + index + 1)
    }));
    Some(out.join("\n"))
}
