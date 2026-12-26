//! What MCP servers say about themselves, as `packages/core/src/mcp/instructions.ts` tells it.
use serde_json::Value;

pub const KEY: &str = "core/mcp-guidance";

fn name(server: &Value) -> &str {
    server["server"].as_str().unwrap_or_default()
}

fn entries<'a>(servers: impl IntoIterator<Item = &'a Value>) -> String {
    let servers = servers.into_iter().map(|server| {
        let text = server["instructions"].as_str().unwrap_or_default();
        let lines = text.split('\n').map(|line| format!("    {line}"));
        let lines = lines.collect::<Vec<_>>().join("\n");
        format!("  <server name=\"{}\">\n{lines}\n  </server>", name(server))
    });
    servers.collect::<Vec<_>>().join("\n")
}

fn whole(servers: &[Value]) -> String {
    format!(
        "<mcp_instructions>\n{}\n</mcp_instructions>",
        entries(servers)
    )
}

pub fn render(before: Option<&Value>, after: Option<&Value>) -> Option<String> {
    let Some(after) = after else {
        return Some("MCP server instructions are no longer available.".into());
    };
    let after = after.as_array()?;
    let Some(before) = before else {
        return Some(whole(after));
    };
    let before = before.as_array()?;
    let same = |list: &'_ [Value], server: &Value| {
        let other = list.iter().find(|other| name(other) == name(server));
        other.map(|other| other == server)
    };
    let added = after.iter().filter(|server| same(before, server).is_none());
    let changed = after
        .iter()
        .filter(|server| same(before, server) == Some(false));
    let removed = before.iter().filter(|server| same(after, server).is_none());
    let (added, changed) = (added.collect::<Vec<_>>(), changed.collect::<Vec<_>>());
    let removed = removed.map(name).collect::<Vec<_>>();
    let mut parts = Vec::new();
    if !added.is_empty() {
        parts.push(format!(
            "New MCP server instructions are available in addition to those previously listed:\n{}",
            entries(added)
        ));
    }
    if !changed.is_empty() {
        parts.push(format!(
            "The following MCP server instructions have changed. Each entry replaces the previously listed server with the same name:\n{}",
            entries(changed)
        ));
    }
    if !removed.is_empty() {
        parts.push(format!(
            "Instructions for the following MCP servers are no longer available: {}.",
            removed.join(", ")
        ));
    }
    if parts.is_empty() {
        parts.push(format!(
            "The available MCP server instructions have changed. This list supersedes the previous one.\n{}",
            whole(after)
        ));
    }
    Some(parts.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_what_changed_is_told_again() {
        let server = |name: &str, text: &str| json!({"server":name,"instructions":text});
        let before = json!([server("a", "one"), server("b", "two\nlines")]);
        assert_eq!(
            render(None, Some(&before)).unwrap(),
            "<mcp_instructions>\n  <server name=\"a\">\n    one\n  </server>\n  <server name=\"b\">\n    two\n    lines\n  </server>\n</mcp_instructions>"
        );
        let after = json!([server("a", "new"), server("c", "three")]);
        let text = render(Some(&before), Some(&after)).unwrap();
        assert!(text.contains("previously listed:\n  <server name=\"c\">"));
        assert!(text.contains("same name:\n  <server name=\"a\">\n    new"));
        assert!(text.ends_with("no longer available: b."));
        assert!(render(Some(&before), None).unwrap().contains("no longer"));
    }
}
