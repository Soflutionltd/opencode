//! File and content search with ripgrep's own libraries, so no binary has to be found or started.
use crate::{
    Ask, Call, Failure, Output, Work,
    path::{Kind, Root, Target, external},
};
use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkMatch};
use ignore::{
    WalkBuilder, WalkState,
    overrides::{Override, OverrideBuilder},
};
use serde::Deserialize;
use serde_json::json;
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const LIMIT: usize = 100;
const MAX_BYTES: usize = 50 * 1024;
const MAX_CHARS: usize = 2000;
const MAX_SUBMATCHES: usize = 100;
const TIMEOUT: Duration = Duration::from_secs(30);

fn filters(folder: &Path, globs: &[&str], label: &str) -> Result<Override, Failure> {
    let failed = |error: ignore::Error| {
        let reason = error.to_string();
        format!(
            "Invalid glob in {label} {}",
            reason
                .strip_prefix("error parsing glob ")
                .unwrap_or(&reason)
        )
    };
    let mut builder = OverrideBuilder::new(folder);
    for glob in globs.iter().chain(&["!**/.git/**"]) {
        builder.add(glob).map_err(failed)?;
    }
    builder.build().map_err(failed)
}

/// Follows the same ignore files as `rg --no-config`.
fn walker(folder: &Path, filters: Override, hidden: bool) -> WalkBuilder {
    let mut walk = WalkBuilder::new(folder);
    walk.hidden(!hidden)
        .overrides(filters)
        .add_custom_ignore_filename(".rgignore");
    walk
}

/// The files under a folder that no ignore file leaves out, in no order.
pub fn names(
    folder: &Path,
    skipped: &[&str],
    limit: usize,
    stopped: &(dyn Fn() -> bool + Sync),
) -> Vec<String> {
    let globs = skipped.iter().map(|name| format!("!/{name}/**"));
    let globs = globs.collect::<Vec<_>>();
    let globs = globs.iter().map(String::as_str).collect::<Vec<_>>();
    let Ok(filters) = filters(folder, &globs, "skipped") else {
        return vec![];
    };
    let found = Mutex::new(Vec::new());
    walker(folder, filters, true).build_parallel().run(|| {
        let found = &found;
        Box::new(move |entry| {
            if stopped() {
                return WalkState::Quit;
            }
            let Ok(entry) = entry else {
                return WalkState::Continue;
            };
            if entry.file_type().is_some_and(|kind| kind.is_file())
                && let Ok(inside) = entry.path().strip_prefix(folder)
            {
                let mut found = found.lock().unwrap_or_else(PoisonError::into_inner);
                if found.len() >= limit {
                    return WalkState::Quit;
                }
                found.push(crate::path::show(inside));
            }
            WalkState::Continue
        })
    });
    found.into_inner().unwrap_or_else(PoisonError::into_inner)
}

fn kind(target: &Target, shown: &str) -> Result<std::fs::Metadata, Failure> {
    std::fs::metadata(&target.absolute).map_err(|_| format!("Search path does not exist: {shown}"))
}

fn notice(shown: usize) -> String {
    format!(
        "(Results are truncated: showing first {shown} results. Consider using a more specific path or pattern.)"
    )
}

struct Clock<'a> {
    stop: &'a AtomicBool,
    end: Instant,
    late: AtomicBool,
}

