//! Settings validation and local previews. Execution still enforces the service policy.
use super::{BROWSER, Context, INTERNAL, Reply, Settings, hub};
use arccode_settings::{DecisionInput, Layer, decide};
use regex::Regex;
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use url::{Host, Url};

fn public_url(source: &str) -> bool {
    let Ok(url) = Url::parse(source) else {
        return false;
    };
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    match url.host() {
        Some(Host::Domain(domain)) => domain.trim_end_matches('.') != "localhost",
        Some(Host::Ipv4(ip)) => {
            !ip.is_private() && !ip.is_loopback() && !ip.is_link_local() && ip.octets()[0] != 0
        }
        _ => false,
    }
}

pub fn validate(ctx: &Context, previous: &Settings, next: &Settings) -> Reply<()> {
    if INTERNAL && (!next.items.is_empty() || previous.memory != next.memory) {
        return Err("managed");
    }
    let action =
        Regex::new(r"^(?:[a-z_]+|mcp\.[a-zA-Z0-9_-]+\.[a-zA-Z0-9_-]+)$").expect("action pattern");
    for rule in &next.rules {
        if !action.is_match(&rule.action)
            || rule.pattern.encode_utf16().count() > 512
            || (rule.action.starts_with("mcp") && !rule.pattern.is_empty())
            || !matches!(rule.effect.as_str(), "ask" | "allow" | "deny")
        {
            return Err("rule");
        }
    }
    let plugin=Regex::new(r"^(?:(?:@[a-z0-9-]+/)?[a-z0-9-]+@[0-9]+\.[0-9]+\.[0-9]+|git\+https://github\.com/anomalyco/opencode\.git#path:packages/plugins/(?:s3|cloudflare|vercel)-artifacts)$").expect("plugin pattern");
    let mut keys = HashSet::new();
    for item in &next.items {
        let name = item.name.to_ascii_lowercase();
        if !(1..=80).contains(&name.len())
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            || matches!(name.as_str(), "mcphub" | "memorypilot")
            || !keys.insert((&item.kind, name))
            || !matches!(item.access.as_deref(), None | Some("oauth" | "open"))
        {
            return Err("name");
        }
        match item.kind.as_str() {
            "mcp" if item.name == "rocketwright" && item.source == BROWSER => {
                let active = previous.items.iter().any(|i| {
                    i.kind == "mcp" && i.name == item.name && i.source == BROWSER && !i.disabled
                });
                if !active && !item.disabled && hub::launcher(ctx).is_none() {
                    return Err("browser");
                }
            }
            "mcp" => {
                if !public_url(&item.source) {
                    return Err("url");
                }
            }
            "skill" => {
                let path = Path::new(&item.source);
                if !path.is_absolute() || !path.join("SKILL.md").is_file() {
                    return Err("skill");
                }
            }
            "plugin" => {
                if !plugin.is_match(&item.source) {
                    return Err("plugin");
                }
            }
            _ => return Err("name"),
        }
    }
    Ok(())
}

pub fn simulate(ctx: &Context, local: bool, action: &str, resource: &str) -> Value {
    decide(DecisionInput {
        root: &ctx.root,
        action,
        internal: INTERNAL,
        resources: &[resource.to_owned()],
        global: Layer {
            rules: &ctx.global.rules,
            memory: ctx.global.memory,
        },
        local: Layer {
            rules: if local { &ctx.local.rules } else { &[] },
            memory: !local || ctx.local.memory,
        },
    })
}
