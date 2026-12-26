//! What MCP servers say about themselves, as `packages/core/src/mcp/instructions.ts` tells it.
use crate::guidance::Listing;
use serde_json::Value;

pub const KEY: &str = "core/mcp-guidance";

fn entries(servers: &[&Value]) -> String {
    let servers = servers.iter().map(|server| {
        let text = server["instructions"].as_str().unwrap_or_default();
        let lines = text.split('\n').map(|line| format!("    {line}"));
        let lines = lines.collect::<Vec<_>>().join("\n");
        let name = server["server"].as_str().unwrap_or_default();
        let mut through = String::new();
        if server["codemode"] != false {
            let tools = Value::from(super::plain(name));
            through = format!(
                "    Use tools from this server through `execute` under `tools[{tools}]`.\n"
            );
        }
        format!("  <server name=\"{name}\">\n{through}{lines}\n  </server>")
    });
    servers.collect::<Vec<_>>().join("\n")
}

pub const LISTING: Listing = Listing {
    key: "server",
    whole: |servers| {
        format!(
            "<mcp_instructions>\n{}\n</mcp_instructions>",
            entries(servers)
        )
    },
    entries,
    gone: "MCP server instructions are no longer available.",
    replaced: "The available MCP server instructions have changed. This list supersedes the previous one.",
    added: "New MCP server instructions are available in addition to those previously listed:",
    changed: "The following MCP server instructions have changed. Each entry replaces the previously listed server with the same name:",
    removed: |names| {
        format!("Instructions for the following MCP servers are no longer available: {names}.")
    },
};

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_what_changed_is_told_again() {
        let server =
            |name: &str, text: &str| json!({"server":name,"instructions":text,"codemode":false});
        let before = json!([server("a", "one"), server("b", "two\nlines")]);
        assert_eq!(
            LISTING.render(None, Some(&before)).unwrap(),
            "<mcp_instructions>\n  <server name=\"a\">\n    one\n  </server>\n  <server name=\"b\">\n    two\n    lines\n  </server>\n</mcp_instructions>"
        );
        let after = json!([server("a", "new"), server("c", "three")]);
        let text = LISTING.render(Some(&before), Some(&after)).unwrap();
        assert!(text.contains("previously listed:\n  <server name=\"c\">"));
        assert!(text.contains("same name:\n  <server name=\"a\">\n    new"));
        assert!(text.ends_with("no longer available: b."));
        assert!(
            LISTING
                .render(Some(&before), None)
                .unwrap()
                .contains("no longer")
        );
    }
}
