//! How tools and times are written.
pub(crate) const HUB_TITLE: &str = "MCP Hub";

/// Match the hub's own wire names, never a tool on a different MCP server.
pub(crate) fn is_hub_tool(name: &str) -> bool {
    let tail = ["mcp__mcphub__", "mcphub.", "mcphub__", "mcphub_"]
        .into_iter()
        .find_map(|prefix| {
            let (head, tail) = name.split_at_checked(prefix.len())?;
            head.eq_ignore_ascii_case(prefix).then_some(tail)
        })
        .unwrap_or(name);
    let method = tail.get(..7).filter(|head| head.eq_ignore_ascii_case("mcphub_"))
        .map_or(tail, |_| &tail[7..]);
    tail.len() < name.len() && ["bootstrap", "call", "batch", "search", "status", "savings", "run", "plugin_read"]
        .iter().any(|key| method.eq_ignore_ascii_case(key))
}

/// A tool's name in a group's label (`toolTitle`).
pub fn tool_title(name: &str) -> &str {
    use opencode_i18n::t;
    match name {
        name if is_hub_tool(name) => HUB_TITLE,
        "read" => t!("ui.tool.read"),
        "list" => t!("ui.tool.list"),
        "glob" => t!("ui.tool.glob"),
        "grep" => t!("ui.tool.grep"),
        "browser" => t!("ui.tool.browser"),
        "webfetch" => t!("ui.tool.webfetch"),
        "websearch" => t!("ui.tool.websearch"),
        "subagent" | "task" => t!("ui.tool.agent.default"),
        "shell" | "bash" => t!("ui.tool.shell"),
        "execute" => t!("ui.tool.execute"),
        "edit" => t!("ui.messagePart.title.edit"),
        "write" => t!("ui.messagePart.title.write"),
        "patch" | "apply_patch" => t!("ui.tool.patch"),
        "question" => t!("ui.tool.questions"),
        "skill" => t!("ui.tool.skill"),
        "to_decide" => t!("rune.arc.toDecide"),
        _ => name,
    }
}

/// How long something took, as Desktop counts it (`ui.message.duration.*`): "3s",
/// "1m 5s", "1h 2m".
pub fn elapsed(ms: i64) -> String {
    use opencode_i18n::{integer, t};
    let total = (ms / 1000).max(0);
    if total < 60 {
        return t!("ui.message.duration.seconds", count = integer(total));
    }
    if total < 3600 {
        return t!("ui.message.duration.minutesSeconds", minutes = integer(total / 60), seconds = integer(total % 60));
    }
    t!("ui.message.duration.hoursMinutes", hours = integer(total / 3600), minutes = integer(total / 60 % 60))
}
