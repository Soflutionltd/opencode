//! Text whose descenders would be cut, in ways Rune cannot correct by itself:
//! 1. a monospace style with a tight line (`TOOL_CODE.lh(<17)`, or a ratio under 1.28) under
//!    `.truncate_fade` or `.live_text`;
//! 2. a single-line input with `.truncate_fade` whose line is under 20;
//! 3. a clip of both axes meant for the horizontal one, around text without room above and below.
//!
//! `// text-clip: ok` on the line, or above it, lets it be.
use super::Report;
use crate::{
    re,
    repo::{Failed, Repo, Source},
    scan::{around, balanced, compact, line_at, rx, split_top},
};
use std::collections::BTreeMap;

const SKIPPED: [&str; 4] = [
    "apps/desktop/src/shell/perf/",
    "apps/desktop/src/plugin_host/native/perf.rs",
    "apps/browser-engine/",
    "apps/office-engine/",
];
const TIGHT: f32 = 1.28;

struct Style {
    size: f32,
    line: f32,
    mono: bool,
    tool: bool,
    at: usize,
}

impl Style {
    fn tight(&self) -> bool {
        self.mono
            && if self.tool {
                self.line < 17.0
            } else {
                self.line / self.size < TIGHT
            }
    }
}

struct Code<'a> {
    text: &'a str,
    styles: BTreeMap<&'a str, Style>,
    numbers: BTreeMap<&'a str, f32>,
}

fn number(text: &str) -> Option<f32> {
    let text = text.trim().trim_end_matches("f32").trim_end_matches('_');
    text.starts_with(|c: char| c.is_ascii_digit())
        .then(|| text.parse().ok())?
}

fn zero(text: &str) -> bool {
    number(text) == Some(0.0)
}

/// The argument of the first `.lh(..)`.
fn line_of(text: &str) -> Option<&str> {
    re!(r"\.lh\s*\(\s*([^)]+)\s*\)")
        .captures(text)?
        .get(1)
        .map(|own| own.as_str())
}

/// Whether a line height is at least 20, or never less.
fn roomy(line: &str) -> bool {
    let least = re!(r"\.max\s*\(\s*([0-9]+(?:\.[0-9]+)?)\s*\)?")
        .captures(line)
        .and_then(|own| number(&own[1]));
    number(line).is_some_and(|line| line >= 20.0) || least.is_some_and(|least| least >= 20.0)
}

fn fades(text: &str) -> bool {
    re!(r"\.truncate_fade(?:_width)?\s*\(|\.live_text\s*\(").is_match(text)
}

/// The arguments of each call of a method.
fn calls<'a>(text: &'a str, names: &str) -> Vec<(String, &'a str)> {
    let calls = rx(&format!(r"\.({names})\s*\("));
    let calls = calls.captures_iter(text).filter_map(|own| {
        let end = own.get(0)?.end();
        Some((own[1].to_owned(), balanced(text, end - 1)?.0))
    });
    calls.collect()
}

/// A chain without what it gives to its children.
fn own(text: &str) -> String {
    let (mut out, mut from) = (String::new(), 0);
    for child in re!(r"\.(?:child|children)\s*\(").find_iter(text) {
        if child.start() < from {
            continue;
        }
        if let Some((_, end)) = balanced(text, child.end() - 1) {
            out.push_str(&text[from..child.start()]);
            out.push_str(".child()");
            from = end;
        }
    }
    out + &text[from..]
}

impl<'a> Code<'a> {
    fn new(text: &'a str) -> Self {
        let (mut styles, mut numbers) = (BTreeMap::new(), BTreeMap::new());
        for found in re!(r"\bconst\s+([A-Z_][A-Z0-9_]*)\s*:([^=]*)=\s*([^;]+);").captures_iter(text)
        {
            let (Some(name), Some(value)) = (found.get(1), found.get(3)) else {
                continue;
            };
            let (at, name, value) = (name.start(), name.as_str(), value.as_str());
            if let (Some(own), "f32") = (number(value), found[2].trim()) {
                numbers.insert(name, own);
            }
            let Some(line) = line_of(value).and_then(number) else {
                continue;
            };
            let tool = re!(r"\bTOOL_CODE\s*\.\s*lh\b").is_match(value);
            let size = re!(r"\bTextStyle::new\s*\(\s*([^,]+),")
                .captures(value)
                .and_then(|own| number(&own[1]));
            let mono = tool || re!(r"\.mono\s*\(\s*\)").is_match(value);
            if let Some(size) = if tool { Some(13.0) } else { size } {
                let style = Style {
                    size,
                    line,
                    mono,
                    tool,
                    at,
                };
                styles.insert(name, style);
            }
        }
        Self {
            text,
            styles,
            numbers,
        }
    }

