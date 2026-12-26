//! What a script needs approval for: each command it can run and each directory it moves to. A port of
//! the Bash and Zsh half of `packages/core/src/shell/parse.ts`; keep the two in sync.
use super::{
    pattern::matched,
    scan::{Dialect, Opaque, scan},
};
use std::path::{Path, PathBuf};

#[derive(Debug, Default, PartialEq)]
pub struct Parsed {
    pub commands: Vec<String>,
    /// As written, with a known `~` expanded. Relative ones start from the working directory.
    pub directories: Vec<PathBuf>,
}

const MOVES: &[&str] = &[
    "cd",
    "chdir",
    "popd",
    "pushd",
    "push-location",
    "set-location",
];

pub fn parse(script: &str, shell: &str, cwd: &Path, home: Option<&Path>) -> Result<Parsed, Opaque> {
    let dialect = match shell {
        "bash" => Dialect::Bash,
        "zsh" => Dialect::Zsh,
        _ => Dialect::Posix,
    };
    let mut parsed = Parsed::default();
    // Declarations are skipped as standalone resources, while nested substitutions remain.
    for command in scan(script, dialect)?
        .into_iter()
        .filter(|command| !command.declaration)
    {
        if command.redirect_prefix.is_none()
            && let Some((words, wrapped)) = moves(&command.raw)
        {
            let offset = command.raw.len() - words.len();
            let targets = directories(words, &command.words[offset..], cwd, home);
            let complete = targets.is_some();
            let named =
                targets.unwrap_or_else(|| partial(words, &command.words[offset..], cwd, home));
            parsed.directories.extend(named);
            if complete && !wrapped {
                continue;
            }
        }
        parsed.commands.push(command.resource);
    }
    Ok(parsed)
}

/// The words of a directory change from its name on, and whether `builtin` or `command` wraps it.
fn moves(raw: &[String]) -> Option<(&[String], bool)> {
    let mut index = 0;
    while let Some(wrapper @ ("builtin" | "command")) = raw.get(index).map(String::as_str) {
        index += 1;
        while let Some(flag) = raw.get(index).filter(|word| word.starts_with('-')) {
            index += 1;
            if flag == "--" {
                break;
            }
            if wrapper == "command" && matched(r"\A-[p]*[vV]", flag).is_some() {
                return None;
            }
        }
    }
    let name = raw.get(index)?;
    MOVES
        .contains(&name.as_str())
        .then_some((&raw[index..], index > 0))
}

fn operands<'a>(
    raw: &'a [String],
    words: &'a [String],
    cwd: &Path,
    home: Option<&Path>,
) -> Option<Vec<Option<PathBuf>>> {
    if words[0].to_lowercase() == "popd" {
        return None;
    }
    let mut ended = false;
    let mut found = Vec::new();
    for (raw, word) in raw.iter().zip(words).skip(1) {
        let known = literal(raw);
        let shown = if known { word.as_str() } else { "$" };
        if !ended && shown == "--" {
            ended = true;
            continue;
        }
        if !ended && shown != "-" && shown.starts_with('-') {
            continue;
        }
        found.push(if known && shown != "-" {
            expand(shown, raw.starts_with('~'), cwd, home)
        } else {
            None
        });
    }
    Some(found)
}

/// Every directory the change names, or `None` when one of them, or all of them, is unknown.
fn directories(
    raw: &[String],
    words: &[String],
    cwd: &Path,
    home: Option<&Path>,
) -> Option<Vec<PathBuf>> {
    operands(raw, words, cwd, home)
        .filter(|found| !found.is_empty())?
        .into_iter()
        .collect()
}

fn partial(raw: &[String], words: &[String], cwd: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    operands(raw, words, cwd, home)
        .into_iter()
        .flatten()
        .flatten()
        .collect()
}

/// Where a word points, unless only the shell can tell. A backtick could still run a command.
fn expand(word: &str, tilde: bool, cwd: &Path, home: Option<&Path>) -> Option<PathBuf> {
    if word.contains('`') {
        return None;
    }
    if word == "~" {
        return Some(home?.to_owned());
    }
    if let Some(rest) = word.strip_prefix("~/") {
        return Some(home?.join(rest.trim_start_matches('/')));
    }
    if tilde {
        if word == "~+" {
            return Some(cwd.to_owned());
        }
        if let Some(rest) = word.strip_prefix("~+/") {
            return Some(cwd.join(rest.trim_start_matches('/')));
        }
        if matched(r"\A~(?:[-+](?:[0-9]+)?|[0-9]+)(?:\z|/)", word).is_some() {
            return None;
        }
        if let Some(user) = matched(r"\A~([A-Za-z_][A-Za-z0-9._-]*)(?:\z|/)", word)
            && let Some(user) = user.get(1)
        {
            let rest = word[user.end()..].trim_start_matches('/');
            return Some(user_home(user.as_str(), home)?.join(rest));
        }
    }
    Some(word.into())
}

