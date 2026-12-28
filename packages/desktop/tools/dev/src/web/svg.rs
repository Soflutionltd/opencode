//! The drawings of the icons: which of them the page accepts (the same limits as
//! `rune-theme-opencode/src/pack.rs`), and the same drawings in fewer bytes.
use crate::re;

const MAX_BODY: usize = 64 * 1024;
const MAX_DEPTH: usize = 32;
const SHAPES: [&str; 8] = [
    "path", "rect", "circle", "ellipse", "line", "polygon", "polyline", "use",
];
const GROUPS: [&str; 7] = [
    "g",
    "defs",
    "clipPath",
    "mask",
    "linearGradient",
    "radialGradient",
    "stop",
];
const LENGTHS: [&str; 20] = [
    "x",
    "y",
    "x1",
    "y1",
    "x2",
    "y2",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "width",
    "height",
    "dx",
    "dy",
    "fx",
    "fy",
    "stroke-width",
    "stroke-miterlimit",
    "points",
];
const SHARES: [&str; 5] = [
    "opacity",
    "fill-opacity",
    "stroke-opacity",
    "stop-opacity",
    "offset",
];

struct Attr<'a> {
    name: &'a str,
    quote: char,
    value: &'a str,
}

#[derive(PartialEq)]
enum End {
    /// `</name>`
    Close,
    /// `<name/>`
    Alone,
    Open,
}

struct Tag<'a> {
    name: &'a str,
    attrs: Vec<Attr<'a>>,
    end: End,
}

fn name(text: &str) -> Option<(&str, &str)> {
    let more = |c: char| !(c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-'));
    let end = text.find(more).unwrap_or(text.len());
    let starts = text.starts_with(|c: char| c.is_ascii_alphabetic());
    starts.then(|| text.split_at(end))
}

fn trim(text: &str) -> &str {
    text.trim_start_matches([' ', '\t', '\n', '\r'])
}

fn tags(body: &str) -> Result<Vec<Tag<'_>>, &'static str> {
    let (mut found, mut rest) = (Vec::new(), trim(body));
    while !rest.is_empty() {
        rest = rest
            .strip_prefix('<')
            .ok_or("contains text outside its tags")?;
        let close = rest.strip_prefix('/');
        let (tag, after) = name(close.unwrap_or(rest)).ok_or("has an invalid tag name")?;
        let mut tag = Tag {
            name: tag,
            attrs: vec![],
            end: End::Open,
        };
        rest = trim(after);
        if close.is_some() {
            tag.end = End::Close;
            rest = rest
                .strip_prefix('>')
                .ok_or("has a malformed closing tag")?;
        }
        while tag.end == End::Open {
            if let Some(after) = rest.strip_prefix('>') {
                rest = after;
                break;
            }
            if let Some(after) = rest.strip_prefix("/>") {
                tag.end = End::Alone;
                rest = after;
                break;
            }
            let (name, after) = name(rest).ok_or("has a malformed or unclosed tag")?;
            let after = trim(after)
                .strip_prefix('=')
                .ok_or("has an attribute without a value")?;
            let after = trim(after);
            let quote = after.chars().next().filter(|own| matches!(own, '"' | '\''));
            let quote = quote.ok_or("has an attribute without quotes")?;
            let own = after[1..].split_once(quote);
            let (value, after) = own.ok_or("has an unclosed quote")?;
            tag.attrs.push(Attr { name, quote, value });
            rest = trim(after);
        }
        found.push(tag);
        rest = trim(rest);
    }
    Ok(found)
}

/// Why the page would refuse this drawing.
pub fn check(body: &str) -> Result<(), &'static str> {
    if body.is_empty() || body.len() > MAX_BODY || body.contains('\0') {
        return Err("has an invalid length or a zero byte");
    }
    let (mut open, mut shape) = (Vec::new(), false);
    for tag in tags(body)? {
        if !SHAPES.contains(&tag.name) && !GROUPS.contains(&tag.name) {
            return Err("uses a tag that is not allowed");
        }
        for attr in &tag.attrs {
            let name = attr.name.to_ascii_lowercase();
            if name.starts_with("on") {
                return Err("uses an attribute that is not allowed");
            }
            if matches!(name.as_str(), "href" | "xlink:href") && !attr.value.trim().starts_with('#')
            {
                return Err("refers to something outside itself");
            }
            if tag.name == "path" && attr.name == "d" && path(attr.value, 0).is_none() {
                return Err("has an invalid path");
            }
        }
        match tag.end {
            End::Close if open.pop() != Some(tag.name) => {
                return Err("has a mismatched closing tag");
            }
            End::Close => continue,
            End::Open if open.len() >= MAX_DEPTH => return Err("is nested too deep"),
            End::Open => open.push(tag.name),
            End::Alone => {}
        }
        if tag.name == "path" && !tag.attrs.iter().any(|attr| attr.name == "d") {
            return Err("has a path without its data");
        }
        shape |= SHAPES.contains(&tag.name);
    }
    if !open.is_empty() {
        return Err("has unclosed tags");
    }
    if shape { Ok(()) } else { Err("draws nothing") }
}

