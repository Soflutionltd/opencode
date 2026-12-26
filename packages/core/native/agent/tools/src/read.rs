//! Pages of a text file or directory. A file is streamed, so one far larger than memory is fine.
use crate::{
    Ask, Failure, Output, files, media,
    path::{Kind, Root, Target, external, show},
    text,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    cmp::Ordering,
    fs::{self, File},
    io::{self, BufRead, BufReader, ErrorKind, Read as _},
    path::Path,
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

const MAX_LINES: usize = 2000;
const MAX_BYTES: usize = 50 * 1024;
const TAIL_LINES: usize = 100;
const EXCERPT_CHARS: usize = 2000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    path: String,
    offset: Option<i64>,
    limit: Option<usize>,
}

pub struct Read {
    input: Input,
    target: Target,
}

struct Oversized {
    line: usize,
    bytes: usize,
    excerpt: String,
}

#[derive(Default)]
struct Page {
    lines: Vec<String>,
    from: usize,
    next: Option<usize>,
    oversized: Option<Oversized>,
}

impl Read {
    pub fn open(root: &Root, input: Input) -> Result<crate::Call, Failure> {
        if input.limit == Some(0) {
            return Err("Limit must be a positive integer".into());
        }
        let target = root.resolve(&input.path, Kind::Unknown);
        let mut asks = Vec::from_iter(external(&[&target]));
        asks.push(Ask {
            action: "read",
            resources: vec![target.resource.clone()],
            save: vec!["*".into()],
            metadata: json!({}),
        });
        Ok(crate::Call {
            asks,
            work: crate::Work::Read(Self { input, target }),
        })
    }

    /// Reads `path`, which was typed as something else and exists.
    pub fn view(input: Input, path: &Path) -> Result<Output, Failure> {
        if input.limit == Some(0) {
            return Err("Limit must be a positive integer".into());
        }
        let target = Target {
            absolute: path.to_owned(),
            resource: input.path.clone(),
            external: None,
        };
        Self { input, target }.run(|_| false)
    }

