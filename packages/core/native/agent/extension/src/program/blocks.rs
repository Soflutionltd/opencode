//! Text a program carries beside its code: `// @input: name <<'TAG'`, the text, then a line of just
//! the tag. The program reads it as `inputs.name`. Behaves as `packages/core/src/codemode/input-blocks.ts`.
use serde_json::{Map, Value};

pub struct Blocks {
    /// The program with empty lines in their place, so its lines keep their numbers.
    pub code: String,
    pub inputs: Map<String, Value>,
    /// A line of the program that equals the tag of a block, and the line that opened it.
    collision: Option<(usize, usize)>,
}

fn word(text: &str) -> Option<(&str, &str)> {
    let end = text
        .find(|own: char| !(own.is_ascii_alphanumeric() || matches!(own, '_' | '$')))
        .unwrap_or(text.len());
    let (name, rest) = text.split_at(end);
    (!name.is_empty() && !name.starts_with(|own: char| own.is_ascii_digit()))
        .then_some((name, rest))
}

/// The name and the tag of a line that opens a block.
fn opener(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim().strip_prefix("//")?.trim_start();
    let (name, rest) = word(rest.strip_prefix("@input:")?.trim_start())?;
    let rest = rest.trim_start().strip_prefix("<<")?.trim_start();
    let quote = rest.chars().next().filter(|own| matches!(own, '\'' | '"'));
    let rest = quote.map_or(rest, |_| rest.get(1..).unwrap_or(""));
    let (tag, rest) = word(rest)?;
    let rest = match quote {
        Some(own) => rest.strip_prefix(own)?,
        None => rest,
    };
    rest.is_empty().then_some((name, tag))
}

fn bare(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}

/// The program and its texts, or the line and the reason it cannot be read.
pub fn parse(source: &str) -> Result<Blocks, (usize, String)> {
    let lines = source.split('\n').collect::<Vec<_>>();
    let mut inputs = Map::new();
    let mut openers = Vec::new();
    let mut program = Vec::with_capacity(lines.len());
    // Once code has started, an opener without its end is a plain comment.
    let mut started = false;
    let mut at = 0;
    while let Some(line) = lines.get(at) {
        let found = opener(bare(line)).map(|(name, tag)| {
            let mut rest = lines.iter().skip(at + 1);
            (name, tag, rest.position(|own| bare(own) == tag))
        });
        let (name, tag, size) = match found {
            Some((name, tag, size)) if size.is_some() || !started => (name, tag, size),
            _ => {
                started |= !line.trim().is_empty();
                program.push(*line);
                at += 1;
                continue;
            }
        };
        if inputs.contains_key(name) {
            return Err((at + 1, format!("duplicate input block name \"{name}\"")));
        }
        let Some(size) = size else {
            let reason = format!("input block \"{name}\" has no closing {tag} line");
            return Err((at + 1, reason));
        };
        let text = lines.iter().skip(at + 1).take(size).copied();
        let text = text.collect::<Vec<_>>().join("\n");
        inputs.insert(name.into(), bare(&text).into());
        openers.push((tag, at));
        program.extend(std::iter::repeat_n("", size + 2));
        at += size + 2;
    }
    let collision = program.iter().enumerate().find_map(|(at, line)| {
        let mut before = openers.iter().rev();
        let own = before.find(|(tag, from)| *tag == bare(line) && *from < at)?;
        Some((at + 1, own.1 + 1))
    });
    Ok(Blocks {
        code: program.join("\n"),
        inputs,
        collision,
    })
}

impl Blocks {
    /// Why the program cannot be read, with a hint when a block may have ended early.
    pub fn explain(&self, message: &str) -> String {
        let Some((line, opener)) = self.collision else {
            return message.into();
        };
        let dot = if message.ends_with('.') { "" } else { "." };
        format!(
            "{message}{dot} Line {line} equals the tag of the input block opened at line {opener}; if the block ended early before line {line}, pick a tag the text doesn't contain."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_leaves_the_program() {
        let own = parse("//@input:a << \"END\"\nline ${x}\r\n\r\nEND\nreturn inputs.a").ok();
        let own = own.map(|own| (own.code, own.inputs["a"].clone()));
        let code = "\n\n\n\nreturn inputs.a".to_owned();
        assert_eq!(own, Some((code, "line ${x}\r\n".into())));
    }

    #[test]
    fn unfinished_and_repeated_ones_are_told() {
        let line = |text| parse(text).err().map(|own| own.0);
        assert_eq!(line("// @input: a <<X\nabc"), Some(1));
        assert_eq!(line("// @input: a <<X\nX\n// @input: a <<X\nX"), Some(3));
        assert_eq!(line("let a\n// @input: a <<X\nabc"), None);
        assert_eq!(line("// @input: a <<'X\nX"), None);
    }

    #[test]
    fn a_block_that_ended_early_is_hinted() {
        let own = parse("// @input: a <<X\nb\nX\nc\nX").ok();
        let own = own.map(|own| own.explain("Bad"));
        assert!(own.is_some_and(|own| own.contains("Line 5 equals") && own.contains("line 1;")));
    }
}
