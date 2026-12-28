//! The page and its styles in fewer bytes.
use super::script::string_end;
use crate::{re, repo::Failed};

const BLANKS: [char; 5] = [' ', '\t', '\n', '\u{c}', '\r'];
/// The tags beside which a space shows nothing.
const BLOCKS: &str = " !doctype html head body title meta link style base div section article aside main header footer nav ul ol li dl dt dd table thead tbody tfoot tr th td form fieldset legend p h1 h2 h3 h4 h5 h6 hr br pre ";

/// Styles without comments and the spaces that say nothing: those before a `:`, a `(` and around
/// an operator stay.
pub fn css(src: &str) -> Result<String, Failed> {
    let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    let (mut out, mut rest) = (String::with_capacity(src.len()), src);
    // The last token when it is one character, and what parts it from the next: a comment or a space.
    let (mut last, mut comment, mut blank) = (None, false, false);
    while let Some(c) = rest.chars().next() {
        if BLANKS.contains(&c) {
            blank = true;
            rest = &rest[1..];
            continue;
        }
        if let Some(after) = rest.strip_prefix("/*") {
            rest = after.split_once("*/").ok_or("unterminated CSS comment")?.1;
            comment = true;
            continue;
        }
        let before = src[..src.len() - rest.len()].chars().next_back();
        let url = matches!(c, 'u' | 'U') && !before.is_some_and(word);
        let url = url.then(|| re!(r#"^(?i:url)\([ \t\n\f\r]*(?:("(?:\\[\s\S]|[^"\\])*"|'(?:\\[\s\S]|[^'\\])*')[ \t\n\f\r]*|((?:\\[\s\S]|[^"'\\)])(?:\\[\s\S]|[^)\\])*)?)\)"#).captures(rest));
        let (token, length, next) = if let Some(own) = url.flatten() {
            let inner = own.get(1).map_or_else(
                || {
                    let own = own.get(2).map_or("", |own| own.as_str());
                    re!(r"((?:^|[^\\])(?:\\\\)*)[ \t\n\f\r]+$")
                        .replace(own, "$1")
                        .into_owned()
                },
                |own| own.as_str().to_owned(),
            );
            (format!("url({inner})"), own[0].len(), Some('u'))
        } else {
            let length = match c {
                '\\' => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
                '"' | '\'' => {
                    let own = rest.chars().collect::<Vec<_>>();
                    let end = string_end(&own, 0, c).unwrap_or(own.len()).min(own.len());
                    own[..end].iter().map(|c| c.len_utf8()).sum()
                }
                _ => c.len_utf8(),
            };
            let next = match c {
                '\\' => Some('\\'),
                '"' | '\'' => None,
                _ => Some(c),
            };
            (rest[..length].to_owned(), length, next)
        };
        if token == "}" && last == Some(';') {
            out.pop();
        }
        let words = last.is_some_and(word) && (word(c) || c == '(');
        let parts = blank || (comment && words);
        let open = last.is_some_and(|own| "{};,>~:(".contains(own));
        if parts && !out.is_empty() && !open && !"{};,>~)".contains(c) {
            out.push(' ');
        }
        out.push_str(&token);
        (last, comment, blank) = (next, false, false);
        rest = &rest[length..];
    }
    Ok(out)
}

/// A tag that opens or closes at the start of a text: whether it closes, and its name.
fn tag(text: &str) -> Option<(bool, String)> {
    let text = text.strip_prefix('<')?;
    let close = text.strip_prefix('/');
    let text = close.unwrap_or(text);
    let more = |c: char| !(c.is_ascii_alphanumeric() || matches!(c, ':' | '-'));
    let end = text.find(more)?;
    let ends = text[end..].starts_with(['/', '>']) || text[end..].starts_with(BLANKS);
    let valid = ends && text.starts_with(|c: char| c.is_ascii_alphabetic());
    valid.then(|| (close.is_some(), text[..end].to_ascii_lowercase()))
}

/// The length of a tag, past the values between quotes.
fn tag_length(text: &str) -> Option<usize> {
    let mut quote = None;
    for (at, c) in text.char_indices().skip(1) {
        match quote {
            Some(own) if own == c => quote = None,
            None if c == '>' => return Some(at + 1),
            None if matches!(c, '"' | '\'') => quote = Some(c),
            _ => {}
        }
    }
    None
}

fn conditional(comment: &str) -> bool {
    re!(r"^<!--(?:<!)?\[(?:if\b|endif\])").is_match(comment)
}

fn doctype(text: &str) -> bool {
    let start = text.get(..9);
    start.is_some_and(|own| own.eq_ignore_ascii_case("<!doctype"))
}

/// The name of the tag that comes next, past spaces and comments.
fn next_tag(mut text: &str) -> String {
    loop {
        text = text.trim_start_matches(BLANKS);
        if !text.starts_with("<!--") || conditional(text) {
            break;
        }
        let Some((_, after)) = text[4..].split_once("-->") else {
            return String::new();
        };
        text = after;
    }
    let own = tag(text).map(|(_, name)| name);
    own.unwrap_or_else(|| {
        if doctype(text) {
            "!doctype".into()
        } else {
            String::new()
        }
    })
}

fn block(name: &str) -> bool {
    !name.is_empty() && BLOCKS.contains(&format!(" {name} "))
}

/// A page without comments and the spaces that say nothing, its styles made smaller too. What
/// `script`, `textarea`, `pre` and `code` hold stays.
pub fn html(src: &str) -> Result<String, Failed> {
    let (mut out, mut rest) = (String::with_capacity(src.len()), src);
    let (mut last, mut kept) = (String::new(), 0_i32);
    while !rest.is_empty() {
        if rest.starts_with("<!--") {
            let end = rest[4..].find("-->").map(|at| at + 7);
            let (comment, after) = rest.split_at(end.unwrap_or(rest.len()));
            if kept != 0 || end.is_none() || conditional(comment) {
                out.push_str(comment);
            }
            rest = after;
            continue;
        }
        let own = tag(rest);
        if own.is_some() || rest.starts_with("<!") || rest.starts_with("<?") {
            let Some(length) = tag_length(rest) else {
                out.push_str(rest);
                break;
            };
            let (raw, after) = rest.split_at(length);
            rest = after;
            let Some((close, name)) = own else {
                out.push_str(raw);
                if kept == 0 {
                    last = if doctype(raw) {
                        "!doctype".into()
                    } else {
                        String::new()
                    };
                }
                continue;
            };
            let keeps = matches!(name.as_str(), "pre" | "code");
            if kept != 0 {
                out.push_str(raw);
                if keeps {
                    kept += if close { -1 } else { 1 };
                }
                if kept == 0 {
                    last = name;
                }
                continue;
            }
            let mut from = 0;
            for own in re!(r#""[^"]*"|'[^']*'|[ \t\n\f\r]+"#).find_iter(raw) {
                if !own.as_str().starts_with(['"', '\'']) {
                    out.push_str(&raw[from..own.start()]);
                    if !raw[own.end()..].starts_with('>') {
                        out.push(' ');
                    }
                    from = own.end();
                }
            }
            out.push_str(&raw[from..]);
            if !close && keeps {
                kept = 1;
            } else if !close && matches!(name.as_str(), "style" | "script" | "textarea") {
                let lower = rest.to_ascii_lowercase();
                let end = lower.match_indices("</").map(|(at, _)| at);
                let end = { end }.find(|at| tag(&rest[*at..]) == Some((true, name.clone())));
                let whole = end.and_then(|end| Some((end, end + rest[end..].find('>')? + 1)));
                let Some((end, after)) = whole else {
                    out.push_str(rest);
                    break;
                };
                let inner = &rest[..end];
                if name == "style" {
                    out.push_str(&css(inner)?);
                } else {
                    out.push_str(inner);
                }
                out.push_str(&format!("</{name}>"));
                rest = &rest[after..];
            }
            last = name;
            continue;
        }
        let first = rest.chars().next().map_or(0, char::len_utf8);
        let end = rest[first..].find('<').map_or(rest.len(), |at| at + first);
        let (text, after) = rest.split_at(end);
        rest = after;
        if kept != 0 {
            out.push_str(text);
            continue;
        }
        let text = re!(r"[ \t\n\f\r]+").replace_all(text, " ");
        let mut text = &*text;
        if out.is_empty() || block(&last) || out.ends_with(' ') {
            text = text.strip_prefix(' ').unwrap_or(text);
        }
        if rest.is_empty() || block(&next_tag(rest)) {
            text = text.strip_suffix(' ').unwrap_or(text);
        }
        if !text.is_empty() {
            out.push_str(text);
            last.clear();
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{css, html};

    #[test]
    fn styles_keep_what_they_say() {
        for (src, small) in [
            ("a { b : c ; }", "a{b :c}"),
            (
                "a :hover , b > c { d: calc( 1px + 2px ) }",
                "a :hover,b>c{d:calc(1px + 2px)}",
            ),
            ("a/* x */b", "a b"),
            ("a{b:url( 'c d' ) e}", "a{b:url('c d') e}"),
            ("a{b:url( c\\  )}", "a{b:url(c\\ )}"),
            ("a{b:\"c  }\"}", "a{b:\"c  }\"}"),
        ] {
            assert_eq!(css(src).as_deref(), Ok(small));
        }
        assert!(css("/* a").is_err());
    }

    #[test]
    fn a_page_keeps_what_it_shows() {
        for (src, small) in [
            (
                "<!DOCTYPE html>\n<p  a = \"b  c\" >  one <b>two</b> <!-- x --> three </p>\n",
                "<!DOCTYPE html><p a = \"b  c\">one <b>two</b> three</p>",
            ),
            (
                "<pre> a  <code> b </code> </pre> <p>",
                "<pre> a  <code> b </code> </pre><p>",
            ),
            (
                "<script> a  < b </SCRIPT ><style> a { } </style>",
                "<script> a  < b </script><style>a{}</style>",
            ),
            ("<!--[if IE]> a <![endif]-->", "<!--[if IE]> a <![endif]-->"),
            ("a < b", "a < b"),
        ] {
            assert_eq!(html(src).as_deref(), Ok(small));
        }
    }
}