    pub fn run(self, readable: impl Fn(&str) -> bool) -> Result<Output, Failure> {
        let shown = &self.input.path;
        let path = &self.target.absolute;
        let info = match fs::metadata(path) {
            Ok(info) => info,
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                return self.recover(readable);
            }
            Err(error) => return Err(format!("Unable to read {shown}: {}", files::reason(&error))),
        };
        if info.is_dir() {
            return self.list();
        }
        if !info.is_file() {
            return Err(format!("Path is not a file or directory: {shown}"));
        }
        self.text(path, shown)
    }

    fn text(&self, path: &Path, shown: &str) -> Result<Output, Failure> {
        let failed =
            |error: io::Error| format!("Unable to read {shown}: {}", files::reason(&error));
        let requested = match self.input.offset.unwrap_or(1) {
            0 => 1,
            offset => offset,
        };
        let limit = self.input.limit.unwrap_or(MAX_LINES).min(MAX_LINES);
        let mut head = [0; 64];
        let mut file = File::open(path).map_err(failed)?;
        let filled = file.read(&mut head).map_err(failed)?;
        if media::detect(&head[..filled]).is_some_and(media::viewable) {
            return show_media(path, shown);
        }
        // A small file is checked whole, a larger one only as far as it is read.
        let whole = self.input.offset.is_none() && self.input.limit.is_none();
        if whole
            && fs::metadata(path).map_err(failed)?.len() <= MAX_BYTES as u64
            && fs::read(path).map_err(failed)?.contains(&0)
        {
            return Err(format!("Cannot read binary file: {shown}"));
        }
        let first = usize::try_from(requested).ok();
        let found = scan(path, first, limit, false).map_err(failed)?;
        let (page, total) = match found {
            Scan::Binary => return Err(format!("Cannot read binary file: {shown}")),
            Scan::Page(page) => (page, None),
            Scan::Short(total) => {
                let from = match first {
                    Some(_) => (total + 1).saturating_sub(limit.min(TAIL_LINES)).max(1),
                    None => (total + 1)
                        .saturating_sub(requested.unsigned_abs() as usize)
                        .max(1),
                };
                match scan(path, Some(from), limit, first.is_some()).map_err(failed)? {
                    Scan::Binary => return Err(format!("Cannot read binary file: {shown}")),
                    Scan::Page(page) => (page, first.map(|_| total)),
                    Scan::Short(_) => (
                        Page {
                            from: 1,
                            ..Page::default()
                        },
                        first.map(|_| total),
                    ),
                }
            }
        };
        let truncated = page.next.is_some() || page.oversized.is_some();
        let start = match &page.oversized {
            Some(big) if page.lines.is_empty() => big.line,
            _ => page.from,
        };
        let past = match (total, self.input.offset) {
            (Some(total), Some(offset)) if offset as usize > start => format!(
                " (offset {offset} is past the end; the file has {total} {})",
                if total == 1 { "line" } else { "lines" }
            ),
            _ => String::new(),
        };
        let mut out = Vec::with_capacity(page.lines.len() + 2);
        match &page.oversized {
            Some(big) if page.lines.is_empty() => {
                out.push(format!("Read file {shown}, line {}{past}", big.line));
                out.push(format!(
                    "{}: [line {} is {}; only its first 2,000 characters are shown below]",
                    big.line,
                    big.line,
                    size(big.bytes)
                ));
                out.push(big.excerpt.clone());
            }
            _ if page.lines.is_empty() => out.push(format!("Read file {shown}, 0 lines{past}")),
            _ => {
                let last = page.from + page.lines.len() - 1;
                out.push(format!(
                    "Read file {shown}, lines {}-{last}{past}",
                    page.from
                ));
                out.extend(
                    page.lines
                        .iter()
                        .enumerate()
                        .map(|(index, line)| format!("{}: {line}", page.from + index)),
                );
            }
        }
        if let Some(next) = page.next {
            out.push(format!(
                "[Output truncated. Continue reading with offset: {next}]"
            ));
        }
        Ok(Output {
            text: out.join("\n"),
            metadata: json!({"truncated":truncated}),
            media: None,
        })
    }

    fn list(&self) -> Result<Output, Failure> {
        let shown = &self.input.path;
        let failed =
            |error: io::Error| format!("Unable to read {shown}: {}", files::reason(&error));
        let offset = match self.input.offset.unwrap_or(1) {
            0 => 1,
            offset => usize::try_from(offset).map_err(|_| {
                format!("A negative offset only works for files, and {shown} is a directory")
            })?,
        };
        let limit = self.input.limit.unwrap_or(MAX_LINES).min(MAX_LINES);
        let mut entries = Vec::new();
        for entry in fs::read_dir(&self.target.absolute).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let kind = entry.file_type().map_err(failed)?;
            if kind.is_dir() || kind.is_file() || kind.is_symlink() {
                entries.push((
                    !kind.is_dir(),
                    entry.file_name().to_string_lossy().into_owned(),
                ));
            }
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| collate(&a.1, &b.1)));
        let total = entries.len();
        let page = entries
            .into_iter()
            .skip(offset - 1)
            .take(limit)
            .map(|(leaf, name)| {
                if leaf {
                    name
                } else {
                    format!("{name}{}", std::path::MAIN_SEPARATOR)
                }
            })
            .collect::<Vec<_>>();
        let end = offset - 1 + page.len();
        let next = end < total;
        let mut out = vec![if page.is_empty() {
            format!("Read directory {shown}, 0 entries")
        } else {
            format!("Read directory {shown}, entries {offset}-{end}")
        }];
        out.extend(page);
        if next {
            out.push(format!(
                "[Output truncated. Continue reading with offset: {}]",
                end + 1
            ));
        }
        Ok(Output {
            text: out.join("\n"),
            metadata: json!({"truncated":next}),
            media: None,
        })
    }

    /// Reads the one file whose name only differs by look-alike characters, or says what is there.
    fn recover(&self, readable: impl Fn(&str) -> bool) -> Result<Output, Failure> {
        let typed = &self.input.path;
        let missing = format!("File not found: {typed}");
        let path = &self.target.absolute;
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(missing);
        };
        let name = name.to_string_lossy();
        let above = Path::new(typed).parent().unwrap_or(Path::new(""));
        let beside = |resource: &str| match Path::new(&self.target.resource).parent() {
            Some(parent) => show(&parent.join(resource)),
            None => resource.to_owned(),
        };
        let Ok(names) = names(folder) else {
            let mut child = folder;
            if child.exists() {
                return Err(missing);
            }
            while let Some(parent) = child.parent() {
                if let Ok(names) = self::names(parent) {
                    let wanted = child.file_name().unwrap_or_default().to_string_lossy();
                    let found = similar(&names, &wanted)
                        .iter()
                        .map(|name| show(&parent.join(name)))
                        .collect::<Vec<_>>();
                    return Err(format!(
                        "{missing}\n\nThe folder {} does not exist. The nearest folder that does is {}.{}",
                        child.display(),
                        parent.display(),
                        suggest(&found)
                    ));
                }
                child = parent;
            }
            return Err(missing);
        };
        let wanted = canonical(&name);
        let same = names
            .iter()
            .filter(|entry| canonical(entry) == wanted)
            .collect::<Vec<_>>();
        if let [entry] = same[..]
            && folder.join(entry).is_file()
            && readable(&beside(entry))
        {
            return self.text(&folder.join(entry), &show(&above.join(entry)));
        }
        let found = similar(&names, &name)
            .iter()
            .map(|name| show(&above.join(name)))
            .collect::<Vec<_>>();
        Err(format!("{missing}{}", suggest(&found)))
    }
}

