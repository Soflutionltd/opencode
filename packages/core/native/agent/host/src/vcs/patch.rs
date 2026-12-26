//! Cuts what `git diff` prints into one patch per file.
use std::collections::BTreeMap;

pub struct Patch {
    pub text: String,
    pub truncated: bool,
}

/// What stands for a change too large to show, or without text.
pub fn empty(file: &str) -> String {
    let line = "=".repeat(67);
    format!("Index: {file}\n{line}\n--- {file}\t\n+++ {file}\t\n")
}

/// The patches of a diff, without the last one when the text was cut short.
pub fn split(patch: &Patch) -> Vec<&str> {
    const HEAD: &str = "diff --git ";
    let text = patch.text.as_str();
    let inner = text.match_indices("\ndiff --git ").map(|(at, _)| at + 1);
    let starts = text.starts_with(HEAD).then_some(0).into_iter();
    let starts = starts.chain(inner).collect::<Vec<_>>();
    let ends = starts.iter().skip(1).copied().chain([text.len()]);
    let mut chunks = starts
        .iter()
        .zip(ends)
        .map(|(start, end)| &text[*start..end])
        .collect::<Vec<_>>();
    if patch.truncated {
        chunks.pop();
    }
    chunks
}

/// Reads a name between quotes, and where it ends.
fn quoted(value: &str) -> Option<(String, usize)> {
    let mut name = String::new();
    let mut letters = value.char_indices().skip(1);
    while let Some((at, letter)) = letters.next() {
        match letter {
            '"' => return Some((name, at + 1)),
            '\\' => match letters.next()?.1 {
                't' => name.push('\t'),
                'n' => name.push('\n'),
                'r' => name.push('\r'),
                other => name.push(other),
            },
            letter => name.push(letter),
        }
    }
    None
}

fn named(value: &str) -> Option<String> {
    let name = if value.starts_with('"') {
        quoted(value).map_or_else(|| value.to_owned(), |(name, _)| name)
    } else {
        value.split('\t').next().unwrap_or(value).to_owned()
    };
    if name == "/dev/null" {
        return None;
    }
    let bare = name.strip_prefix("a/").or_else(|| name.strip_prefix("b/"));
    Some(bare.map_or_else(|| name.clone(), String::from))
}

/// The second name of the first line, for a change without text such as a new mode.
fn header(line: &str) -> Option<String> {
    if line.starts_with('"') {
        let (_, end) = quoted(line)?;
        return named(line[end..].trim_start()).filter(|name| !name.is_empty());
    }
    let at = line.find(" b/")?;
    named(&line[at + 1..])
}

fn file(chunk: &str) -> Option<String> {
    // Names come before the first change: a changed line may look like one.
    let mut lines = chunk.lines().take_while(|line| !line.starts_with("@@"));
    let first = lines.next()?.strip_prefix("diff --git ")?;
    let (mut old, mut new) = (None, None);
    for line in lines {
        if let Some(name) = line.strip_prefix("--- ") {
            old = named(name);
        } else if let Some(name) = line.strip_prefix("+++ ") {
            new = named(name);
        }
    }
    new.or(old).or_else(|| header(first))
}

pub fn by_file(patch: &Patch) -> BTreeMap<String, String> {
    let mut found = BTreeMap::<String, String>::new();
    for chunk in split(patch) {
        if let Some(name) = file(chunk) {
            found.entry(name).or_default().push_str(chunk);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_are_told_apart_by_the_names_git_gives() {
        let text = "diff --git a/a b.txt b/a b.txt\nindex 1..2 100644\n--- a/a b.txt\t\n+++ b/a b.txt\t\n@@ -1 +1 @@\n--- a/other\n+++ b/other\n\
            diff --git a/gone b/gone\ndeleted file mode 100644\n--- a/gone\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n\
            diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n\
            diff --git \"a/t\\tb\" \"b/t\\tb\"\nBinary files differ\n";
        let whole = Patch {
            text: text.into(),
            truncated: false,
        };
        let found = by_file(&whole);
        assert_eq!(
            found.keys().collect::<Vec<_>>(),
            ["a b.txt", "gone", "run.sh", "t\tb"]
        );
        assert!(found["a b.txt"].ends_with("+++ b/other\n"));
        let cut = Patch {
            truncated: true,
            ..whole
        };
        assert_eq!(split(&cut).len(), 3);
        assert!(
            split(&Patch {
                text: String::new(),
                truncated: false
            })
            .is_empty()
        );
    }
}
