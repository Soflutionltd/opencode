//! Private machine names, addresses and home folders stay out of scripts, settings and plugins,
//! and scripts do not depend on the name of the machine.
//!
//! `*.example.ts.net` is for examples, and `/Users/demo` and the like for sample data.
use super::Report;
use crate::{
    re,
    repo::{Failed, Repo},
    scan::compact,
};
use regex::Regex;
use std::collections::BTreeSet;

const SHARED: [&str; 6] = [
    "demo",
    "runner",
    "shared",
    "public",
    "default",
    "runneradmin",
];
const NO_HOST: &str = "do not branch on or query machine hostnames in scripts";

#[derive(Clone, Copy, PartialEq)]
enum Language {
    Data,
    Shell,
    Script,
    Python,
    PowerShell,
    Other,
}

fn language(path: &str, text: &str) -> Language {
    let first = text
        .lines()
        .next()
        .filter(|line| line.starts_with("#!"))
        .unwrap_or_default();
    let end = path.rsplit_once('.').map_or("", |(_, end)| end);
    match end {
        "json" | "jsonl" => Language::Data,
        "sh" => Language::Shell,
        "ts" | "tsx" | "mjs" | "cjs" | "js" => Language::Script,
        "py" => Language::Python,
        "ps1" => Language::PowerShell,
        _ if re!(r"\b(?:sh|bash|zsh)\b").is_match(first) => Language::Shell,
        _ if re!(r"\b(?:node|bun|deno|tsx)\b").is_match(first) => Language::Script,
        _ if re!(r"\bpython[0-9.]*\b").is_match(first) => Language::Python,
        _ if re!(r"(?i)\b(?:pwsh|powershell)\b").is_match(first) => Language::PowerShell,
        _ => Language::Other,
    }
}

/// The line without the comment that ends it.
fn code(line: &str, language: Language) -> &str {
    let escape = if language == Language::PowerShell {
        '`'
    } else {
        '\\'
    };
    let slashes = language == Language::Script;
    let (mut quote, mut before, mut chars) = (None, ' ', line.char_indices().peekable());
    while let Some((at, c)) = chars.next() {
        if let Some(open) = quote {
            let escapes = open != '\'' || slashes || language == Language::Python;
            if c == escape && escapes {
                chars.next();
            } else if c == open {
                quote = None;
            }
            continue;
        }
        let next = chars.peek().map(|(_, next)| *next);
        match c {
            '"' | '\'' => quote = Some(c),
            '`' if slashes => quote = Some(c),
            '/' if slashes && next == Some('/') => return &line[..at],
            // A regular expression, where a value can start.
            '/' if slashes && (before == ' ' || "=(,[!&|?:;{}~^+*%<>-".contains(before)) => {
                let end = re!(r"^/(?:\\.|\[(?:\\.|[^\]\\])*\]|[^/\\\[])+/").find(&line[at..]);
                let end = end.map_or(at, |found| at + found.end());
                while chars.next_if(|(at, _)| *at < end).is_some() {}
            }
            '#' if !slashes => {
                let whole = matches!(language, Language::Python | Language::PowerShell);
                let word = line[..at].chars().next_back();
                if whole || word.is_none_or(|c| c.is_whitespace() || ";|&()".contains(c)) {
                    return &line[..at];
                }
            }
            _ => {}
        }
        if !c.is_whitespace() {
            before = c;
        }
    }
    line
}