enum Scan {
    Page(Page),
    /// The file ends before the wanted line, with this many lines. Also the answer to `None`.
    Short(usize),
    Binary,
}

/// Collects the page that starts at line `from`. A `tail` drops its first lines to stay in budget.
fn scan(path: &Path, from: Option<usize>, limit: usize, tail: bool) -> io::Result<Scan> {
    let mut reader = BufReader::with_capacity(256 * 1024, File::open(path)?);
    let mut page = Page {
        from: from.unwrap_or(1),
        ..Page::default()
    };
    let mut number = 0;
    let mut size = 0;
    let mut line = Vec::new();
    loop {
        let wanted = from.is_some_and(|from| number + 1 >= from);
        if wanted && !tail && (page.lines.len() >= limit || size >= MAX_BYTES) {
            if !reader.fill_buf()?.is_empty() {
                page.next = Some(number + 1);
            }
            break;
        }
        // Once the page has lines, one past the budget starts the next page and is not read whole.
        let stop = (wanted && !tail && !page.lines.is_empty()).then_some(MAX_BYTES + 2);
        let Some(read) = next_line(&mut reader, &mut line, wanted, stop)? else {
            break;
        };
        number += 1;
        if wanted && !tail && !page.lines.is_empty() && (read.bytes > MAX_BYTES || !read.ended) {
            page.next = Some(number);
            break;
        }
        if !wanted {
            // Counting lines says nothing about the page that will be shown.
            if read.nul && from.is_some() {
                return Ok(Scan::Binary);
            }
            continue;
        }
        if read.bytes > MAX_BYTES {
            if read.nul {
                return Ok(Scan::Binary);
            }
            let excerpt = decode(&line, number).chars().take(EXCERPT_CHARS).collect();
            page.oversized = Some(Oversized {
                line: number,
                bytes: read.bytes,
                excerpt,
            });
            if tail {
                page.lines.clear();
                size = 0;
                page.from = number + 1;
                continue;
            }
            if !reader.fill_buf()?.is_empty() {
                page.next = Some(number + 1);
            }
            break;
        }
        let text = decode(&line, number);
        let text = text.strip_suffix('\r').unwrap_or(&text);
        let cost = text.len() + usize::from(!page.lines.is_empty());
        if !tail && !page.lines.is_empty() && size + cost > MAX_BYTES {
            page.next = Some(number);
            break;
        }
        if read.nul {
            return Ok(Scan::Binary);
        }
        size += cost;
        page.lines.push(text.to_owned());
    }
    let Some(from) = from else {
        return Ok(Scan::Short(number));
    };
    if number < from && page.next.is_none() {
        return Ok(Scan::Short(number));
    }
    if tail {
        let mut drop = 0;
        while size > MAX_BYTES && drop + 1 < page.lines.len() {
            size -= page.lines[drop].len() + 1;
            drop += 1;
        }
        page.lines.drain(..drop);
        page.from += drop;
    }
    Ok(Scan::Page(page))
}

struct Line {
    bytes: usize,
    nul: bool,
    /// Whether the end of the line was reached.
    ended: bool,
}

/// The next line without its newline. `line` receives no more than a page of it, when `keep` is set.
fn next_line(
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
    keep: bool,
    stop: Option<usize>,
) -> io::Result<Option<Line>> {
    line.clear();
    let mut read = Line {
        bytes: 0,
        nul: false,
        ended: false,
    };
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            let any = read.bytes > 0;
            read.ended = true;
            return Ok(any.then_some(read));
        }
        let end = chunk.iter().position(|&byte| byte == b'\n');
        let part = &chunk[..end.unwrap_or(chunk.len())];
        read.bytes += part.len();
        read.nul |= part.contains(&0);
        if keep {
            line.extend_from_slice(
                &part[..part.len().min((MAX_BYTES + 1).saturating_sub(line.len()))],
            );
        }
        let used = part.len() + usize::from(end.is_some());
        reader.consume(used);
        if end.is_some() {
            read.ended = true;
            return Ok(Some(read));
        }
        if stop.is_some_and(|stop| read.bytes > stop) {
            return Ok(Some(read));
        }
    }
}