fn user_home(user: &str, home: Option<&Path>) -> Option<PathBuf> {
    if let Some(home) = home
        && std::env::var_os("USER").is_some_and(|name| name == user)
    {
        return Some(home.to_owned());
    }
    let listed = std::fs::read_to_string("/etc/passwd")
        .ok()
        .and_then(|text| {
            text.lines()
                .filter(|line| !line.starts_with('#'))
                .find_map(|line| {
                    let mut fields = line.split(':');
                    let home = (fields.next() == Some(user)).then(|| fields.nth(4))??;
                    (!home.is_empty()).then(|| home.into())
                })
        });
    let shared = Path::new("/Users").join(user);
    listed.or_else(|| (cfg!(target_os = "macos") && shared.is_dir()).then_some(shared))
}

/// Whether the shell reads a word as the text it spells: no expansion, and no glob that could match a
/// dot directory such as `..`.
fn literal(raw: &str) -> bool {
    #[derive(PartialEq)]
    enum Quote {
        Single,
        Double,
        Ansi,
    }
    #[derive(Default)]
    struct Segment {
        started: bool,
        dot: bool,
        glob: bool,
        escaped: bool,
        globbed: bool,
    }
    impl Segment {
        fn take(&mut self, letter: char, glob: bool) -> bool {
            self.globbed |= glob;
            if self.escaped && self.globbed {
                return false;
            }
            if letter == '/' {
                (self.started, self.dot, self.glob) = (false, false, false);
                return true;
            }
            if !self.started {
                self.started = true;
                self.dot = letter == '.';
            }
            self.glob |= glob;
            !(self.dot && self.glob)
        }
    }
    let mut quote = None;
    let mut segment = Segment::default();
    let mut braces: Vec<bool> = Vec::new();
    let mut letters = raw.char_indices().peekable();
    while let Some((index, letter)) = letters.next() {
        let next = letters.peek().map(|(_, next)| *next);
        let expands = || {
            next.is_some_and(|next| next.is_ascii_alphanumeric() || "_@*#?$!({[-".contains(next))
                || raw[index + 1..].starts_with("\\\n")
        };
        match quote {
            Some(Quote::Single) => {
                if letter == '\'' {
                    quote = None;
                } else if !segment.take(letter, false) {
                    return false;
                }
                continue;
            }
            Some(Quote::Ansi) => {
                if letter == '\\' {
                    segment.escaped = true;
                    if segment.globbed {
                        return false;
                    }
                    letters.next();
                } else if letter == '\'' {
                    quote = None;
                } else if !segment.take(letter, false) {
                    return false;
                }
                continue;
            }
            Some(Quote::Double) => {
                if letter == '\\' && next.is_none_or(|next| "$`\"\\\n".contains(next)) {
                    letters.next();
                    if let Some(next) = next
                        && next != '\n'
                        && !segment.take(next, false)
                    {
                        return false;
                    }
                } else if letter == '"' {
                    quote = None;
                } else if letter == '`'
                    || (letter == '$' && expands())
                    || !segment.take(letter, false)
                {
                    return false;
                }
                continue;
            }
            None => {}
        }
        match letter {
            '\\' => {
                letters.next();
                if let Some(next) = next
                    && next != '\n'
                    && !segment.take(next, false)
                {
                    return false;
                }
            }
            '\'' => quote = Some(Quote::Single),
            '"' => quote = Some(Quote::Double),
            '$' if matches!(next, Some('\'' | '"')) => {
                quote = Some(if next == Some('"') {
                    Quote::Double
                } else {
                    Quote::Ansi
                });
                letters.next();
            }
            '`' => return false,
            '<' | '>' | '=' if next == Some('(') => return false,
            '$' if expands() => return false,
            '{' => {
                braces.push(false);
                if !segment.take(letter, false) {
                    return false;
                }
            }
            letter => {
                if let Some(last) = braces.last_mut()
                    && (letter == ',' || (letter == '.' && next == Some('.')))
                {
                    *last = true;
                }
                if letter == '}'
                    && let Some(list) = braces.pop()
                {
                    if list || !segment.take(letter, false) {
                        return false;
                    }
                    continue;
                }
                if !segment.take(letter, matches!(letter, '*' | '?' | '[')) {
                    return false;
                }
            }
        }
    }
    quote.is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// Scripts from the main server's tests and mutations of them, with what that server finds in each.
    #[test]
    fn scripts_are_read_as_the_main_server_reads_them() {
        let mut checked = 0;
        for line in include_str!("fixtures/scripts.jsonl").lines() {
            let entry: Value = serde_json::from_str(line).unwrap();
            let (shell, script) = (entry[0].as_str().unwrap(), entry[1].as_str().unwrap());
            // The main server keeps some directories as typed. Both mean the same place.
            let places = |paths: Vec<PathBuf>| {
                let paths = paths.iter().map(|path| Path::new("/workspace").join(path));
                paths
                    .map(|path| crate::path::normalize(&path))
                    .collect::<Vec<_>>()
            };
            let mut expected = entry[2].clone();
            if let Some(typed) = expected.get_mut("d") {
                *typed = json!(places(serde_json::from_value(typed.take()).unwrap()));
            }
            let found = match parse(
                script,
                shell,
                "/workspace".as_ref(),
                Some("/home/u".as_ref()),
            ) {
                Ok(parsed) => json!({"c":parsed.commands,"d":places(parsed.directories)}),
                Err(reason) => json!({"o":reason}),
            };
            assert_eq!(found, expected, "{shell}: {script:?}");
            checked += 1;
        }
        assert!(checked > 4000);
    }
}
