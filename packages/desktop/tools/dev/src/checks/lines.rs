//! Checks that read one line at a time.
use super::Report;
use crate::{
    re,
    repo::{Failed, Repo, Source},
    scan::{self, compact},
};
use regex::Regex;

/// Dialogs take one of the `DialogSize` presets instead of a size of their own. A line that needs
/// one ends in `// dialog-size: ok`.
pub fn dialogs(repo: &Repo, _: &[String]) -> Result<Report, Failed> {
    let size = re!(
        r"\.(?:w|h|max_w|max_h)\(\s*(?:3[89][0-9]|[4-9][0-9]{2}|[0-9]{4,})(?:\.[0-9]*)?\s*\)|const (?:[A-Z_]+_)?(?:W|H|WIDTH|HEIGHT): f32 = (?:3[89][0-9]|[4-9][0-9]{2}|[0-9]{4,})(?:\.[0-9]*)?\s*;|\((?:win_w|win_h)\s*-\s*[0-9]+(?:\.[0-9]*)?\)\s*(?:\.min\(|/)"
    );
    let role = |own: &&Source| {
        own.text.contains("role(\"dialog\")") || own.text.contains("role(\"alertdialog\")")
    };
    let mut report = Report::default();
    let mut errors = 0;
    let sources = repo
        .sources
        .iter()
        .filter(|own| own.path != "crates/opencode-ui/src/dialog.rs");
    for own in sources.filter(role) {
        for (n, line) in own.text.lines().enumerate() {
            let free = line.trim_start().starts_with("//") || line.contains("// dialog-size: ok");
            if !free && size.is_match(line) {
                errors += 1;
                report.error(format!(
                    "{}:{}  choose a DialogSize preset instead of sizing the dialog: {}",
                    own.path,
                    n + 1,
                    compact(line)
                ));
            }
        }
    }
    Ok(report.count("dialog size", errors))
}

/// Whether `pattern` is found in a line without `forbidden` right before or anywhere after it.
fn found_unless(line: &str, pattern: &Regex, before: &Regex, after: Option<&Regex>) -> bool {
    pattern.find_iter(line).any(|found| {
        !before.is_match(&line[..found.start()])
            && !after.is_some_and(|after| after.is_match(&line[found.end()..]))
    })
}

/// What opens a page or shows a file goes through `crates/harness-log`, so that a proof run that
/// records external opens never opens the person's browser. `clippy.toml` has the same rule.
pub fn opens(repo: &Repo, _: &[String]) -> Result<Report, Failed> {
    let mut report = Report::default();
    let mut errors = 0;
    let wrapper = |own: &&Source| {
        !["crates/harness-log/", "crates/browser-policy/"]
            .iter()
            .any(|dir| own.path.starts_with(dir))
    };
    let named = |own: &&Source| {
        own.text.contains("open_url") || own.text.contains("reveal_in_file_manager")
    };
    for own in repo.sources.iter().filter(wrapper).filter(named) {
        for (n, line) in own.clean().lines().enumerate() {
            let path = re!(r"::\s*open_url(?:_same_tab)?\b");
            let instead = if re!(r"\.\s*open_url(?:_same_tab)?\s*\(").is_match(line)
                || found_unless(line, path, re!(r"\bharness_log\s*$"), None)
            {
                "harness_log::open_url(tx, url)"
            } else if re!(r"\breveal_in_file_manager\b").is_match(line) {
                "harness_log::reveal(path)"
            } else {
                continue;
            };
            errors += 1;
            report.error(format!(
                "{}:{}  call {instead} instead, so a proof run records it: {}",
                own.path,
                n + 1,
                compact(own.line(n + 1))
            ));
        }
    }
    Ok(report.count("external open", errors))
}

/// Every HTTPS request and `wss://` socket trusts the roots `crates/net-trust` gives it, so that a
/// network that inspects TLS with a company root of the system works on every path. The browser's
/// own requests and what a build script downloads are left out.
pub fn trust(repo: &Repo, _: &[String]) -> Result<Report, Failed> {
    const AGENT: &str =
        "net_trust::agent_config() with net_trust::build_agent() or net_trust::connector_for()";
    let mut report = Report::default();
    let mut errors = 0;
    let free = [
        "crates/net-trust/",
        "crates/ureq-web/",
        "crates/terminal/build_support.rs",
    ];
    for own in repo
        .sources
        .iter()
        .filter(|own| !free.iter().any(|dir| own.path.starts_with(dir)))
    {
        let names = [
            "ureq",
            "RootCerts",
            "net_trust",
            "tungstenite",
            "client_tls_with_config",
            "Agent",
        ];
        if !names.iter().any(|name| own.text.contains(name)) {
            continue;
        }
        let lines = own.clean().lines().collect::<Vec<_>>();
        for (n, line) in lines.iter().enumerate() {
            let socket = re!(r"\bclient_tls_with_config\s*\(");
            let roots = re!(r"net_trust\s*::\s*rustls_client_config");
            let instead = if re!(
                r"\bAgent\s*::\s*(?:config_builder|new_with_defaults|new_with_config|from)\s*\("
            )
            .is_match(line)
            {
                AGENT
            } else if re!(r"\bureq\s*::\s*(?:get|post|put|patch|delete|head|request|run)\s*\(")
                .is_match(line)
            {
                "an agent from net_trust::build_agent(net_trust::agent_config()...build())"
            } else if re!(r"\bRootCerts\s*::|\bnet_trust\s*::\s*tls_config\s*\(").is_match(line) {
                AGENT
            } else if re!(r"\btungstenite\s*::\s*(?:connect|client_tls)\s*\(").is_match(line) {
                "client_tls_with_config(…, net_trust::rustls_client_config().map(tungstenite::Connector::Rustls))"
            } else if socket
                .find(line)
                .is_some_and(|found| !roots.is_match(&line[found.end()..]))
            {
                "net_trust::rustls_client_config() as its connector"
            } else {
                ""
            };
            if !instead.is_empty() {
                errors += 1;
                report.error(format!(
                    "{}:{}  use {instead}, so the system store's roots are trusted too: {}",
                    own.path,
                    n + 1,
                    compact(own.line(n + 1))
                ));
            }
            // A builder shares the client configuration only through one of these two.
            if re!(r"\bnet_trust\s*::\s*agent_config(?:_for)?\s*\(").is_match(line) {
                let near = &lines[n.saturating_sub(2)..lines.len().min(n + 26)];
                let shared = re!(r"\bnet_trust\s*::\s*(?:build_agent|connector_for)\s*\(");
                if !near.iter().any(|line| shared.is_match(line)) {
                    errors += 1;
                    report.error(format!(
                        "{}:{}  pair net_trust::agent_config*() with net_trust::build_agent() or net_trust::connector_for(): {}",
                        own.path,
                        n + 1,
                        scan::compact(own.line(n + 1))
                    ));
                }
            }
        }
    }
    Ok(report.count("net trust", errors))
}