    /// The expression around a place.
    fn expression(&self, at: usize) -> (&'a str, usize, usize) {
        let bytes = self.text.as_bytes();
        let near = |at: usize| bytes.get(at).copied().unwrap_or_default();
        let before = |at: usize| match bytes[at] {
            b';' | b',' => true,
            b'>' => at > 0 && bytes[at - 1] == b'=',
            b'=' => at > 0 && !b"=!<>".contains(&bytes[at - 1]) && !b">=".contains(&near(at + 1)),
            _ => false,
        };
        let (start, end) = around(self.text, at, before, |byte| b";,".contains(&byte));
        (&self.text[start..end], start, end)
    }

    /// What a name was last given before `at`, not far above.
    fn given(&self, name: &str, at: usize) -> &'a str {
        let from = self.text.floor_char_boundary(at.saturating_sub(3000));
        let lets = rx(&format!(r"\blet\s+(?:mut\s+)?{name}\b(?:\s*:[^=]+)?\s*="));
        let lets = lets
            .find_iter(&self.text[from..at])
            .map(|own| from + own.end())
            .collect::<Vec<_>>();
        let values = lets.into_iter().rev().map(|at| self.expression(at));
        values
            .into_iter()
            .find(|(_, _, end)| *end <= at)
            .map_or("", |(text, _, _)| text)
    }

    /// Whether a style is used, by its name, on text that fades.
    fn faded(&self, name: &str, from: usize) -> Option<usize> {
        let uses = rx(&format!(r"\.(?:font|live_text)\s*\([^)]*\b{name}\b"));
        let mut uses = uses
            .find_iter(&self.text[from..])
            .map(|own| from + own.start());
        uses.find(|at| fades(self.expression(*at).0))
    }

    /// Whether what is clipped has room above and below its text.
    fn clear(&self, chain: &str) -> bool {
        let chain = own(chain);
        let height = |text: &str| number(text).or_else(|| self.numbers.get(text.trim()).copied());
        let tall = |text: &str| height(text).is_some_and(|height| height >= 20.0);
        let some = |name: &str| {
            calls(&chain, name)
                .iter()
                .any(|(_, arg)| !arg.trim().is_empty() && !zero(arg))
        };
        let heights = calls(&chain, "h|min_h");
        re!(r"\.h_full\s*\(\s*\)").is_match(&chain)
            || heights
                .iter()
                .any(|(_, arg)| tall(arg) || re!(r"\+\s*[0-9]").is_match(arg))
            || calls(&chain, "size")
                .iter()
                .any(|(_, arg)| matches!(split_top(arg)[..], [_, height] if tall(height)))
            || some("py")
            || (some("pt") && some("pb"))
            || calls(&chain, "pin").iter().any(|(_, arg)| {
                let parts = split_top(arg);
                parts.len() == 4
                    && [1, 3]
                        .iter()
                        .all(|at| re!(r"^Some\s*\(").is_match(parts[*at]))
            })
    }
}

/// The last clip of a chain is the one that counts.
fn horizontal(chain: &str) -> bool {
    let chain = own(chain);
    let clips = re!(
        r"\.(clip_x|clip_fade_x(?:_edges|_linear)?|clip_y|clip_soft|clip_fade(?:_linear)?)\s*\("
    );
    clips
        .captures_iter(&chain)
        .last()
        .is_some_and(|own| own[1].starts_with("clip_x") || own[1].starts_with("clip_fade_x"))
}

