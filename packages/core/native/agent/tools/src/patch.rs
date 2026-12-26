//! Multi-file patches in the `*** Begin Patch` format.
use crate::{
    Ask, Call, Change, Failure, Output, Work, diff, files,
    path::{Kind, Root, Target, external},
    text::{BOM, composed, split_bom},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Input {
    patch_text: String,
}

#[derive(Debug, PartialEq)]
enum Action {
    Add(String),
    Delete,
    Update {
        to: Option<String>,
        chunks: Vec<Chunk>,
    },
}

#[derive(Debug, PartialEq)]
struct Hunk {
    path: String,
    action: Action,
}

#[derive(Debug, Default, PartialEq)]
struct Chunk {
    old: Vec<String>,
    new: Vec<String>,
    context: Option<String>,
    end_of_file: bool,
}

pub struct Patch {
    hunks: Vec<(Hunk, Target, Option<Target>)>,
}

impl Patch {
    pub fn open(root: &Root, input: Input) -> Result<Call, Failure> {
        if input.patch_text.is_empty() {
            return Err("patchText is required".into());
        }
        let hunks = parse(&input.patch_text)
            .map_err(|reason| format!("patch verification failed: {reason}"))?;
        if hunks.is_empty() {
            return Err("patch rejected: empty patch".into());
        }
        let hunks = hunks
            .into_iter()
            .map(|hunk| {
                let target = root.resolve(&hunk.path, Kind::File);
                let to = match &hunk.action {
                    Action::Update { to: Some(to), .. } => Some(root.resolve(to, Kind::File)),
                    _ => None,
                };
                (hunk, target, to)
            })
            .collect::<Vec<_>>();
        let targets = hunks
            .iter()
            .flat_map(|(_, target, to)| std::iter::once(target).chain(to))
            .collect::<Vec<_>>();
        Ok(Call {
            asks: Vec::from_iter(external(&targets)),
            work: Work::Patch(Self { hunks }),
        })
    }

    pub fn prepare(self) -> Result<Change, Failure> {
        let mut batch = files::Batch::default();
        // The text of each file after the hunks so far. `None` once it is removed.
        let mut state = HashMap::<PathBuf, Option<String>>::new();
        let mut resources = Vec::new();
        let mut records = Vec::new();
        let mut summary = vec!["Success. Updated the following files:".to_owned()];
        for (hunk, target, to) in self.hunks {
            let path = &target.absolute;
            let name = &target.resource;
            let failed = |reason: String| format!("patch verification failed: {reason}");
            let gone = "file does not exist".to_owned();
            if !resources.contains(name) {
                resources.push(name.clone());
            }
            let write = |path: &PathBuf, content: &str| files::Step::Write {
                path: path.clone(),
                content: content.into(),
            };
            match hunk.action {
                Action::Add(content) => {
                    if !state.contains_key(path) {
                        let bytes = files::current(path)
                            .map_err(|reason| failed(format!("Failed to add {name}: {reason}")))?
                            .map(|file| file.bytes);
                        batch.seen.push((path.clone(), bytes));
                    }
                    records.push(diff::file(name, "", split_bom(&content).1, "added"));
                    summary.push(format!("A {name}"));
                    batch.steps.push((write(path, &content), name.clone()));
                    state.insert(path.clone(), Some(content));
                }
                Action::Delete => {
                    let refused = |reason| failed(format!("Failed to delete {name}: {reason}"));
                    let before = match state.get(path) {
                        Some(None) => return Err(refused(gone)),
                        Some(Some(text)) => split_bom(text).1.to_owned(),
                        None => {
                            let file = files::current(path)
                                .map_err(refused)?
                                .ok_or_else(|| refused(gone))?;
                            batch.seen.push((path.clone(), Some(file.bytes)));
                            file.text
                        }
                    };
                    records.push(diff::file(name, &before, "", "deleted"));
                    summary.push(format!("D {name}"));
                    batch
                        .steps
                        .push((files::Step::Remove { path: path.clone() }, name.clone()));
                    state.insert(path.clone(), None);
                }
                Action::Update { chunks, .. } => {
                    let refused = |reason| {
                        failed(format!(
                            "Failed to read file to update {}: {reason}",
                            path.display()
                        ))
                    };
                    let original = match state.get(path) {
                        Some(None) => return Err(refused(gone)),
                        Some(Some(text)) => text.clone(),
                        None => {
                            let file = files::editable(path).map_err(refused)?;
                            batch.seen.push((path.clone(), Some(file.bytes)));
                            if file.bom {
                                format!("{BOM}{}", file.text)
                            } else {
                                file.text
                            }
                        }
                    };
                    let (marked, before) = split_bom(&original);
                    let derived = derive(&hunk.path, &chunks, before).map_err(failed)?;
                    let (inserted, after) = split_bom(&derived);
                    let content = if marked || inserted {
                        format!("{BOM}{after}")
                    } else {
                        after.to_owned()
                    };
                    let moved = to.filter(|to| to.absolute != *path);
                    let shown = moved.as_ref().map_or(name, |to| &to.resource);
                    records.push(diff::file(shown, before, after, "modified"));
                    summary.push(format!("M {shown}"));
                    let Some(to) = moved else {
                        batch.steps.push((write(path, &content), name.clone()));
                        state.insert(path.clone(), Some(content));
                        continue;
                    };
                    if !resources.contains(&to.resource) {
                        resources.push(to.resource.clone());
                    }
                    // Writing the new name of the same file, then removing the old one, would lose it.
                    if same_file(path, &to.absolute) {
                        batch
                            .steps
                            .push((write(path, &content), to.resource.clone()));
                        let rename = files::Step::Rename {
                            from: path.clone(),
                            to: to.absolute.clone(),
                        };
                        batch.steps.push((rename, to.resource.clone()));
                    } else {
                        if !state.contains_key(&to.absolute) {
                            let bytes = files::current(&to.absolute)
                                .map_err(|reason| {
                                    failed(format!("Failed to move to {}: {reason}", to.resource))
                                })?
                                .map(|file| file.bytes);
                            batch.seen.push((to.absolute.clone(), bytes));
                        }
                        batch
                            .steps
                            .push((write(&to.absolute, &content), to.resource.clone()));
                        batch
                            .steps
                            .push((files::Step::Remove { path: path.clone() }, name.clone()));
                    }
                    state.insert(path.clone(), None);
                    state.insert(to.absolute, Some(content));
                }
            }
        }
        let whole = records
            .iter()
            .filter_map(|record| record["patch"].as_str())
            .map(|patch| format!("{patch}\n"));
        let metadata = json!({"filepath":resources.join(", "),"diff":whole.collect::<String>(),"files":records});
        batch.output = Some(Output {
            text: summary.join("\n"),
            metadata: json!({"files":Value::Array(records)}),
            media: None,
        });
        Ok(Change {
            ask: Ask {
                action: "edit",
                resources,
                save: vec!["*".into()],
                metadata,
            },
            outcome: Ok(batch),
        })
    }
}

/// Two names of one regular file, as on a disk that ignores case.
fn same_file(from: &std::path::Path, to: &std::path::Path) -> bool {
    from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase()
        && std::fs::symlink_metadata(from).is_ok_and(|info| info.is_file())
        && std::fs::symlink_metadata(to).is_ok()
}

fn heredoc(text: &str) -> Option<&str> {
    let rest = text
        .strip_prefix("cat")
        .map_or(text, str::trim_start)
        .strip_prefix("<<")?;
    let (head, body) = rest.split_once('\n')?;
    let head = head.trim_end();
    let word = ['\'', '"']
        .iter()
        .find_map(|quote| head.strip_prefix(*quote)?.strip_suffix(*quote))
        .unwrap_or(head);
    let valid = !word.is_empty()
        && word
            .chars()
            .all(|letter| letter.is_ascii_alphanumeric() || letter == '_');
    let (body, last) = body.trim_end().rsplit_once('\n')?;
    (valid && last == word).then_some(body)
}

fn boundary(line: &str) -> bool {
    line == "*** End Patch"
        || ["*** Add File: ", "*** Delete File: ", "*** Update File: "]
            .iter()
            .any(|header| line.starts_with(header))
}

fn invalid(at: usize, reason: &str) -> String {
    format!("Invalid hunk at line {}: {reason}", at + 1)
}

fn header(at: usize, line: &str) -> String {
    invalid(
        at,
        &format!(
            "'{line}' is not a valid hunk header. Valid hunk headers: '*** Add File: {{path}}', '*** Delete File: {{path}}', '*** Update File: {{path}}'"
        ),
    )
}

fn parse(patch: &str) -> Result<Vec<Hunk>, String> {
    let text = patch.trim();
    let lines = heredoc(text)
        .unwrap_or(text)
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect::<Vec<_>>();
    let end = lines.len() - 1;
    if lines[0].trim() != "*** Begin Patch" {
        return Err("The first line of the patch must be '*** Begin Patch'".into());
    }
    if end == 0 || lines[end].trim() != "*** End Patch" {
        return Err("The last line of the patch must be '*** End Patch'".into());
    }
    let mut hunks = Vec::new();
    let mut at = 1;
    while at < end {
        let line = lines[at].trim();
        if at == 1
            && line
                .strip_prefix("*** Environment ID:")
                .is_some_and(|id| !id.trim().is_empty())
        {
            at += 1;
            continue;
        }
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            let path = path.trim();
            let mut content = String::new();
            at += 1;
            while at < end && !boundary(lines[at].trim()) {
                let Some(added) = lines[at].strip_prefix('+') else {
                    let line = lines[at].trim();
                    return Err(invalid(
                        at,
                        &format!(
                            "Invalid Add File line for '{path}': expected a line starting with '+', got '{line}'"
                        ),
                    ));
                };
                content.push_str(added);
                content.push('\n');
                at += 1;
            }
            hunks.push(Hunk {
                path: path.into(),
                action: Action::Add(content),
            });
            continue;
        }
        if let Some(path) = line.strip_prefix("*** Delete File: ") {
            let path = path.trim();
            let next = lines[at + 1].trim();
            if at + 1 < end && !boundary(next) {
                if next.starts_with("*** ") {
                    return Err(header(at + 1, next));
                }
                return Err(invalid(
                    at + 1,
                    &format!(
                        "Unexpected line after Delete File '{path}': '{next}'. Delete hunks do not contain body lines"
                    ),
                ));
            }
            hunks.push(Hunk {
                path: path.into(),
                action: Action::Delete,
            });
            at += 1;
            continue;
        }
        let Some(path) = line.strip_prefix("*** Update File: ") else {
            return Err(header(at, line));
        };
        let path = path.trim();
        let mut next = at + 1;
        while lines[next].trim_end() == "*** End of File" {
            next += 1;
        }
        let moved = lines[next].trim_end();
        let to = if moved == "*** Move to:" {
            Some("")
        } else {
            moved.strip_prefix("*** Move to: ")
        };
        if let Some(to) = to {
            if to.trim().is_empty() {
                return Err(invalid(
                    next,
                    &format!("Move destination for '{path}' must not be empty"),
                ));
            }
            next += 1;
        }
        let (chunks, after) = update(&lines, next, end, path, at)?;
        let to = to.map(|to| to.trim().to_owned());
        hunks.push(Hunk {
            path: path.into(),
            action: Action::Update { to, chunks },
        });
        at = after;
    }
    Ok(hunks)
}