impl<'a> Clock<'a> {
    fn new(stop: &'a AtomicBool) -> Self {
        Self {
            stop,
            end: Instant::now() + TIMEOUT,
            late: AtomicBool::new(false),
        }
    }
    fn over(&self) -> bool {
        if self.stop.load(Ordering::Relaxed) {
            return true;
        }
        let late = Instant::now() >= self.end;
        if late {
            self.late.store(true, Ordering::Relaxed);
        }
        late
    }
    fn check(&self) -> Result<(), Failure> {
        if self.late.load(Ordering::Relaxed) {
            return Err("Search timed out after 30 seconds. Consider using a more specific path or pattern.".into());
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobInput {
    pattern: String,
    path: Option<String>,
    #[serde(default)]
    hidden: bool,
    limit: Option<usize>,
}

pub struct Glob {
    input: GlobInput,
    target: Target,
}

impl Glob {
    pub fn open(root: &Root, input: GlobInput) -> Result<Call, Failure> {
        if input.limit == Some(0) {
            return Err("Limit must be a positive integer".into());
        }
        let target = root.resolve(input.path.as_deref().unwrap_or("."), Kind::Directory);
        let mut asks = Vec::from_iter(external(&[&target]));
        asks.push(Ask {
            action: "glob",
            resources: vec![input.pattern.clone()],
            save: vec!["*".into()],
            metadata: json!({"root":input.path.as_deref().unwrap_or("."),"hidden":input.hidden,"limit":input.limit}),
        });
        Ok(Call {
            asks,
            work: Work::Glob(Self { input, target }),
        })
    }

    pub fn run(self, stop: &AtomicBool) -> Result<Output, Failure> {
        let shown = self.input.path.as_deref().unwrap_or(".");
        if !kind(&self.target, shown)?.is_dir() {
            return Err(format!("Search path is not a directory: {shown}"));
        }
        let folder = &self.target.absolute;
        // A positive glob overrides the walker's own hidden-file filter.
        let globs: &[&str] = if self.input.hidden {
            &[&self.input.pattern]
        } else {
            &[&self.input.pattern, "!**/.*"]
        };
        let limit = self.input.limit.unwrap_or(LIMIT);
        let clock = Clock::new(stop);
        let mut found = Vec::new();
        let walk = walker(
            folder,
            filters(folder, globs, "pattern")?,
            self.input.hidden,
        )
        .sort_by_file_name(|a, b| a.cmp(b))
        .build();
        for entry in walk.flatten() {
            if clock.over() {
                break;
            }
            if entry.file_type().is_some_and(|kind| kind.is_file()) {
                found.push(entry.into_path());
                if found.len() > limit {
                    break;
                }
            }
        }
        clock.check()?;
        let mut truncated = found.len() > limit;
        found.truncate(limit);
        let mut lines = Vec::new();
        let mut bytes = notice(found.len()).len() + 2;
        for path in &found {
            let line = path.to_string_lossy().into_owned();
            bytes += line.len() + 1;
            if bytes > MAX_BYTES {
                truncated = true;
                break;
            }
            lines.push(line);
        }
        let count = lines.len();
        if count == 0 {
            lines.push("No files found".into());
        }
        if truncated {
            lines.extend([String::new(), notice(count)]);
        }
        Ok(Output {
            text: lines.join("\n"),
            metadata: json!({"count":count,"truncated":truncated}),
            media: None,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GrepInput {
    pattern: String,
    path: Option<String>,
    include: Option<String>,
    #[serde(default)]
    literal: bool,
    case_sensitive: Option<bool>,
    limit: Option<usize>,
}

pub struct Grep {
    input: GrepInput,
    target: Target,
}

struct Match {
    path: PathBuf,
    line: u64,
    text: String,
    note: String,
}

impl Grep {
    pub fn open(root: &Root, input: GrepInput) -> Result<Call, Failure> {
        if input.pattern.is_empty() {
            return Err("Pattern must not be empty".into());
        }
        if input.limit == Some(0) {
            return Err("Limit must be a positive integer".into());
        }
        let target = root.resolve(input.path.as_deref().unwrap_or("."), Kind::Unknown);
        let mut asks = Vec::from_iter(external(&[&target]));
        asks.push(Ask {
            action: "grep",
            resources: vec![input.pattern.clone()],
            save: vec!["*".into()],
            metadata: json!({"root":".","path":input.path,"include":input.include,"literal":input.literal,"caseSensitive":input.case_sensitive,"limit":input.limit}),
        });
        Ok(Call {
            asks,
            work: Work::Grep(Self { input, target }),
        })
    }

    pub fn run(self, stop: &AtomicBool) -> Result<Output, Failure> {
        let info = kind(&self.target, self.input.path.as_deref().unwrap_or("."))?;
        let matcher = RegexMatcherBuilder::new()
            .multi_line(true)
            .line_terminator(Some(b'\n'))
            .fixed_strings(self.input.literal)
            .case_insensitive(self.input.case_sensitive == Some(false))
            .build(&self.input.pattern)
            .map_err(|error| format!("Invalid regex pattern: {error}"))?;
        let limit = self.input.limit.unwrap_or(LIMIT);
        let path = &self.target.absolute;
        let folder = if info.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        let globs = Vec::from_iter(self.input.include.as_deref());
        let filters = filters(folder, &globs, "include")?;
        let clock = Clock::new(stop);
        let found = Mutex::new(Vec::new());
        if info.is_dir() {
            walker(folder, filters, true).build_parallel().run(|| {
                let mut searcher = searcher(BinaryDetection::quit(0));
                let (matcher, clock, found) = (&matcher, &clock, &found);
                Box::new(move |entry| {
                    if clock.over() {
                        return WalkState::Quit;
                    }
                    let Ok(entry) = entry else {
                        return WalkState::Continue;
                    };
                    if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                        return WalkState::Continue;
                    }
                    let mut sink = Lines {
                        matcher,
                        path: entry.path(),
                        limit,
                        clock,
                        found,
                    };
                    // An unreadable file is skipped, as ripgrep does without messages.
                    let _ = searcher.search_path(matcher, entry.path(), &mut sink);
                    if sink.full() {
                        WalkState::Quit
                    } else {
                        WalkState::Continue
                    }
                })
            });
        } else {
            let mut sink = Lines {
                matcher: &matcher,
                path,
                limit,
                clock: &clock,
                found: &found,
            };
            searcher(BinaryDetection::convert(0))
                .search_path(&matcher, path, &mut sink)
                .map_err(|error| format!("Unable to grep for {}: {error}", self.input.pattern))?;
        }
        clock.check()?;
        let mut found = found.into_inner().unwrap_or_else(PoisonError::into_inner);
        let truncated = found.len() > limit;
        found.truncate(limit);
        found.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
        Ok(render(&found, truncated))
    }
}

fn searcher(binary: BinaryDetection) -> Searcher {
    SearcherBuilder::new()
        .line_number(true)
        .binary_detection(binary)
        .build()
}

struct Lines<'a> {
    matcher: &'a RegexMatcher,
    path: &'a Path,
    limit: usize,
    clock: &'a Clock<'a>,
    found: &'a Mutex<Vec<Match>>,
}

impl Lines<'_> {
    fn full(&self) -> bool {
        self.found
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
            > self.limit
    }
}

impl Sink for Lines<'_> {
    type Error = io::Error;

    fn matched(&mut self, _: &Searcher, hit: &SinkMatch<'_>) -> io::Result<bool> {
        let bytes = hit.bytes();
        let line = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let mut first = 0;
        let mut count = 0;
        self.matcher
            .find_iter(line, |part| {
                if count == 0 {
                    first = part.start();
                }
                count += 1;
                count < MAX_SUBMATCHES
            })
            .map_err(io::Error::other)?;
        let (text, cut) = preview(line, first);
        let note = match count {
            2.. if cut => {
                let more = if count == MAX_SUBMATCHES { "+" } else { "" };
                format!(" ({count}{more} matches, showing the first)")
            }
            _ => String::new(),
        };
        let mut found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        // One result past the limit tells that there are more.
        if found.len() <= self.limit {
            found.push(Match {
                path: self.path.to_owned(),
                line: hit.line_number().unwrap_or(0),
                text,
                note,
            });
        }
        Ok(found.len() <= self.limit && !self.clock.over())
    }
}

/// A long line shows the part around its first match, which may be far from its start.
fn preview(line: &[u8], first: usize) -> (String, bool) {
    let text = String::from_utf8_lossy(line);
    let total = text.chars().count();
    if total <= MAX_CHARS {
        return (text.into_owned(), false);
    }
    let at = String::from_utf8_lossy(&line[..first.min(line.len())])
        .chars()
        .count();
    let start = at.saturating_sub(MAX_CHARS / 2).min(total - MAX_CHARS);
    let part = text.chars().skip(start).take(MAX_CHARS).collect::<String>();
    let before = if start > 0 { "..." } else { "" };
    let after = if start + MAX_CHARS < total { "..." } else { "" };
    (format!("{before}{part}{after}"), true)
}

fn render(found: &[Match], truncated: bool) -> Output {
    let mut out = match found.len() {
        0 => "No matches found".to_owned(),
        count => format!("Found {count} matches"),
    };
    let budget = MAX_BYTES - notice(found.len()).len() - 2;
    let mut current: Option<&Path> = None;
    let mut shown = 0;
    for hit in found {
        let mut next = String::new();
        if current != Some(&hit.path) {
            next = format!(
                "{}\n{}:",
                if current.is_some() { "\n" } else { "" },
                hit.path.display()
            );
        }
        next.push_str(&format!("\n  Line {}{}: {}", hit.line, hit.note, hit.text));
        if out.len() + next.len() > budget {
            break;
        }
        out.push_str(&next);
        current = Some(&hit.path);
        shown += 1;
    }
    let cut = truncated || shown < found.len();
    if cut {
        out.push_str(&format!("\n\n{}", notice(shown)));
    }
    Output {
        text: out,
        metadata: json!({"matches":found.len(),"truncated":cut}),
        media: None,
    }
}
