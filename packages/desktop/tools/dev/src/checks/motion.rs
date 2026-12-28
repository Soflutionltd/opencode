//! How what opens and closes in a conversation is built, so that it moves smoothly:
//! 1. a box that closes to `.h(0.0)` around children is a `col()`, not an `el()` that stretches
//!    them on the first frame;
//! 2. `.virtual_rows(..)` with an animated `.growth(..)` also has `.whole_rows()`;
//! 3. the `Drum` of a reasoning row keeps the inset of its trigger, and the parts of a header do
//!    not go outside it with a negative `.mt(..)`;
//! 4. what is `.sticky_top(..)` has an opaque `.fill(..)`, or `// motion-check: spacer`;
//! 5. the parent of what closes has no `.gap(..)`, and `if open || closing` does not change the
//!    height of a header.
//!
//! `// motion-check: ok` on the line, or above it, lets it be.
use super::Report;
use crate::{
    re,
    repo::{Failed, Repo, Source},
    scan::{around, balanced, chain, line_at, rx},
};
use std::ops::Range;

/// The statement around a place.
fn statement(code: &str, at: usize) -> Range<usize> {
    let (start, end) = around(
        code,
        at,
        |at| code.as_bytes()[at] == b';',
        |byte| byte == b';',
    );
    start..end
}

/// The bodies of the functions of a file.
fn functions(code: &str) -> Vec<(&str, Range<usize>)> {
    let bytes = code.as_bytes();
    let found = re!(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)\b")
        .captures_iter(code)
        .filter_map(|own| {
            let (mut at, mut depth) = (own.get(0)?.end(), 0_i32);
            // Past the arguments, what it returns and its bounds.
            while at < bytes.len() && (depth > 0 || !matches!(bytes[at], b'{' | b';')) {
                match bytes[at] {
                    b'(' | b'<' => depth += 1,
                    b')' => depth -= 1,
                    b'>' if !matches!(bytes[at - 1], b'-' | b'=') => depth -= 1,
                    _ => {}
                }
                at += 1;
            }
            let (body, _) = balanced(code, at).filter(|_| bytes.get(at) == Some(&b'{'))?;
            Some((own.get(1)?.as_str(), at + 1..at + 1 + body.len()))
        });
    found.collect()
}

/// A chain without what its calls are given.
fn outline(text: &str) -> String {
    let (mut out, mut depth) = (String::new(), 0_i32);
    for c in text.chars() {
        let closes = matches!(c, ')' | ']' | '}');
        depth -= i32::from(closes && depth > 0);
        if depth == 0 {
            out.push(c);
        }
        depth += i32::from(matches!(c, '(' | '[' | '{'));
    }
    out
}

/// The name that a statement calls methods on.
fn receiver(statement: &str) -> Option<&str> {
    let own = re!(r"^\s*(?:let\s+(?:mut\s+)?\w+\s*=\s*)?(?:\w+\s*=\s*)?(\w+)\s*\.")
        .captures(statement)?;
    let name = own.get(1)?.as_str();
    (!["col", "el", "row"].contains(&name)).then_some(name)
}

/// Every value a name is given in some code, since it was last declared.
fn given<'a>(code: &'a str, name: &str) -> Vec<&'a str> {
    let declared = rx(&format!(r"\blet\s+(?:mut\s+)?{name}\b"))
        .find_iter(code)
        .last();
    let code = &code[declared.map_or(0, |own| own.start())..];
    let values = rx(&format!(r"\b{name}\s*=[^=][\s\S]*?;"));
    values.find_iter(code).map(|own| own.as_str()).collect()
}

fn opaque(text: &str) -> bool {
    re!(r"\.fill\s*\(").find_iter(text).any(|own| {
        let color = balanced(text, own.end() - 1).map_or("", |(color, _)| color).trim();
        let clear = re!(
            r"(?i)\btransparent\b|\.alpha\s*\(\s*0(?:\.0*)?(?:_?f32)?\s*\)|\b(?:rgba|srgba|hsla|oklcha|Color::new)\s*\([^)]*,\s*0(?:\.0*)?(?:_?f32)?\s*\)"
        );
        !color.is_empty() && !clear.is_match(color)
    })
}