fn update(
    lines: &[&str],
    start: usize,
    end: usize,
    path: &str,
    hunk: usize,
) -> Result<(Vec<Chunk>, usize), String> {
    let unexpected = |line: &str| {
        format!(
            "Unexpected line found in update hunk: '{line}'. Every line should start with ' ' (context line), '+' (added line), or '-' (removed line)"
        )
    };
    let marker = |line: &str| {
        format!("Expected update hunk to start with a @@ context marker, got: '{line}'")
    };
    let empty = |chunk: &Chunk| chunk.old.is_empty() && chunk.new.is_empty();
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut at = start;
    let mut ended = false;
    while at < end {
        let line = lines[at];
        let trimmed = line.trim_end();
        let opens = trimmed == "@@" || trimmed.starts_with("@@ ");
        if ended {
            if trimmed.is_empty() {
                at += 1;
                continue;
            }
            if !opens {
                if boundary(trimmed) {
                    break;
                }
                return Err(invalid(at, &marker(line)));
            }
            ended = false;
        }
        if trimmed == "*** End of File" {
            if let Some(chunk) = chunks.last_mut() {
                if empty(chunk) {
                    return Err(invalid(at, "Update hunk does not contain any lines"));
                }
                chunk.end_of_file = true;
                ended = true;
            }
            at += 1;
            continue;
        }
        if boundary(trimmed) {
            break;
        }
        if opens {
            if chunks.last().is_some_and(empty) {
                return Err(invalid(at, &unexpected(line)));
            }
            let context = trimmed.strip_prefix("@@ ").map(str::to_owned);
            chunks.push(Chunk {
                context,
                ..Chunk::default()
            });
            at += 1;
            continue;
        }
        if chunks.is_empty() {
            chunks.push(Chunk::default());
        }
        let Some(chunk) = chunks.last_mut() else {
            break;
        };
        match line.split_at_checked(1) {
            None if line.is_empty() => {
                chunk.old.push(String::new());
                chunk.new.push(String::new());
            }
            Some((" ", rest)) => {
                chunk.old.push(rest.into());
                chunk.new.push(rest.into());
            }
            Some(("-", rest)) => chunk.old.push(rest.into()),
            Some(("+", rest)) => chunk.new.push(rest.into()),
            _ => {
                let reason = if empty(chunk) {
                    unexpected(line)
                } else {
                    marker(line)
                };
                return Err(invalid(at, &reason));
            }
        }
        at += 1;
    }
    match chunks.last() {
        None => Err(invalid(
            hunk,
            &format!("Update file hunk for path '{path}' is empty"),
        )),
        Some(last) if empty(last) => {
            let line = lines[at].trim();
            let reason = if line == "*** End Patch" {
                "Update hunk does not contain any lines".into()
            } else {
                unexpected(line)
            };
            Err(invalid(at, &reason))
        }
        Some(_) => Ok((chunks, at)),
    }
}

