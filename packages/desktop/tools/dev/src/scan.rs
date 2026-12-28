//! Reading Rust and JavaScript sources without a parser.
use regex::Regex;
use std::collections::BTreeMap;

/// A pattern written in this program.
pub fn rx(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|error| panic!("{error}"))
}

/// A regular expression compiled at its first use.
#[macro_export]
macro_rules! re {
    ($pattern:expr) => {{
        static RE: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| $crate::scan::rx($pattern));
        &*RE
    }};
}

pub fn count_lines(text: &str) -> usize {
    text.lines().count()
}

/// The line, from 1, of a byte offset.
pub fn line_at(text: &str, at: usize) -> usize {
    text.as_bytes()[..at]
        .iter()
        .filter(|byte| **byte == b'\n')
        .count()
        + 1
}

/// One line, without the spaces around it or more than one between its words.
pub fn compact(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn blank_into(out: &mut String, body: &str) {
    out.extend(body.chars().map(|c| if c == '\n' { '\n' } else { ' ' }));
}

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The end of the quoted text that starts after its quote at `from`, past the closing one.
fn quoted_end(bytes: &[u8], from: usize, quote: u8) -> usize {
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            byte if byte == quote => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

/// Removes the comments of Rust code and keeps its line breaks. With `blank`, what strings and
/// characters hold becomes spaces, so that no text is taken for code.
pub fn strip_rust(src: &str, blank: bool) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let (mut from, mut i) = (0, 0);
    // The text between `open` and `close` of a literal that ends at `end`.
    let literal = |out: &mut String, from: usize, start: usize, open: usize, close: usize| {
        out.push_str(&src[from..start]);
        out.push('"');
        blank_into(out, &src[open..close]);
        out.push('"');
    };
    while i < bytes.len() {
        let next = bytes.get(i + 1).copied();
        match bytes[i] {
            b'/' if next == Some(b'/') => {
                out.push_str(&src[from..i]);
                i = src[i..].find('\n').map_or(src.len(), |n| i + n);
                from = i;
            }
            b'/' if next == Some(b'*') => {
                out.push_str(&src[from..i]);
                let start = i;
                let mut depth = 1;
                i += 2;
                while i < bytes.len() && depth > 0 {
                    match (bytes[i], bytes.get(i + 1)) {
                        (b'/', Some(b'*')) => (depth, i) = (depth + 1, i + 2),
                        (b'*', Some(b'/')) => (depth, i) = (depth - 1, i + 2),
                        _ => i += 1,
                    }
                }
                let breaks = bytes[start..i].iter().filter(|byte| **byte == b'\n');
                out.extend(breaks.map(|_| '\n'));
                out.push(' ');
                from = i;
            }
            byte @ (b'r' | b'b' | b'c') if i == 0 || !is_ident(bytes[i - 1]) => {
                let raw = byte == b'r' || next == Some(b'r');
                if raw {
                    let mut at = i + if byte == b'r' { 1 } else { 2 };
                    let hashes = bytes[at..].iter().take_while(|byte| **byte == b'#').count();
                    at += hashes;
                    if bytes.get(at) == Some(&b'"') {
                        let open = at + 1;
                        let close = format!("\"{}", "#".repeat(hashes));
                        let found = src[open..].find(&close).map(|n| open + n);
                        let end = found.map_or(src.len(), |at| at + close.len());
                        if blank {
                            literal(&mut out, from, i, open, found.unwrap_or(src.len()));
                            from = end;
                        }
                        i = end;
                        continue;
                    }
                } else if next == Some(b'"') {
                    let end = quoted_end(bytes, i + 2, b'"');
                    if blank {
                        literal(&mut out, from, i, i + 2, (end - 1).max(i + 2));
                        from = end;
                    }
                    i = end;
                    continue;
                }
                i += 1;
            }
            b'"' => {
                let end = quoted_end(bytes, i + 1, b'"');
                if blank {
                    literal(&mut out, from, i, i + 1, (end - 1).max(i + 1));
                    from = end;
                }
                i = end;
            }
            // A character, not a lifetime.
            b'\'' => {
                let end = if next == Some(b'\\') {
                    let rest = bytes.get(i + 3..).unwrap_or_default();
                    let stop = rest.iter().position(|byte| matches!(byte, b'\'' | b'\n'));
                    stop.filter(|n| rest[*n] == b'\'').map(|n| i + 3 + n)
                } else {
                    let mut rest = src[i + 1..].char_indices().skip(1);
                    let end = rest
                        .next()
                        .filter(|(_, c)| *c == '\'')
                        .map(|(n, _)| i + 1 + n);
                    end.filter(|_| next != Some(b'\n'))
                };
                let Some(end) = end else {
                    i += 1;
                    continue;
                };
                if blank {
                    out.push_str(&src[from..i]);
                    out.push_str("' '");
                    from = end + 1;
                }
                i = end + 1;
            }
            _ => i += 1,
        }
    }
    out.push_str(src.get(from..).unwrap_or_default());
    out
}

/// What is between the bracket at `open` and the one that closes it, and the offset after that.
/// Quoted text is skipped.
pub fn balanced(src: &str, open: usize) -> Option<(&str, usize)> {
    let bytes = src.as_bytes();
    let opening = *bytes.get(open)?;
    let closing = match opening {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        _ => return None,
    };
    let (mut depth, mut i) = (1, open + 1);
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i = quoted_end(bytes, i + 1, b'"');
                continue;
            }
            byte if byte == opening => depth += 1,
            byte if byte == closing => {
                depth -= 1;
                if depth == 0 {
                    return Some((&src[open + 1..i], i + 1));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The parts of a list separated by commas, outside any bracket or quoted text.
pub fn split_top(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let (mut parts, mut depth, mut from, mut i) = (Vec::new(), 0_i32, 0, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i = quoted_end(bytes, i + 1, b'"');
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b',' if depth == 0 => {
                parts.push(text[from..i].trim());
                from = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let last = text[from..].trim();
    if !last.is_empty() {
        parts.push(last);
    }
    parts
}

/// The body of each `struct Name { .. }` of code without comments.
pub fn brace_structs(clean: &str) -> BTreeMap<String, &str> {
    let head = re!(r"\bstruct\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>]*>)?\s*(?:where[^{;]*)?\{");
    let found = head.captures_iter(clean).filter_map(|found| {
        let end = found.get(0)?.end();
        Some((found[1].to_owned(), balanced(clean, end - 1)?.0))
    });
    found.collect()
}

#[derive(Clone)]
pub struct Field {
    pub ty: String,
}

/// The fields of a struct's body.
pub fn fields(body: &str) -> Vec<Field> {
    let bytes = body.as_bytes();
    let (mut chunks, mut depth, mut angles, mut from) = (Vec::new(), 0_i32, 0_i32, 0);
    for (i, byte) in bytes.iter().enumerate() {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'<' => angles += 1,
            b'>' if i > 0 && !matches!(bytes[i - 1], b'-' | b'=') => angles = (angles - 1).max(0),
            b',' if depth == 0 && angles == 0 => {
                chunks.push(&body[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    chunks.push(&body[from..]);
    let named = re!(r"^(?:pub(?:\([^)]*\))?\s+)?(?:r#)?[a-z_][a-z0-9_]*\s*:\s*([\s\S]+)$");
    let fields = chunks.into_iter().filter_map(|chunk| {
        let mut chunk = chunk.trim();
        while chunk.starts_with("#[") {
            chunk = balanced(chunk, 1).map_or("", |(_, end)| chunk[end..].trim());
        }
        let found = named.captures(chunk)?;
        Some(Field {
            ty: compact(&found[1]),
        })
    });
    fields.collect()
}

/// The names of a method chain that starts at `from`, each with its offset.
pub fn chain(src: &str, from: usize) -> Vec<(&str, usize)> {
    let link = re!(r"^\s*\.\s*([A-Za-z0-9_]+)\s*(?:::<[^()]*>\s*)?\(");
    let (mut found, mut at) = (Vec::new(), from);
    while let Some(next) = link.captures(&src[at..]) {
        let (Some(name), Some(all)) = (next.get(1), next.get(0)) else {
            break;
        };
        found.push((name.as_str(), at + name.start()));
        let Some((_, end)) = balanced(src, at + all.end() - 1) else {
            break;
        };
        at = end;
    }
    found
}

/// The expression around `at`, up to what `stops` before and after it at the same depth.
pub fn around(
    src: &str,
    at: usize,
    before: impl Fn(usize) -> bool,
    after: impl Fn(u8) -> bool,
) -> (usize, usize) {
    let bytes = src.as_bytes();
    let side = |byte: u8| match byte {
        b'(' | b')' => 0,
        b'{' | b'}' => 1,
        _ => 2,
    };
    let (mut start, mut depth) = (at, [0_u32; 3]);
    while start > 0 {
        match bytes[start - 1] {
            byte @ (b')' | b'}' | b']') => depth[side(byte)] += 1,
            byte @ (b'(' | b'{' | b'[') => match depth[side(byte)] {
                0 => break,
                _ => depth[side(byte)] -= 1,
            },
            _ if depth == [0; 3] && before(start - 1) => break,
            _ => {}
        }
        start -= 1;
    }
    let (mut end, mut depth) = (at, [0_u32; 3]);
    while end < bytes.len() {
        match bytes[end] {
            byte @ (b'(' | b'{' | b'[') => depth[side(byte)] += 1,
            byte @ (b')' | b'}' | b']') => match depth[side(byte)] {
                0 => break,
                _ => depth[side(byte)] -= 1,
            },
            byte if depth == [0; 3] && after(byte) => break,
            _ => {}
        }
        end += 1;
    }
    (start, end)
}

/// JavaScript with comments and quoted text as spaces. Offsets stay the same, and the code in
/// `${..}` of a template stays.
pub fn blank_js(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let space = |out: &mut String, from: usize, to: usize| {
        out.extend(
            src.as_bytes()[from..to]
                .iter()
                .map(|byte| if *byte == b'\n' { '\n' } else { ' ' }),
        );
    };
    // How many braces are open in each `${` under way.
    let (mut templates, mut from, mut i) = (Vec::<u32>::new(), 0, 0);
    while i < bytes.len() {
        let next = bytes.get(i + 1).copied();
        let byte = bytes[i];
        let resumes = byte == b'}' && templates.last() == Some(&0);
        match byte {
            b'/' if matches!(next, Some(b'/' | b'*')) => {
                out.push_str(&src[from..i]);
                let end = match next {
                    Some(b'/') => src[i..].find('\n').map(|n| i + n),
                    _ => src[i + 2..].find("*/").map(|n| i + n + 4),
                };
                let end = end.unwrap_or(src.len());
                space(&mut out, i, end);
                (from, i) = (end, end);
            }
            b'"' | b'\'' => {
                out.push_str(&src[from..=i]);
                let mut end = i + 1;
                while end < bytes.len() && bytes[end] != byte && bytes[end] != b'\n' {
                    end += if bytes[end] == b'\\' { 2 } else { 1 };
                }
                let end = end.min(bytes.len());
                space(&mut out, i + 1, end);
                from = end;
                i = if bytes.get(end) == Some(&byte) {
                    end + 1
                } else {
                    end
                };
            }
            b'`' | b'}' if byte == b'`' || resumes => {
                if resumes {
                    templates.pop();
                }
                out.push_str(&src[from..=i]);
                i += 1;
                from = i;
                while i < bytes.len() && bytes[i] != b'`' {
                    if bytes[i] == b'$' && bytes.get(i + 1) == Some(&b'{') {
                        break;
                    }
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i = i.min(bytes.len());
                space(&mut out, from, i);
                from = i;
                match bytes.get(i) {
                    Some(b'$') => {
                        templates.push(0);
                        i += 2;
                    }
                    Some(_) => i += 1,
                    None => {}
                }
            }
            _ => {
                if let Some(open) = templates.last_mut() {
                    match byte {
                        b'{' => *open += 1,
                        b'}' => *open -= 1,
                        _ => {}
                    }
                }
                i += 1;
            }
        }
    }
    out.push_str(src.get(from..).unwrap_or_default());
    out
}

/// The text of each double-quoted literal.
pub fn literals(text: &str) -> Vec<String> {
    let found = re!(r#""((?:\\.|[^"\\])*)""#).captures_iter(text);
    found.map(|own| unescape(&own[1])).collect()
}

pub fn unescape(raw: &str) -> String {
    let (mut out, mut chars) = (String::with_capacity(raw.len()), raw.chars());
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(own @ ('"' | '\\')) => out.push(own),
                Some(own) => out.extend(['\\', own]),
                None => out.push('\\'),
            },
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_go_and_strings_are_blanked_with_their_lines() {
        let src = "a /* x /* y */\n */ b // c\n\"// \\\" no\" 'x' '\\'' &'a r#\"d\"e\"# b\"f\"";
        assert_eq!(
            strip_rust(src, false),
            "a \n  b \n\"// \\\" no\" 'x' '\\'' &'a r#\"d\"e\"# b\"f\""
        );
        assert_eq!(
            strip_rust(src, true),
            "a \n  b \n\"        \" ' ' ' ' &'a \"   \" \" \""
        );
        assert_eq!(strip_rust("\"open", true), "\"   \"");
        assert_eq!(strip_rust("'é' x", true), "' ' x");
    }

    #[test]
    fn brackets_lists_and_fields_ignore_quoted_text() {
        assert_eq!(balanced("(a \")\" (b)) c", 0), Some(("a \")\" (b)", 11)));
        assert_eq!(balanced("(a", 0), None);
        assert_eq!(
            split_top("a, f(b, c), \"d,e\", "),
            ["a", "f(b, c)", "\"d,e\""]
        );
        let found =
            brace_structs("pub struct App { #[a(b)] pub(crate) x: Map<A, B>, y: fn(A) -> B }");
        let types = fields(found["App"]).into_iter().map(|own| own.ty);
        assert_eq!(types.collect::<Vec<_>>(), ["Map<A, B>", "fn(A) -> B"]);
        assert_eq!(chain(".a(1).b::<C>(2) + .c()", 0), [("a", 1), ("b", 6)]);
    }

    #[test]
    fn javascript_keeps_its_offsets_and_the_code_of_templates() {
        let src = "f({ a: 'x{', b: `y${ {c} }z` }) // {";
        let clean = blank_js(src);
        assert_eq!(clean, "f({ a: '  ', b: ` ${ {c} } ` })     ");
        assert_eq!(clean.len(), src.len());
    }
}