/// What of a line asks for the name of the machine.
fn host(line: &str, language: Language, imports_os: bool) -> Option<&str> {
    let mut rules: Vec<&Regex> = vec![re!(
        r"\bscutil\s+--get\s+(?:ComputerName|LocalHostName|HostName)\b"
    )];
    if language != Language::Script {
        rules.push(re!(
            r"\$\(\s*(?:(?:/usr/bin/|/bin/)?hostname(?:\.exe)?(?:\s+-[A-Za-z0-9-]+)*|(?:/usr/bin/|/bin/)?uname\s+-n)\s*\)"
        ));
    }
    match language {
        Language::Shell => rules.extend([
            re!(
                r#"`\s*(?:(?:/usr/bin/|/bin/)?hostname(?:\s+-[A-Za-z0-9-]+)*|(?:/usr/bin/|/bin/)?uname\s+-n)\s*`|\bcase\s+(?:\\?["'])?\$(?:HOST(?:NAME)?\b|\{HOST(?:NAME)?(?::?[-+?][^}]*)?\})(?:\\?["'])?\s+in\b|\[\[?\s*(?:!\s+)?(?:\\?["'])?\$(?:HOST(?:NAME)?\b|\{HOST(?:NAME)?(?::?[-+?][^}]*)?\})(?:\\?["'])?\s*(?:==|!=|=~|=)"#
            ),
            re!(
                r"(?:^|[;|&(])\s*(?:(?:if|elif)\s+)?(?:!\s*)?(?:/usr/bin/|/bin/)?(?:hostname(?:\s+-[A-Za-z0-9-]+)*|uname\s+-n)\s*(?:$|[|;&><)])"
            ),
        ]),
        Language::Script => {
            rules.push(re!(
                r#"\bos\.hostname\s*\(\s*\)|\bimport\s*\{[^}]*\bhostname\b[^}]*\}\s*from\s*["'](?:node:)?os["']|\{[^}]*\bhostname\b[^}]*\}\s*=\s*require\s*\(\s*["'](?:node:)?os["']\s*\)|\b(?:process|Bun)\.env\.HOSTNAME\b|\b(?:spawn|spawnSync|exec|execSync|execFile|execFileSync)\s*\(\s*\[?\s*["'](?:/usr/bin/|/bin/)?hostname(?:\.exe)?(?:\s+-[A-Za-z0-9-]+)*["']|\$`\s*hostname\b"#
            ));
            if imports_os {
                rules.push(re!(r"(?:^|[^.\w$])hostname\s*\(\s*\)"));
            }
        }
        Language::Python => rules.push(re!(r"\bsocket\.gethostname\s*\(|\bplatform\.node\s*\(|\.nodename\b")),
        Language::PowerShell => rules.push(re!(
            r"(?i)\$env:COMPUTERNAME\b|\[\s*(?:System\.)?Net\.Dns\s*\]::GetHostName\s*\(|\[\s*(?:System\.)?Environment\s*\]::MachineName\b|(?:^|[;|&(=])\s*hostname(?:\.exe)?\s*(?:$|[|;&)])"
        )),
        Language::Data | Language::Other => {}
    }
    rules
        .into_iter()
        .find_map(|rule| rule.find(line))
        .map(|found| found.as_str().trim())
}