fn derive(path: &str, chunks: &[Chunk], source: &str) -> Result<String, String> {
    let mut lines = source.split('\n').collect::<Vec<_>>();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let mut edits: Vec<(usize, usize, &[String])> = Vec::new();
    let mut from = 0;
    for chunk in chunks {
        if let Some(context) = chunk.context.as_ref().filter(|context| !context.is_empty()) {
            let found = seek(&lines, std::slice::from_ref(context), from, false)
                .ok_or_else(|| format!("Failed to find context '{context}' in {path}"))?;
            from = found + 1;
        }
        if chunk.old.is_empty() {
            edits.push((lines.len(), 0, &chunk.new));
            continue;
        }
        let (mut old, mut new) = (&chunk.old[..], &chunk.new[..]);
        let mut found = seek(&lines, old, from, chunk.end_of_file);
        if found.is_none()
            && let Some((last, rest)) = old.split_last()
            && last.is_empty()
        {
            old = rest;
            new = match new.split_last() {
                Some((last, rest)) if last.is_empty() => rest,
                _ => new,
            };
            found = seek(&lines, old, from, chunk.end_of_file);
        }
        let Some(found) = found else {
            if chunk.old.iter().all(String::is_empty) {
                return Err(match chunk.old.len() {
                    1 => format!("Failed to find an expected blank line in {path}"),
                    count => format!("Failed to find {count} consecutive blank lines in {path}"),
                });
            }
            return Err(format!(
                "Failed to find expected lines in {path}:\n{}",
                chunk.old.join("\n")
            ));
        };
        edits.push((found, old.len(), new));
        from = found + old.len();
    }
    edits.sort_by_key(|edit| edit.0);
    for (start, remove, insert) in edits.into_iter().rev() {
        lines.splice(start..start + remove, insert.iter().map(String::as_str));
    }
    // The split removed the file's last newline.
    lines.push("");
    Ok(lines.join("\n"))
}

/// Tries exact lines first, then ignores trailing space, all outer space, and typography.
fn seek(lines: &[&str], pattern: &[String], start: usize, end_of_file: bool) -> Option<usize> {
    let last = lines
        .len()
        .checked_sub(pattern.len())
        .filter(|last| *last >= start && !pattern.is_empty())?;
    let first = if end_of_file { last } else { start };
    let find = |same: &dyn Fn(&str, &str) -> bool| {
        (first..=last).find(|at| {
            pattern
                .iter()
                .zip(&lines[*at..])
                .all(|(wanted, line)| same(line, wanted))
        })
    };
    find(&|a, b| a == b)
        .or_else(|| find(&|a, b| a.trim_end() == b.trim_end()))
        .or_else(|| find(&|a, b| a.trim() == b.trim()))
        .or_else(|| find(&|a, b| composed(a.trim()) == composed(b.trim())))
}
