//! The part of a command's output that is shown: all of it, or its start and end around a note.
//! Mirrors `keepEnds` in `packages/core/src/tool-output.ts`.
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

const MAX_LINES: usize = 2000;
const MAX_BYTES: usize = 50 * 1024;
/// Bounds the reads a line count needs, so stopping a call stays quick.
const COUNTED: u64 = 16 * 1024 * 1024;

pub struct Shown {
    pub text: String,
    pub truncated: bool,
}

fn read(file: &mut File, from: u64, length: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(length);
    file.seek(SeekFrom::Start(from))?;
    file.take(length as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn newlines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|byte| **byte == b'\n').count()
}

fn count(file: &mut File, size: u64) -> io::Result<Option<usize>> {
    if size > COUNTED {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(0))?;
    let (mut left, mut total) = (size, 0);
    let mut chunk = vec![0; 256 * 1024];
    while left > 0 {
        let wanted = chunk.len().min(left as usize);
        let length = file.read(&mut chunk[..wanted])?;
        if length == 0 {
            return Ok(None);
        }
        total += newlines(&chunk[..length]);
        left -= length as u64;
    }
    Ok(Some(total))
}

/// The character that crosses `cut`: its start, and its end unless the bytes stop inside it.
fn crossing(bytes: &[u8], cut: usize) -> Option<(usize, Option<usize>)> {
    let start = (cut.saturating_sub(3)..cut)
        .rev()
        .find(|index| bytes[*index] & 0xc0 != 0x80)?;
    let length = match bytes[start] {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    let end = start + length;
    if end <= cut {
        return None;
    }
    let letter = &bytes[start..end.min(bytes.len())];
    match std::str::from_utf8(letter) {
        Ok(_) => Some((start, Some(end))),
        Err(error) if end > bytes.len() && error.error_len().is_none() => Some((start, None)),
        Err(_) => None,
    }
}

/// Where the kept start ends: after half of the lines or bytes, on a line break, or on a whole
/// character when that would drop more than half of it. `tail` is where the kept end can start.
fn start_end(bytes: &[u8], limit: usize, whole: bool, tail: usize) -> usize {
    let bound = limit.min(bytes.len());
    let mut breaks = memchr(bytes, bound);
    if let Some(end) = breaks.nth(MAX_LINES.div_ceil(2) - 1) {
        return end + 1;
    }
    if whole || bound == 0 {
        return bound;
    }
    if bytes.get(bound) == Some(&b'\n') && bound + 1 < tail {
        return bound + 1;
    }
    let line = bytes[..bound]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |last| last + 1);
    if line * 2 > bound {
        return line;
    }
    if bytes[bound - 1] == b'\r' && bytes.get(bound) == Some(&b'\n') {
        return bound - 1;
    }
    match crossing(bytes, bound) {
        Some((start, Some(_))) => start,
        _ => bound,
    }
}

fn memchr(bytes: &[u8], bound: usize) -> impl Iterator<Item = usize> {
    let found = bytes[..bound]
        .iter()
        .enumerate()
        .filter(|(_, byte)| **byte == b'\n');
    found.map(|(index, _)| index)
}

/// Where the kept end starts, at `from` or later, by the same rules.
fn end_start(bytes: &[u8], from: usize) -> usize {
    if from >= bytes.len() {
        return bytes.len();
    }
    let body = bytes.len() - usize::from(bytes.last() == Some(&b'\n'));
    let first = from.saturating_sub(1);
    let line = bytes[first..body.max(first)]
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, byte)| **byte == b'\n')
        .nth(MAX_LINES / 2 - 1);
    if let Some((index, _)) = line {
        return first + index + 1;
    }
    if from == 0 || bytes[from - 1] == b'\n' {
        return from;
    }
    if let Some(next) = bytes[from..].iter().position(|byte| *byte == b'\n') {
        let start = from + next + 1;
        if start < bytes.len() && (start - from) * 2 < bytes.len() - from {
            return start;
        }
    }
    match crossing(bytes, from) {
        Some((_, Some(end))) => end,
        _ => from,
    }
}

fn size_text(bytes: u64) -> String {
    let kilobytes = bytes as f64 / 1024.0;
    match bytes {
        1 => "1 byte".into(),
        0..1024 => format!("{bytes} bytes"),
        _ if kilobytes > 1024.0 => format!("{:.1} MB", kilobytes / 1024.0),
        _ => format!("{} KB", kilobytes.round()),
    }
}

/// Whether a text is short enough to be shown whole.
pub fn fits(text: &str) -> bool {
    text.len() <= MAX_BYTES && text.lines().count() <= MAX_LINES
}

