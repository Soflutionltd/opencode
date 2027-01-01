//! What a request for permission asks.
use super::*;

/// The approval covers future runs of the named automation rather than a single invocation.
pub fn automation_question(action: &str) -> String {
    let action = action.trim();
    match action {
        "" => t!("rune.permission.allowAutomation").to_owned(),
        "read" | "glob" | "grep" | "list" => t!("rune.permission.automationRead").to_owned(),
        "edit" => t!("rune.permission.automationEdit").to_owned(),
        "shell" | "bash" => t!("rune.permission.automationCommand").to_owned(),
        "external_directory" => t!("rune.permission.automationFolder").to_owned(),
        "webfetch" | "websearch" => t!("rune.permission.automationWeb").to_owned(),
        _ => match tool(action) {
            Some(name) => t!("rune.permission.automation", action = name),
            None => t!("rune.permission.automationService").to_owned(),
        },
    }
}

/// A tool by a name people can read. `None` for the one that passes every call on: what it calls is
/// told below.
pub(super) fn tool(action: &str) -> Option<String> {
    if action.to_ascii_lowercase().starts_with("mcphub_") {
        return None;
    }
    let words = action.split(['_', '-', '.']).filter(|word| !word.is_empty());
    Some(capitalize(&words.collect::<Vec<_>>().join(" ")))
}

/// Whether a message only repeats the action and which rule asks, such as `edit (builtin)`.
pub(super) fn internal(message: &str) -> bool {
    message.split_once(" (").is_some_and(|(action, origin)| {
        !action.contains(char::is_whitespace)
            && matches!(origin, "builtin)" | "engine)" | "conversation)" | "global)" | "project)"
                | "local)" | "sensitive)" | "protected)")
    })
}

/// A folder without the pattern that stands for what it holds.
pub(super) fn folder(resource: String) -> String {
    match resource.strip_suffix("/*") {
        Some(own) if !own.is_empty() => own.to_owned(),
        _ => resource,
    }
}

// Only describe a specific operation for an exact match. Compound scripts
// can have unrelated side effects, so never present them as read-only.
pub(super) fn command_question(action: &str, resources: &[String]) -> String {
    if let [command] = resources {
        match command.trim() {
            "git status" | "git status -sb" | "git status --short" | "git status --porcelain" =>
                return t!("rune.permission.gitStatus").to_owned(),
            "git log" | "git log -1" | "git log --oneline" =>
                return t!("rune.permission.gitHistory").to_owned(),
            _ => {}
        }
    }
    if resources.len() > 1 {
        let includes = |verb: &str| resources.iter().any(|line| {
            line.split_ascii_whitespace().take(2).eq(["git", verb])
        });
        if includes("status") && includes("log") {
            return t!("rune.permission.gitOverview").to_owned();
        }
    }
    question(action, resources.len())
}

/// What is done to an account of a connector, and the account alone.
pub(super) fn connection(resources: &mut [String]) -> String {
    let first = resources.first_mut();
    let Some((done, account)) = first.as_ref().and_then(|own| own.split_once(' ')) else {
        return t!("rune.permission.connections").to_owned();
    };
    let title = match done {
        "add" => t!("rune.permission.connectionAdd"),
        "remove" => t!("rune.permission.connectionRemove"),
        "sign_in" => t!("rune.permission.connectionSignIn"),
        _ => t!("rune.permission.connections"),
    };
    let account = account.to_owned();
    for own in resources.iter_mut().skip(1) {
        let said = match own.as_str() {
            "everywhere" => t!("rune.permission.connectionEverywhere").to_owned(),
            "read only" => t!("rune.permission.connectionReads").to_owned(),
            "read and write" => t!("rune.permission.connectionWrites").to_owned(),
            "all tools" => t!("rune.permission.connectionTools").to_owned(),
            other => match other.split_once(' ') {
                Some(("key", name)) => t!("rune.permission.connectionKey", name = name),
                Some(("client", name)) => t!("rune.permission.connectionClient", name = name),
                _ => continue,
            },
        };
        *own = said;
    }
    if let Some(first) = resources.first_mut() {
        *first = account;
    }
    title.to_owned()
}

pub(super) fn question(action: &str, count: usize) -> String {
    let action = action.trim();
    match action {
        "" => t!("notification.permission.title"),
        "shell" | "bash" if count > 1 => t!("rune.permission.commands"),
        "shell" | "bash" => t!("rune.permission.command"),
        "read" if count > 1 => t!("rune.permission.reads"),
        "read" => t!("rune.permission.read"),
        "edit" if count > 1 => t!("rune.permission.edits"),
        "edit" => t!("rune.permission.edit"),
        "external_directory" => t!("rune.permission.directory"),
        "webfetch" => t!("rune.permission.fetch"),
        "websearch" => t!("rune.permission.search"),
        "project_message" => t!("rune.permission.projectMessage"),
        "glob" => t!("rune.permission.glob"),
        "grep" => t!("rune.permission.grep"),
        "skill" => t!("rune.permission.skill"),
        "question" => t!("rune.permission.question"),
        "todowrite" => t!("rune.permission.todos"),
        "task" | "subagent" => t!("rune.permission.task"),
        _ => match tool(action) {
            Some(name) => return t!("rune.permission.tool", action = name),
            None => t!("rune.permission.service"),
        },
    }.to_owned()
}