/// The private names, addresses and folders of a line.
fn private(line: &str) -> Vec<(&'static str, &str, &'static str)> {
    let mut found = Vec::new();
    let lower = line.to_ascii_lowercase();
    if lower.contains(".ts.net") {
        let names = re!(r"(?i)\b[a-z0-9-]+(?:\.[a-z0-9-]+)*\.ts\.net\b")
            .find_iter(line)
            .map(|own| own.as_str());
        let names = names.filter(|name| !re!(r"(?i)(?:^|\.)example\.ts\.net$").is_match(name));
        let why =
            "do not commit private *.ts.net hostnames (use *.example.ts.net for placeholders)";
        found.extend(names.map(|name| ("tailnet", name, why)));
    }
    if line.contains("100.") {
        let part = re!(
            r"\b100\.(?:6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\.(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)\.(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)\b"
        );
        for own in part.find_iter(line) {
            // Neither part of a longer number, nor the whole range named by its mask.
            let (before, after) = (&line[..own.start()], &line[own.end()..]);
            if !before.ends_with('.') && !after.starts_with('.') && !re!(r"^/10\b").is_match(after)
            {
                found.push((
                    "cgnat-ip",
                    own.as_str(),
                    "do not commit Tailscale/CGNAT 100.64.0.0/10 IP literals",
                ));
            }
        }
    }
    if lower.contains("users") {
        let home =
            re!(r"(/Users/|\b[A-Za-z]:(?:/|\\+)[Uu]sers(?:/|\\+))([A-Za-z0-9_][A-Za-z0-9._-]*)");
        for own in home.captures_iter(line) {
            let (Some(all), Some(user)) = (own.get(0), own.get(2)) else {
                continue;
            };
            let before = line[..all.start()].chars().next_back();
            let inside = own[1].starts_with('/')
                && before.is_some_and(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
            // `$HOME`-like names that go on are not a person's.
            let goes_on = line[all.end()..].starts_with(['$', '%', '{']);
            if !inside && !goes_on && !SHARED.contains(&user.as_str().to_lowercase().as_str()) {
                let why = "do not commit personal /Users/<name> home paths (use $HOME, ~, or /Users/demo)";
                found.push(("personal-path", all.as_str(), why));
            }
        }
    }
    found
}

pub fn check(repo: &Repo, _: &[String]) -> Result<Report, Failed> {
    let skipped = re!(
        r"^(?:vendor|target|captures|node_modules)/|/(?:node_modules|target)/|\.(?:txt|profdata|png|icns|ico|ttf|otf|wav|woff2)$"
    );
    let wanted = re!(r"\.(?:sh|json|jsonl|ts|tsx|mjs|cjs|js|ps1|py)$|(?:^|/)scripts/[^/]+$");
    let mut files = repo.list(&["--cached", "--others", "--exclude-standard"])?;
    files.retain(|path| wanted.is_match(path) && !skipped.is_match(path));
    files.sort();
    let (mut report, mut read, mut errors) = (Report::default(), 0, 0);
    for path in files {
        let Some(text) = repo.find(&path)? else {
            continue;
        };
        read += 1;
        let language = language(&path, &text);
        let hosts = language != Language::Data
            && re!(r"(?i)hostname|scutil|uname|\$\{?HOST|platform\.node|\.nodename|computername|machinename").is_match(&text);
        if !hosts && !re!(r"(?i)\.ts\.net|100\.|users[/\\]").is_match(&text) {
            continue;
        }
        let imports_os = re!(r#"\b(?:from|require\s*\()\s*["'](?:node:)?os["']"#).is_match(&text);
        for (n, line) in text.lines().enumerate() {
            let mut found = private(line);
            if hosts && !(n == 0 && line.starts_with("#!")) {
                let name = host(code(line, language), language, imports_os);
                found.extend(name.map(|name| ("hostname-guard", name, NO_HOST)));
            }
            let mut seen = BTreeSet::new();
            for (kind, name, why) in found
                .into_iter()
                .filter(|(kind, name, _)| seen.insert((*kind, *name)))
            {
                errors += 1;
                let shown = compact(line).chars().take(160).collect::<String>();
                report.error(format!(
                    "{path}:{}  [{kind}] {why} ({name}): {shown}",
                    n + 1
                ));
            }
        }
    }
    report.say(format!(
        "private strings: {read} files checked, errors: {errors}"
    ));
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_names_are_found_and_examples_are_not() {
        let kinds = |line| {
            private(line)
                .into_iter()
                .map(|(kind, name, _)| (kind, name))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            kinds("ssh me@box.tail1.ts.net"),
            [("tailnet", "box.tail1.ts.net")]
        );
        assert_eq!(
            kinds("http://100.101.2.3:80"),
            [("cgnat-ip", "100.101.2.3")]
        );
        assert_eq!(
            kinds("cd /Users/someone/x"),
            [("personal-path", "/Users/someone")]
        );
        assert_eq!(
            kinds(r"C:\\Users\\someone"),
            [("personal-path", r"C:\\Users\\someone")]
        );
        for line in [
            "a.example.ts.net",
            "100.64.0.0/10",
            "1.100.64.0.1",
            "/Users/demo/x",
            "/Users/$USER",
            "docs/Users/x",
        ] {
            assert!(kinds(line).is_empty(), "{line}");
        }
    }

    #[test]
    fn scripts_that_ask_for_the_machine_are_found_outside_comments() {
        let found = |line, language| host(code(line, language), language, true);
        assert_eq!(
            found("if [ \"$(hostname -s)\" = x ]", Language::Shell),
            Some("$(hostname -s)")
        );
        assert_eq!(found("echo ok # $(hostname)", Language::Shell), None);
        assert_eq!(
            found("case \"$HOSTNAME\" in", Language::Shell),
            Some("case \"$HOSTNAME\" in")
        );
        assert_eq!(
            found("const a = os.hostname()", Language::Script),
            Some("os.hostname()")
        );
        assert_eq!(
            found("const a = /['\"]/ // os.hostname()", Language::Script),
            None
        );
        assert_eq!(
            found("$env:COMPUTERNAME", Language::PowerShell),
            Some("$env:COMPUTERNAME")
        );
        assert_eq!(
            found("platform.node()", Language::Python),
            Some("platform.node(")
        );
    }
}