/// Everything a finished command printed to `path`, or its two ends when that is too long.
pub fn show(path: &Path) -> io::Result<Shown> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    if size <= MAX_BYTES as u64 {
        let bytes = read(&mut file, 0, size as usize)?;
        let lines = newlines(&bytes) + usize::from(bytes.last().is_some_and(|last| *last != b'\n'));
        if lines <= MAX_LINES {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            return Ok(Shown {
                text,
                truncated: false,
            });
        }
    }
    let total = count(&mut file, size)?;
    let half = MAX_BYTES / 2;
    // Each end is read with up to 3 bytes more, to cut on whole characters and see the line breaks next
    // to the cut.
    let from = size.saturating_sub(half as u64 + 3);
    let head = read(&mut file, 0, half + 3)?;
    let tail = read(&mut file, from, half + 3)?;
    let limit = size.saturating_sub(half as u64);
    let start = &head[..start_end(&head, half, size <= half as u64, limit as usize)];
    let kept = end_start(&tail, (limit - from) as usize);
    let end = &tail[kept..];
    let cuts_line = !end.is_empty() && kept > 0 && tail[kept - 1] != b'\n';
    let cut = size.saturating_sub((start.len() + end.len()) as u64);
    let saved = format!("full output saved to {}", path.display());
    let open = |bytes: &[u8]| bytes.last().is_some_and(|last| *last != b'\n');
    let note = match total {
        None => format!("[{} cut; {saved}]", size_text(cut)),
        Some(total) => {
            let total = total + usize::from(open(&tail));
            let first = newlines(start) + 1;
            let last = total - (newlines(end) + usize::from(open(end))) + usize::from(cuts_line);
            let partly = if open(start) || cuts_line {
                "part of "
            } else {
                ""
            };
            let range = if first == last {
                format!("line {first}")
            } else {
                format!("lines {first}-{last}")
            };
            format!(
                "[{partly}{range} of {total} cut ({}); {saved}]",
                size_text(cut)
            )
        }
    };
    let parts = [
        &String::from_utf8_lossy(start),
        note.as_str(),
        &String::from_utf8_lossy(end),
    ];
    let trimmed = parts.iter().filter(|part| !part.is_empty()).map(|part| {
        let part = part.strip_suffix('\n').unwrap_or(part);
        part.strip_suffix('\r').unwrap_or(part)
    });
    Ok(Shown {
        text: trimmed.collect::<Vec<_>>().join("\n\n"),
        truncated: true,
    })
}

/// Text from a byte offset, the offset after it, and the bytes captured so far. Characters stay whole.
pub fn page(path: &Path, cursor: u64, limit: usize) -> io::Result<(String, u64, u64)> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    if cursor >= size {
        return Ok((String::new(), size, size));
    }
    if limit == 0 {
        return Ok((String::new(), cursor, size));
    }
    // A character can straddle either edge by up to three bytes.
    let offset = cursor.saturating_sub(3);
    let start = (cursor - offset) as usize;
    let bytes = read(&mut file, offset, start + limit + 3)?;
    let first = match crossing(&bytes, start) {
        Some((_, Some(end))) => end,
        _ => start,
    };
    let to = bytes.len().min(start + limit);
    let last = match crossing(&bytes, to) {
        Some((start, Some(end))) if start == first => end,
        Some((start, _)) => start,
        None => to,
    };
    let last = last.max(first);
    let text = String::from_utf8_lossy(&bytes[first..last]).into_owned();
    Ok((text, offset + last as u64, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(body: &[u8]) -> Shown {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), body).unwrap();
        let mut shown = show(file.path()).unwrap();
        shown.text = shown
            .text
            .replace(&file.path().display().to_string(), "FILE");
        shown
    }

    #[test]
    fn long_output_keeps_whole_lines_from_both_ends() {
        let body = (1..=5000)
            .map(|line| format!("{line}\n"))
            .collect::<String>();
        let long = shown(body.as_bytes());
        assert!(long.truncated);
        assert!(long.text.starts_with("1\n2\n"));
        assert!(long.text.ends_with("4999\n5000"));
        let note =
            "\n1000\n\n[lines 1001-4000 of 5000 cut (15 KB); full output saved to FILE]\n\n4001\n";
        assert!(long.text.contains(note), "{}", &long.text[3000..4100]);
        let exact = shown("x\n".repeat(2000).as_bytes());
        assert!(!exact.truncated);
        assert_eq!(exact.text.len(), 4000);
    }

    #[test]
    fn one_long_line_is_cut_between_characters() {
        let long = shown("é".repeat(40_000).as_bytes());
        assert!(!long.text.contains('\u{fffd}'));
        assert!(
            long.text
                .contains("[part of line 1 of 1 cut (28 KB); full output saved to FILE]")
        );
    }

    #[test]
    fn pages_join_into_the_whole_output() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let body = "aé€😀\n".repeat(50);
        std::fs::write(file.path(), &body).unwrap();
        for limit in 1..9 {
            let (mut joined, mut cursor) = (String::new(), 0);
            loop {
                let (text, next, size) = page(file.path(), cursor, limit).unwrap();
                joined.push_str(&text);
                if next == size {
                    break;
                }
                assert!(next > cursor);
                cursor = next;
            }
            assert_eq!(joined, body, "limit {limit}");
        }
    }
}