fn read(source: &Source) -> Vec<(usize, String)> {
    let code = Code::new(source.clean());
    let text = code.text;
    let mut found = Vec::new();
    // 1. Tight styles with a name, then those written in place or in a `let`.
    for (name, own) in code.styles.iter().filter(|(_, own)| own.tight()) {
        if code.faded(name, 0).is_some() {
            found.push((own.at, format!("tight mono TextStyle `{name}` ({}/{}, ratio {:.2}) clips descenders under truncate_fade/live_text (use lh >= 20 or ratio >= {TIGHT})", own.size, own.line, own.line / own.size)));
        }
    }
    for own in
        re!(r"\bTOOL_CODE\s*\.\s*lh\s*\(|\bTextStyle::new\s*\(\s*([^,]+),").captures_iter(text)
    {
        let Some(at) = own.get(0).map(|own| own.start()) else {
            continue;
        };
        let line = &text[text[..at].rfind('\n').map_or(0, |at| at + 1)..at];
        if re!(r"\bconst\s+[A-Z_][A-Z0-9_]*\b").is_match(line) {
            continue;
        }
        let rest = &text[at..text.floor_char_boundary(at + 160)];
        let rest = rest.split([';', '\n']).next().unwrap_or_default();
        let Some(height) = line_of(rest).and_then(number) else {
            continue;
        };
        let (tight, shown) = match own.get(1) {
            None => (height < 17.0, format!("`TOOL_CODE.lh({height})`")),
            Some(size) => {
                let mono = re!(r"\.mono\s*\(\s*\)").is_match(rest);
                let ratio = number(size.as_str()).map(|size| height / size);
                (
                    mono && ratio.is_some_and(|ratio| ratio < TIGHT),
                    format!("tight mono TextStyle ({}/{height})", size.as_str()),
                )
            }
        };
        let bound = re!(r"\blet\s+(?:mut\s+)?([a-z_][a-z0-9_]*)\b[^=]*=").captures(line);
        let later = || {
            bound
                .and_then(|name| code.faded(&name[1], at))
                .is_some_and(|used| used - at < 1200)
        };
        // Written in `.font(..)`, it is the chain around that fades.
        let start = code.expression(at).1;
        let font = re!(r"\.font\s*\(\s*$").find(&text[..start]);
        let chain = code.expression(font.map_or(at, |own| own.start())).0;
        if tight && (fades(chain) || later()) {
            found.push((at, format!("{shown} clips descenders under truncate_fade/live_text (use `TOOL_CODE` 13/20, or a ratio >= {TIGHT})")));
        }
    }
    // 2. Inputs of one line.
    for own in re!(r"\.single_line\s*\(\s*\)").find_iter(text) {
        let (chain, start, _) = code.expression(own.start());
        let Some(call) = re!(r"\b(?:text_input|field)\s*\(").find(chain) else {
            continue;
        };
        let args = balanced(chain, call.end() - 1).map_or(vec![], |(args, _)| split_top(args));
        let Some(style) = args.get(1).filter(|_| chain.contains(".truncate_fade")) else {
            continue;
        };
        let named = code.styles.get(style).is_some_and(|own| {
            // Inter is 1.21 times its size high.
            own.line >= 20.0 || (own.size < 13.0 && own.line - own.size * 1.21 >= 2.0)
        });
        let local = re!(r"^[a-z_][a-z0-9_]*$").is_match(style);
        let given = if local { code.given(style, start) } else { "" };
        let given = calls(given, "lh").iter().any(|(_, line)| roomy(line));
        let written = calls(style, "lh").iter().any(|(_, line)| roomy(line));
        if !(written || named || given || code.clear(chain)) {
            found.push((start + call.start(), "single-line input with `.truncate_fade()` needs `lh >= 20.0` (or `.h(>= 20.0)`) to keep descenders unclipped".into()));
        }
    }
    // 3. Clips of both axes.
    const ROOM: &str = "add vertical clearance (`.h(>= 20)`, `.h_full()`, `.min_h(>= 20)`, `.py(...)`, or vertical `.pin(...)`)";
    for own in re!(r"\.clip_fade_linear\s*\(").find_iter(text) {
        let args = balanced(text, own.end() - 1).map_or(vec![], |(args, _)| split_top(args));
        let [left, top, right, bottom] = args[..] else {
            continue;
        };
        if !zero(top) || !zero(bottom) || (zero(left) && zero(right)) {
            continue;
        }
        let (chain, start, _) = code.expression(own.start());
        let name = re!(r"^\s*([a-z_][a-z0-9_]*)\s*\.").captures(chain);
        let whole = name
            .map_or("", |name| code.given(&name[1], start))
            .to_owned()
            + " "
            + chain;
        if !horizontal(&whole) && !code.clear(&whole) {
            found.push((own.start(), format!("horizontal-only `clip_fade_linear` clips both axes; prefer single-axis `.clip_fade_x_linear(left, right)` or {ROOM}")));
        }
    }
    for own in re!(r"\.clip_soft\s*\(\s*([^)]+)\s*\)")
        .captures_iter(text)
        .filter(|own| zero(&own[1]))
    {
        let Some(at) = own.get(0).map(|own| own.start()) else {
            continue;
        };
        let chain = code.expression(at).0;
        if !re!(r"^\s*row\s*\(\s*\)").is_match(chain) || horizontal(chain) {
            continue;
        }
        let fonts = re!(r"\.child\s*\(\s*(?:text|rich)\s*\([\s\S]*?\.font\s*\(").find_iter(chain);
        let fonts = fonts
            .filter_map(|own| Some(balanced(chain, own.end() - 1)?.0.trim()))
            .collect::<Vec<_>>();
        let tall = |font: &&str| {
            let line = line_of(font)
                .and_then(number)
                .or(code.styles.get(*font).map(|own| own.line));
            line.is_some_and(|line| line >= 20.0)
        };
        if !fonts.iter().all(tall) && !code.clear(chain) {
            found.push((at, format!("tight `row().clip_soft(0.0)` hugging `text(...)` clips both axes; prefer single-axis `.clip_x()` or {ROOM}")));
        }
    }
    found
        .into_iter()
        .map(|(at, text)| (line_at(source.clean(), at), text))
        .collect()
}