/// A number with so many decimals at most, a tie going away from zero. A huge one stays as it is.
fn round(value: f64, decimals: usize, raw: &str) -> String {
    let size = value.abs();
    if size >= 1e15 {
        return raw.to_owned();
    }
    // Rust gives a tie to the even digit. Only a number with this few binary decimals can be one,
    // and the next number up then rounds as wanted.
    let fine = size * f64::from(1_u32 << (decimals + 1));
    let size = if fine.fract() == 0.0 {
        size.next_up()
    } else {
        size
    };
    let mut text = format!("{size:.decimals$}");
    if decimals > 0 {
        text.truncate(text.trim_end_matches('0').trim_end_matches('.').len());
    }
    if value < 0.0 && text != "0" {
        format!("-{text}")
    } else {
        text
    }
}

fn parse(text: &str) -> Option<f64> {
    text.parse().ok().filter(|value: &f64| value.is_finite())
}

/// Reads the data of a path.
struct Path<'a> {
    rest: &'a str,
}

impl<'a> Path<'a> {
    fn blanks(&mut self) {
        self.rest = self
            .rest
            .trim_start_matches([' ', '\t', '\n', '\r', '\u{c}']);
    }

    fn comma(&mut self) {
        self.blanks();
        if let Some(rest) = self.rest.strip_prefix(',') {
            self.rest = rest;
            self.blanks();
        }
    }

    fn number(&mut self) -> Option<(f64, &'a str)> {
        let own = re!(r"^[+-]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][+-]?[0-9]+)?").find(self.rest)?;
        let value = parse(own.as_str()).filter(|value| value.abs() <= f64::from(f32::MAX))?;
        self.rest = &self.rest[own.end()..];
        self.comma();
        Some((value, own.as_str()))
    }

    fn flag(&mut self) -> Option<&'a str> {
        let flag = self.rest.get(..1).filter(|own| matches!(*own, "0" | "1"))?;
        self.rest = &self.rest[1..];
        self.comma();
        Some(flag)
    }
}

/// The data of a path with its numbers rounded, or nothing if it is not valid. What parts two
/// numbers goes after a letter, before a `-` and after a flag of an arc.
fn path(data: &str, decimals: usize) -> Option<String> {
    let mut own = Path { rest: data };
    let (mut out, mut letter, mut after_number) = (String::new(), None, false);
    own.blanks();
    while let Some(c) = own.rest.chars().next() {
        if c.is_ascii_alphabetic() {
            if letter.is_none() && !matches!(c, 'M' | 'm') {
                return None;
            }
            own.rest = &own.rest[1..];
            own.blanks();
            out.push(c);
            letter = Some(c);
            after_number = false;
        } else if !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))
            || matches!(letter, None | Some('Z' | 'z'))
        {
            return None;
        }
        let command = letter?;
        // Which of the values are flags.
        let values = match command.to_ascii_uppercase() {
            'Z' => "",
            'H' | 'V' => "n",
            'M' | 'L' | 'T' => "nn",
            'S' | 'Q' => "nnnn",
            'C' => "nnnnnn",
            'A' => "nnnffnn",
            _ => return None,
        };
        for kind in values.chars() {
            let text = if kind == 'f' {
                own.flag()?.to_owned()
            } else {
                let (value, raw) = own.number()?;
                round(value, decimals, raw)
            };
            if after_number && !text.starts_with('-') {
                out.push(' ');
            }
            out.push_str(&text);
            after_number = kind == 'n';
        }
        // More pairs after a move are lines.
        letter = Some(match command {
            'M' => 'L',
            'm' => 'l',
            own => own,
        });
        own.comma();
    }
    letter.map(|_| out)
}

fn parts(text: &str) -> bool {
    text.chars().all(|c| c.is_whitespace() || c == ',')
}

fn numbers(raw: &str, decimals: usize) -> Option<String> {
    let (mut out, mut end) = (String::new(), 0);
    for own in re!(r"[+-]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][+-]?[0-9]+)?").find_iter(raw) {
        if !parts(&raw[end..own.start()]) {
            return None;
        }
        let text = round(parse(own.as_str())?, decimals, own.as_str());
        if end > 0 && !text.starts_with('-') {
            out.push(' ');
        }
        out.push_str(&text);
        end = own.end();
    }
    (end > 0 && parts(&raw[end..])).then_some(out)
}

