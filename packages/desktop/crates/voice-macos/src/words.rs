//! What a voice says of a written reply, and how to tell its echo from the user.
use std::time::Duration;

fn bare(words: &str) -> Vec<String> {
    let words = words.split(|own: char| !own.is_alphanumeric());
    words.filter(|own| !own.is_empty()).map(str::to_lowercase).collect()
}

/// Whether the microphone heard the voice rather than the user.
pub fn is_echo(heard: &str, spoken: &str) -> bool {
    let (heard, spoken) = (bare(heard), bare(spoken));
    let same = heard.iter().filter(|own| spoken.contains(own)).count();
    !heard.is_empty() && same * 10 > heard.len() * 6
}

/// Said alone, these are enough to stop the voice.
const STOP: [&str; 9] = ["stop", "arrête", "arrêtez", "attends", "attendez", "non", "wait", "no", "hold"];

/// What the user says over the voice, without the scraps of the voice that came before. `None`
/// until they said something that is not in what the voice reads.
pub fn over<'a>(heard: &'a str, spoken: &str) -> Option<&'a str> {
    let spoken = bare(spoken);
    let mut first = None;
    let mut rest = heard;
    while let Some(word) = rest.split_whitespace().next() {
        let at = heard.len() - rest.len() + rest.find(word)?;
        rest = &heard[at + word.len()..];
        let parts = bare(word);
        if parts.iter().any(|own| STOP.contains(&own.as_str()) && !spoken.contains(own)) {
            return heard.get(first.unwrap_or(at)..);
        }
        // Short words are everywhere: they say nothing.
        let mut long = parts.iter().filter(|own| own.chars().count() > 2).peekable();
        if long.peek().is_none() {
            continue;
        }
        if long.all(|own| spoken.contains(own)) {
            first = None;
            continue;
        }
        match first {
            // One word can be misheard. Two in a row are the user.
            Some(from) => return heard.get(from..),
            None => first = Some(at),
        }
    }
    None
}

/// After one of these, the user looks for the next word.
const HANGING: [&str; 72] = [
    "et", "ou", "où", "mais", "donc", "or", "car", "que", "qui", "dont", "de", "du", "des", "le", "la", "les", "un", "une", "à", "au", "aux", "pour", "par", "avec",
    "sans", "dans", "sur", "en", "si", "parce", "comme", "alors", "puis", "euh", "mon", "ma", "mes", "ton", "ta", "tes", "ce", "cette", "ces", "je", "tu", "il", "on",
    "and", "but", "so", "the", "a", "an", "to", "of", "for", "with", "in", "if", "because", "then", "um", "uh", "that", "my", "your", "this", "i", "we", "is", "from",
    "by",
];

/// How long the user stays silent before these words are a message.
pub fn pause(heard: &str) -> Duration {
    let heard = heard.trim();
    let last = bare(heard.rsplit(char::is_whitespace).next().unwrap_or_default());
    let hangs = heard.ends_with(',') || last.last().is_some_and(|own| HANGING.contains(&own.as_str()));
    Duration::from_millis(match hangs {
        true => 1600,
        false if heard.ends_with(['.', '?', '!']) => 550,
        false => 750,
    })
}

/// The start of a sentence still being written, up to a comma, and where the rest starts. The voice
/// begins with it rather than wait for the end.
pub fn opening(written: &str) -> Option<(String, usize)> {
    let line = written.split('\n').next()?;
    if line.trim_start().starts_with(['`', '|', '#', '[']) || line.matches('`').count() % 2 == 1 {
        return None;
    }
    let commas = line.match_indices(", ").map(|(at, _)| at + 1);
    let end = commas.into_iter().find(|at| line[..*at].chars().count() >= 24)?;
    // A link or a mark may go on after the comma.
    let part = &line[..end];
    let open = part.matches("**").count() % 2 == 1 || part.matches('`').count() % 2 == 1 || part.rfind('[') > part.rfind(')');
    (!open).then(|| said(part)).flatten().map(|own| (own, end))
}

/// The sentences of a reply that are complete, as they are said, and where the rest starts.
/// Code, tables and addresses are for the eyes. `whole` says that nothing more comes.
pub fn sentences(written: &str, whole: bool) -> (Vec<String>, usize) {
    let mut found = Vec::new();
    let mut read = 0;
    // Where a block of code starts, until it ends.
    let mut code = None;
    for line in written.split_inclusive('\n') {
        let complete = line.ends_with('\n') || whole;
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            if !complete {
                break;
            }
            code = if code.is_some() { None } else { Some(read) };
            read += line.len();
            continue;
        }
        if code.is_some() || trimmed.starts_with('|') {
            if !complete {
                break;
            }
            read += line.len();
            continue;
        }
        let mut from = 0;
        let mut marks = line.char_indices().peekable();
        while let Some((at, mark)) = marks.next() {
            // "0.4" and "main.rs" go on: a sentence ends before a space.
            let ends = matches!(mark, '.' | '!' | '?' | '…' | ':') && marks.peek().is_some_and(|(_, next)| next.is_whitespace());
            // "1. First" is a list.
            let counted = mark == '.' && line[from..at].trim().chars().all(|own| own.is_ascii_digit());
            if ends && !counted {
                let end = at + mark.len_utf8();
                found.extend(said(&line[from..end]));
                from = end;
            }
        }
        if !complete {
            read += from;
            break;
        }
        found.extend(said(&line[from..]));
        read += line.len();
    }
    // One still being written is read again from its start, to know it for code.
    (found, code.filter(|_| !whole).unwrap_or(read))
}

/// One sentence without its Markdown. `None` when nothing in it can be said.
fn said(line: &str) -> Option<String> {
    let line = line.trim().trim_start_matches(['#', '-', '*', '>', ' ', '+']);
    let mut out = String::new();
    let mut rest = line;
    // [name](address) is its name.
    while let Some(open) = rest.find('[') {
        let link = rest[open..].find("](").and_then(|mid| {
            let end = rest[open + mid..].find(')')?;
            Some((open + mid, open + mid + end + 1))
        });
        let Some((mid, end)) = link else { break };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..mid]);
        rest = &rest[end..];
    }
    out.push_str(rest);
    let words = out.replace("**", "").replace(['`', '*'], "");
    let words: Vec<&str> = words.split_whitespace().filter(|own| !own.contains("://")).collect();
    let words = words.join(" ");
    words.chars().any(char::is_alphanumeric).then_some(words)
}
