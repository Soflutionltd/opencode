//! What a request for permission asks.
use super::*;

/// The approval covers future runs of the named automation rather than a single invocation.
pub fn automation_question(action: &str) -> String {
    let action = action.trim();
    match action {
        "" => t!("rune.permission.allowAutomation").to_owned(),
        "read" => t!("rune.permission.automationRead").to_owned(),
        _ => t!("rune.permission.automation", action = action),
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
        _ => return t!("rune.permission.tool", action = action),
    }.to_owned()
}