fn read(source: &Source) -> Vec<(usize, String)> {
    let code = source.code();
    let functions = functions(code);
    let within = |at: usize| {
        let mut own = functions
            .iter()
            .map(|(_, body)| body)
            .filter(|body| body.contains(&at));
        own.next_back().cloned().unwrap_or(0..code.len())
    };
    // What the function did before this statement.
    let before = |at: usize, statement: &Range<usize>| {
        &code[within(at).start.min(statement.start)..statement.start]
    };
    let mut found = Vec::new();

    for own in re!(r"\.h\s*\(\s*0(?:\.0*)?(?:_?f32)?\s*\)").find_iter(code) {
        let at = own.start();
        let whole = statement(code, at);
        let child = re!(r"\.child(?:ren)?\s*\(");
        let holds = child.is_match(&code[at..whole.end]);
        if holds && re!(r"\bel\s*\(\s*\)").is_match(&code[whole.clone()]) {
            found.push((at, "collapse `.h(0.0)` wrapper uses `el()` instead of `col()` (cross-stretches children on Frame 0)".to_owned()));
            continue;
        }
        // `let held = el(); .. if open { held } else { held.h(0.0) }.child(..)`.
        let Some(name) = re!(r"\b([a-z_][a-z0-9_]*)\s*$")
            .captures(&code[whole.start..at])
            .map(|own| own[1].to_owned())
        else {
            continue;
        };
        let body = within(at);
        let after = &code[at..body.end.min(code.floor_char_boundary(at + 400))];
        let holds = holds
            || rx(&format!(r"\b{name}\s*\.child(?:ren)?\s*\(")).is_match(after)
            || re!(r"^\.h\s*\([^)]*\)\s*\}\s*\.child(?:ren)?\s*\(").is_match(after);
        if holds
            && rx(&format!(r"\blet\s+(?:mut\s+)?{name}\s*=\s*el\s*\(\s*\)"))
                .is_match(&code[body.start..at])
        {
            found.push((
                at,
                format!(
                    "collapse `.h(0.0)` wrapper `{name}` initialized with `el()` instead of `col()`"
                ),
            ));
        }
    }
    for own in re!(r#"\bel\s*\(\s*\)\s*\.key\s*\(\s*"(body-wrap|steps-box|summary-box)"\s*\)"#)
        .captures_iter(code)
    {
        let at = own.get(0).map_or(0, |own| own.start());
        found.push((
            at,
            format!("`{}` container must use `col()`, not `el()`", &own[1]),
        ));
    }

    for own in re!(r"\.virtual_rows(?:_key_with)?\s*\(").find_iter(code) {
        let whole = statement(code, own.start());
        let mut texts = vec![&code[whole.clone()]];
        if let Some(name) = receiver(texts[0]) {
            texts.extend(given(before(own.start(), &whole), name));
        }
        let grows = re!(r"\.growth\s*\(").find_iter(&texts.join("\n")).count();
        let still = re!(r"\.growth\s*\(\s*(?:rune::)?GrowthSpec::default\(\)\s*\)")
            .find_iter(&texts.join("\n"))
            .count();
        if grows > still
            && !texts
                .iter()
                .any(|text| re!(r"\.whole_rows\s*\(\s*\)").is_match(text))
        {
            found.push((
                own.start(),
                "animated `.growth(...)` with `.virtual_rows(` must call `.whole_rows()`".into(),
            ));
        }
    }

    for (_, body) in functions
        .iter()
        .filter(|(name, _)| *name == "reasoning_in_row")
    {
        for own in re!(r"\bDrum::new\s*\(").find_iter(&code[body.clone()]) {
            let at = body.start + own.start();
            let inset = re!(
                r"\.pad_y\s*\(\s*(?:(?:crate::style::)?TRIGGER_INSET|6(?:\.0*)?(?:_?f32)?)\s*\)"
            );
            if !inset.is_match(&code[statement(code, at)]) {
                found.push((at, "`Drum` inside `reasoning_in_row` must set `.pad_y(TRIGGER_INSET)` so it sits flush inside the 28 pt trigger".into()));
            }
        }
    }
    // The methods called on the parts of a header, or when it is made.
    let calls = |code: &str, names: &str| {
        let parts = rx(&format!(
            r"(?:^|[^.:\w])({names})\b(?:\s*=\s*(?:col|row|el)\s*\(\s*\))?"
        ));
        let mut found = Vec::new();
        for own in parts.captures_iter(code) {
            let (Some(all), name) = (own.get(0), own[1].to_owned()) else {
                continue;
            };
            let calls = chain(code, all.end()).into_iter();
            found.extend(calls.map(|(method, at)| (name.clone(), method.to_owned(), at)));
        }
        found
    };
    for (name, _, at) in calls(code, "head|trigger|bar|lane|out")
        .into_iter()
        .filter(|(_, method, _)| method == "mt")
    {
        if re!(r"^mt\s*\(\s*-").is_match(&code[at..]) {
            found.push((at, format!("disclosure header/wrapper `{name}` uses negative `.mt(-...)` (leaks outside header box)")));
        }
    }

    for own in re!(r"\.sticky_top\s*\(").find_iter(code) {
        let whole = statement(code, own.start());
        let text = &code[whole.clone()];
        let again = receiver(text).filter(|name| rx(&format!(r"^\s*{name}\s*=")).is_match(text));
        let filled = |name| {
            given(before(own.start(), &whole), name)
                .into_iter()
                .any(opaque)
        };
        if !opaque(text)
            && !again.is_some_and(filled)
            && !source.marked(line_at(code, own.start()), "// motion-check: spacer")
        {
            found.push((own.start(), "`.sticky_top(` without an opaque `.fill(` (add `.fill(p.bg_base)` or `// motion-check: spacer`)".into()));
        }
    }

    // The names that hold a box that closes, and where they do.
    let boxes = re!(
        r#"\blet\s+(?:mut\s+)?([a-z_][a-z0-9_]*)\s*=[^;]*?\.key\s*\(\s*"(steps-box|summary-box)"\s*\)"#
    );
    let boxes = boxes.captures_iter(code).map(|own| {
        let at = own.get(0).map_or(0, |own| own.start());
        (
            rx(&format!(r"\b{}\b", &own[1])),
            own[2].to_owned(),
            within(at),
        )
    });
    let boxes = boxes.collect::<Vec<_>>();
    for own in re!(r"\.child(?:ren)?\s*\(").find_iter(code) {
        let Some((child, _)) = balanced(code, own.end() - 1) else {
            continue;
        };
        let direct = re!(r#"\b(body_slot)\s*\(|"(steps-box|summary-box)""#).captures(child);
        let direct = direct.and_then(|own| Some(own.get(1).or(own.get(2))?.as_str()));
        let named = || {
            boxes
                .iter()
                .find(|(name, _, body)| body.contains(&own.start()) && name.is_match(child))
        };
        let Some(kind) = direct.or_else(|| Some(named()?.1.as_str())) else {
            continue;
        };
        let whole = statement(code, own.start());
        let text = &code[whole.clone()];
        let mut texts =
            receiver(text).map_or(vec![], |name| given(before(own.start(), &whole), name));
        texts.push(text);
        if texts
            .into_iter()
            .any(|text| re!(r"\.gap\s*\(").is_match(&outline(text)))
        {
            found.push((own.start(), format!("disclosure parent chaining `{kind}` must not set `.gap(` (leaves a residual flex gap while closing)")));
        }
    }
    let conditions = re!(
        r"\bif\b[^{;]*?(?:\bopen\s*\|\|\s*(?:shutting|closing)\b|\b(?:shutting|closing)\s*\|\|\s*open\b)[^{;]*?\{"
    );
    for own in conditions.find_iter(code) {
        let Some((body, _)) = balanced(code, own.end() - 1) else {
            continue;
        };
        for (name, method, at) in calls(body, "head|trigger|bar|lane|out|c|card") {
            if ["pt", "pb", "py", "mt", "mb", "my"].contains(&method.as_str()) {
                found.push((own.end() + at, format!("conditional in-flow `.{method}(` on disclosure header/wrapper `{name}` inside `if open || shutting/closing` (causes single-frame jump on state transitions)")));
            }
        }
    }
    let found = found
        .into_iter()
        .map(|(at, text)| (line_at(code, at), text));
    found
        .filter(|(line, _)| !source.marked(*line, "// motion-check: ok"))
        .collect()
}

pub fn check(repo: &Repo, _: &[String]) -> Result<Report, Failed> {
    let (mut report, mut files, mut errors) = (Report::default(), 0, 0);
    for own in repo.under("crates/session-view/src/") {
        files += 1;
        for (line, text) in read(own) {
            errors += 1;
            report.error(format!("{}:{line}: {text}", own.path));
        }
    }
    report.say(format!(
        "motion-check: {files} files scanned, errors: {errors}"
    ));
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(body: &str) -> usize {
        read(&Source::new(
            "a.rs",
            &format!("fn reasoning_in_row(a: A<B>) -> C {{\n{body}\n}}"),
        ))
        .len()
    }

    #[test]
    fn what_would_jump_is_found() {
        for body in [
            "el().h(0.0).child(x)",
            "let held = el(); out.child(if open { held } else { held.h(0.0) }.child(x))",
            "el().key(\"steps-box\")",
            "col().growth(G::new()).virtual_rows(a)",
            "let mut s = col().growth(G::new()); s = s.w(1.0); s.virtual_rows(a)",
            "Drum::new(x)",
            "let head = row().mt(-2.0);",
            "let x = head.w(1.0).mt(-2.0);",
            "row().sticky_top(0.0).fill(TRANSPARENT)",
            "col().gap(4.0).child(body_slot(x))",
            "let b = col().key(\"summary-box\"); let mut p = col(); p = p.gap(2.0); p.child(b)",
            "if open || closing { head = head.pb(2.0); }",
        ] {
            assert_eq!(found(body), 1, "{body}");
        }
    }

    #[test]
    fn what_is_built_well_is_not() {
        for body in [
            "col().h(0.0).child(x)",
            "el().h(0.0)",
            "col().growth(GrowthSpec::default()).virtual_rows(a)",
            "col().growth(G::new()).whole_rows().virtual_rows(a)",
            "Drum::new(x).pad_y(TRIGGER_INSET)",
            "let head = row().child(col().mt(-2.0));",
            "row().sticky_top(0.0).fill(p.bg_base)",
            "let mut r = row().fill(p.bg_base); r = r.sticky_top(0.0);",
            "row().sticky_top(0.0) // motion-check: spacer",
            "col().child(body_slot(x).gap(4.0))",
            "if open || closing { head = head.opacity(1.0); }",
            "row().sticky_top(0.0) // motion-check: ok",
        ] {
            assert_eq!(found(body), 0, "{body}");
        }
    }
}