fn decode(line: &[u8], number: usize) -> String {
    let decoded = String::from_utf8_lossy(line);
    match decoded.strip_prefix(text::BOM) {
        Some(rest) if number == 1 => rest.to_owned(),
        _ => decoded.into_owned(),
    }
}

fn size(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / 1024. / 1024.)
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

/// An image, PDF or recording, for models that accept them.
fn show_media(path: &Path, shown: &str) -> Result<Output, Failure> {
    let failed = |error: io::Error| format!("Unable to read {shown}: {}", files::reason(&error));
    let limit = media::LIMIT;
    if fs::metadata(path).map_err(failed)?.len() > limit as u64 {
        return Err(format!(
            "Media exceeds {limit} byte ingestion limit: {shown}"
        ));
    }
    let own = media::open(fs::read(path).map_err(failed)?, shown)?;
    let own = own.ok_or_else(|| format!("Cannot read binary file: {shown}"))?;
    let kind = match own.mime.split_once('/') {
        Some(("application", _)) => "PDF",
        Some(("audio", _)) => "Audio",
        Some(("video", _)) => "Video",
        _ => "Image",
    };
    Ok(Output {
        text: format!("{kind} read successfully: {shown} [{}]", own.mime),
        metadata: json!({"truncated":false}),
        media: Some(own),
    })
}

fn names(folder: &Path) -> io::Result<Vec<String>> {
    fs::read_dir(folder)?
        .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
        .collect()
}

fn suggest(found: &[String]) -> String {
    if found.is_empty() {
        return String::new();
    }
    format!("\n\nDid you mean one of these?\n{}", found.join("\n"))
}

fn canonical(name: &str) -> String {
    name.nfc()
        .map(|letter| match letter {
            '\u{a0}' | '\u{202f}' => ' ',
            '\u{2018}' | '\u{2019}' => '\'',
            letter => letter,
        })
        .collect()
}

fn stem(name: &str) -> &str {
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    }
}

/// Ranks a folder's names against a missing one: same name ignoring case, then same stem, then one
/// containing the other, then a typo in the stem.
fn similar(names: &[String], requested: &str) -> Vec<String> {
    let name = requested.to_lowercase();
    let wanted = stem(&name);
    let length = wanted.chars().count();
    let typos = match length {
        0..3 => 0,
        3..5 => 1,
        _ => 2,
    };
    let rank = |candidate: &str| {
        if candidate == name {
            return Some(1);
        }
        if canonical(candidate) == canonical(&name) {
            return None;
        }
        let found = stem(candidate);
        if found == wanted {
            return Some(2);
        }
        let other = found.chars().count();
        if other.min(length) >= 3
            && (candidate.contains(&name)
                || name.contains(candidate)
                || found.contains(wanted)
                || wanted.contains(found))
        {
            return Some(3);
        }
        (typos > 0 && other.abs_diff(length) <= typos && distance(found, wanted) <= typos)
            .then_some(4)
    };
    let mut found = names
        .iter()
        .filter(|entry| *entry != requested)
        .filter_map(|entry| {
            let lower = entry.to_lowercase();
            rank(&lower).map(|rank| (rank, distance(&lower, &name), entry))
        })
        .collect::<Vec<_>>();
    found.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)).then_with(|| collate(a.2, b.2)));
    found
        .into_iter()
        .take(3)
        .map(|(_, _, entry)| entry.clone())
        .collect()
}

fn distance(a: &str, b: &str) -> usize {
    let b = b.chars().collect::<Vec<_>>();
    let mut previous = (0..=b.len()).collect::<Vec<_>>();
    for (row, left) in a.chars().enumerate() {
        let mut current = vec![row + 1];
        for (column, right) in b.iter().enumerate() {
            let change = previous[column] + usize::from(left != *right);
            current.push(
                change
                    .min(previous[column + 1] + 1)
                    .min(current[column] + 1),
            );
        }
        previous = current;
    }
    previous[b.len()]
}

/// The order people expect: symbols, digits, then letters whatever their case or accents.
fn collate(a: &str, b: &str) -> Ordering {
    const SYMBOLS: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    let key = |text: &str| {
        text.nfd()
            .filter(|letter| !is_combining_mark(*letter))
            .flat_map(char::to_lowercase)
            .map(|letter| match SYMBOLS.find(letter) {
                _ if letter.is_whitespace() => (0, 0),
                Some(rank) => (1, rank as u32),
                None if letter.is_numeric() => (2, letter as u32),
                None => (3, letter as u32),
            })
            .collect::<Vec<_>>()
    };
    // Between names that only differ by case, the lowercase one comes first.
    key(a).cmp(&key(b)).then_with(|| b.cmp(a))
}