pub fn check(repo: &Repo, _: &[String]) -> Result<Report, Failed> {
    let (mut report, mut errors) = (Report::default(), 0);
    let words = [
        "TOOL_CODE",
        ".mono",
        ".single_line",
        ".clip_fade_linear",
        ".clip_soft",
    ];
    for own in &repo.sources {
        if SKIPPED.iter().any(|path| own.path.starts_with(path))
            || !words.iter().any(|word| own.text.contains(word))
        {
            continue;
        }
        for (line, text) in read(own)
            .into_iter()
            .filter(|(line, _)| !own.marked(*line, "// text-clip: ok"))
        {
            errors += 1;
            report.error(format!(
                "{}:{line}  {text}: {}",
                own.path,
                compact(own.line(line))
            ));
        }
    }
    Ok(report.count("text clip", errors))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<usize> {
        read(&Source::new("a.rs", text))
            .into_iter()
            .map(|(line, _)| line)
            .collect()
    }

    #[test]
    fn text_without_room_is_found() {
        assert_eq!(
            lines(
                "const T: TextStyle = TOOL_CODE.lh(16.0);\nfn a() { text(x).font(T).truncate_fade() }"
            ),
            [1]
        );
        assert_eq!(
            lines(
                "fn a() { text(x).font(TextStyle::new(13.0, W).mono().lh(16.0)).truncate_fade() }"
            ),
            [1]
        );
        assert_eq!(
            lines("fn a() {\n let s = TOOL_CODE.lh(15.0);\n text(x).font(s).live_text(y) }"),
            [2]
        );
        assert_eq!(
            lines("fn a() { text_input(b, S).single_line().truncate_fade() }"),
            [1]
        );
        assert_eq!(
            lines("fn a() { row().w(a).clip_fade_linear(4.0, 0.0, 4.0, 0.0) }"),
            [1]
        );
        assert_eq!(
            lines("fn a() { row().child(text(x).font(S)).clip_soft(0.0) }"),
            [1]
        );
    }

    #[test]
    fn text_with_room_is_not() {
        for text in [
            "const T: TextStyle = TOOL_CODE.lh(20.0);\nfn a() { text(x).font(T).truncate_fade() }",
            "const T: TextStyle = TOOL_CODE.lh(16.0);\nfn a() { text(x).font(T) }",
            "fn a() { text_input(b, S.lh(20.0)).single_line().truncate_fade() }",
            "fn a() { let s = s.lh(line.max(20.0)); text_input(b, s).single_line().truncate_fade() }",
            "fn a() { row().h(24.0).clip_fade_linear(4.0, 0.0, 4.0, 0.0) }",
            "fn a() { let c = row().py(2.0); c.clip_fade_linear(4.0, 0.0, 4.0, 0.0) }",
            "fn a() { row().child(text(x).font(S.lh(20.0))).clip_soft(0.0) }",
            "fn a() { row().child(text(x).font(S)).clip_soft(0.0).clip_x() }",
        ] {
            assert!(lines(text).is_empty(), "{text}");
        }
    }
}