/// One number, with its unit. With `seen`, one above zero does not become zero.
fn single(raw: &str, decimals: usize, seen: bool) -> Option<String> {
    let own =
        re!(r"^\s*([+-]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][+-]?[0-9]+)?)\s*(%|[a-zA-Z]*)\s*$");
    let own = own.captures(raw)?;
    let value = parse(&own[1])?;
    let text = round(value, decimals, &own[1]);
    (!seen || value <= 0.0 || text != "0").then(|| text + &own[2])
}

fn view_box(raw: &str, decimals: usize) -> Option<String> {
    let own = raw
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|own| !own.is_empty());
    let own = own
        .map(|own| Some((parse(own)?, own)))
        .collect::<Option<Vec<_>>>()?;
    let text = own
        .iter()
        .map(|(value, raw)| round(*value, decimals, raw))
        .collect::<Vec<_>>();
    let empty = |side: usize| own[side].0 > 0.0 && text[side] == "0";
    (own.len() == 4 && !empty(2) && !empty(3)).then(|| text.join(" "))
}

fn transform(raw: &str, decimals: usize) -> Option<String> {
    let (mut out, mut end) = (String::new(), 0);
    for own in re!(r"([a-zA-Z]+)\s*\(([^)]*)\)").captures_iter(raw) {
        let (whole, kind) = (own.get(0)?, &own[1]);
        // A factor or an angle needs more decimals than a length.
        let decimals = match kind {
            "translate" => decimals,
            "matrix" | "rotate" | "scale" | "skewX" | "skewY" => decimals.max(4),
            _ => return None,
        };
        if !parts(&raw[end..whole.start()]) {
            return None;
        }
        let values = numbers(&own[2], decimals).unwrap_or_else(|| own[2].to_owned());
        out += &format!("{kind}({values})");
        end = whole.end();
    }
    (end > 0 && parts(&raw[end..])).then_some(out)
}

/// The drawing with its numbers rounded to what its size can show, if that is shorter.
pub fn compact(body: &str, view: f64) -> String {
    let Some(tags) = tags(body).ok().filter(|_| !body.contains("<text")) else {
        return body.to_owned();
    };
    let decimals = if view <= 64.0 {
        2
    } else if view <= 512.0 {
        1
    } else {
        0
    };
    let mut out = String::new();
    for tag in tags {
        if tag.end == End::Close {
            out += &format!("</{}>", tag.name);
            continue;
        }
        // What a gradient holds is a share of the shape, unless it says otherwise.
        let gradient = matches!(tag.name, "linearGradient" | "radialGradient");
        let units =
            |own: &Attr| own.name == "gradientUnits" && own.value.trim() == "userSpaceOnUse";
        let share = gradient && !tag.attrs.iter().any(units);
        let lengths = if share { decimals.max(3) } else { decimals };
        out += &format!("<{}", tag.name);
        for Attr { name, quote, value } in tag.attrs {
            let small = match name {
                "d" if tag.name == "path" => path(value, decimals),
                "transform" | "gradientTransform" => transform(value, lengths),
                "viewBox" => view_box(value, decimals),
                "points" => numbers(value, decimals),
                _ if SHARES.contains(&name) => single(value, 3, false),
                _ if LENGTHS.contains(&name) => single(value, lengths, name == "stroke-width"),
                _ => None,
            };
            let value = small.as_deref().unwrap_or(value);
            out += &format!(" {name}={quote}{value}{quote}");
        }
        out += if tag.end == End::Alone { "/>" } else { ">" };
    }
    if out.len() < body.len() {
        out
    } else {
        body.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::{check, compact, round};

    #[test]
    fn a_tie_goes_away_from_zero() {
        for (value, decimals, text) in [
            (0.125, 2, "0.13"),
            (-0.125, 2, "-0.13"),
            (0.375, 2, "0.38"),
            (2.5, 0, "3"),
            (1.005, 2, "1"),
            (-0.001, 2, "0"),
            (10.0, 0, "10"),
            (0.25, 2, "0.25"),
        ] {
            assert_eq!(round(value, decimals, ""), text);
        }
    }

    #[test]
    fn a_drawing_gets_shorter_or_is_refused() {
        let body = "<g> <path d=\"M 1.234567 , 2 l -3.10 4 a1 1 0 0 1 2 2z\" fill='red'/> </g>";
        let small = compact(body, 24.0);
        assert_eq!(
            small,
            "<g><path d=\"M1.23 2l-3.1 4a1 1 0 012 2z\" fill='red'/></g>"
        );
        assert_eq!(check(&small), Ok(()));
        for wrong in [
            "",
            "text",
            "<g></g>",
            "<g><path d=\"M0 0\"/>",
            "<path d=\"L0 0\"/>",
            "<path/>",
            "<script/>",
            "<path onload=\"x\" d=\"M0 0\"/>",
            "<use href=\"https://example.com\"/>",
            "<!-- a --><path d=\"M0 0\"/>",
        ] {
            assert!(check(wrong).is_err(), "{wrong}");
        }
    }
}
