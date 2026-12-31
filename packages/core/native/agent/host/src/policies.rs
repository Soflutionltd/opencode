//! What the configuration forbids, whatever the rules, the settings and the user allow. Behaves as
//! `packages/core/src/managed-policy.ts` does.
use super::{Failure, edits, failure};
use axum::http::StatusCode;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::{path::Path, sync::Arc};

pub const BLOCKED: &str = "Blocked by configuration policy";

#[derive(Deserialize, Clone, Copy, PartialEq)]
pub enum Action {
    #[serde(rename = "provider.use")]
    Provider,
    #[serde(rename = "tool.use")]
    Tool,
    /// Denied: every use needs a decision of its own.
    #[serde(rename = "experimental.tool.auto")]
    Automatic,
    /// Denied: what the user always allows is neither offered nor used.
    #[serde(rename = "experimental.permission.save")]
    Save,
    #[serde(rename = "integration.connect")]
    Connect,
    #[serde(rename = "integration.use")]
    Integration,
    #[serde(rename = "mcp.use")]
    Mcp,
    #[serde(rename = "plugin.use")]
    Plugin,
    #[serde(rename = "skill.use")]
    Skill,
    #[serde(rename = "websearch.use")]
    Search,
    /// Denied: other devices are neither paired nor answered.
    #[serde(rename = "experimental.server.pair")]
    Remote,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Statement {
    action: Action,
    resource: String,
    effect: Effect,
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Effect {
    Allow,
    Deny,
}

struct Policy {
    action: Action,
    resource: String,
    denies: bool,
    /// Without and with regard to case.
    matchers: [Regex; 2],
}

/// The last statement that matches decides. What none matches is allowed.
#[derive(Clone, Default)]
pub struct Policies(Arc<[Policy]>);

/// What a policy changes for a request the rules did not deny.
#[derive(Debug, PartialEq)]
pub enum Tool {
    Open,
    Ask,
    Denied,
}

impl Policies {
    pub fn new(statements: Vec<Statement>) -> Result<Self, &'static str> {
        if statements.len() > 4096 {
            return Err("policies");
        }
        let ready = statements.into_iter().map(|statement| {
            let Statement {
                mut action,
                mut resource,
                effect,
            } = statement;
            // Before they had actions of their own, `integration.use` covered these with a prefix.
            if action == Action::Integration
                && let Some((kind, rest)) = resource.split_once(':')
                && let Some(own) = match kind {
                    "mcp" => Some(Action::Mcp),
                    "skill" => Some(Action::Skill),
                    "plugin" => Some(Action::Plugin),
                    _ => None,
                }
            {
                (action, resource) = (own, rest.to_owned());
            }
            let matcher = |insensitive| edits::glob(&resource, insensitive).map_err(|_| "policies");
            Ok(Policy {
                action,
                denies: effect == Effect::Deny,
                matchers: [matcher(true)?, matcher(false)?],
                resource,
            })
        });
        Ok(Self(ready.collect::<Result<_, &'static str>>()?))
    }

    fn matched(&self, action: Action, resource: &str, insensitive: bool) -> bool {
        let resource = resource.replace('\\', "/");
        let mut own = self.0.iter().filter(|policy| policy.action == action);
        own.rfind(|policy| policy.matchers[usize::from(!insensitive)].is_match(&resource))
            .is_some_and(|policy| policy.denies)
    }

    pub fn denies(&self, action: Action, resource: &str) -> bool {
        // Folder-specific OAuth accounts still obey the original server's rules.
        if matches!(action, Action::Connect | Action::Integration)
            && let Some(id) = resource.strip_prefix("mcp_")
            && let Some((server, scoped)) = id.split_once('_')
            && server.len() == 16
            && server.bytes().all(|b| b.is_ascii_hexdigit())
        {
            let (scope, account) = scoped
                .split_once('#')
                .map_or((scoped, None), |(scope, account)| (scope, Some(account)));
            if scope.len() == 64 && scope.bytes().all(|b| b.is_ascii_hexdigit()) {
                let mut original = format!("mcp_{server}");
                if let Some(account) = account {
                    original.push('#');
                    original.push_str(account);
                }
                let resource = resource.replace('\\', "/");
                let original = original.replace('\\', "/");
                return self
                    .0
                    .iter()
                    .rfind(|policy| {
                        let pattern = &policy.matchers[usize::from(!cfg!(windows))];
                        policy.action == action
                            && (pattern.is_match(&original) || pattern.is_match(&resource))
                    })
                    .is_some_and(|policy| policy.denies);
            }
        }
        self.matched(action, resource, cfg!(windows))
    }

    /// The account behind an integration is part of its name, once it is known.
    pub fn integration(&self, integration: &str, account: Option<&Value>) -> bool {
        let known = account.and_then(|value| {
            ["orgID", "accountID"].iter().find_map(|name| {
                value["metadata"][name]
                    .as_str()
                    .filter(|name| !name.is_empty())
            })
        });
        let resource = known.map(|account| format!("{integration}#{account}"));
        self.denies(
            Action::Integration,
            resource.as_deref().unwrap_or(integration),
        )
    }

    pub fn connect(&self, integration: &str) -> Result<(), Failure> {
        if !self.denies(Action::Connect, integration) {
            return Ok(());
        }
        let message = format!("{BLOCKED}: connecting {integration} is not allowed");
        let mut refused = failure(StatusCode::BAD_REQUEST, "InvalidRequestError", &message);
        refused.1["kind"] = "integration_policy".into();
        Err(refused)
    }

    pub fn plugin(&self, path: &Path) -> bool {
        self.denies(Action::Plugin, &path.to_string_lossy())
    }

    fn some(&self, policy: Action, action: &str, resources: &[String]) -> bool {
        resources.iter().any(|resource| {
            let insensitive = edits::ignores_case(action, resource);
            self.matched(policy, &format!("{action}:{resource}"), insensitive)
        })
    }

    /// `opaque` is a command that could not be split, so no pattern can be checked against it.
    pub fn tool(&self, action: &str, resources: &[String], opaque: bool) -> Tool {
        if self.some(Action::Tool, action, resources) {
            return Tool::Denied;
        }
        let unsure = opaque
            && [Action::Tool, Action::Automatic]
                .into_iter()
                .any(|policy| self.unsure(policy));
        if unsure || self.some(Action::Automatic, action, resources) {
            return Tool::Ask;
        }
        Tool::Open
    }

    /// Whether some command is denied. Only a rule for all of them lifts it.
    fn unsure(&self, action: Action) -> bool {
        let mut own = self.0.iter().filter(|policy| policy.action == action);
        own.rfind(|policy| {
            matches!(policy.resource.as_str(), "*" | "shell:*")
                || (policy.denies && policy.resource.starts_with("shell:"))
        })
        .is_some_and(|policy| policy.denies)
    }

    pub fn unsaved(&self, action: &str, resources: &[String], save: &[String]) -> bool {
        self.some(Action::Save, action, resources) || self.some(Action::Save, action, save)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn policies(statements: &[(&str, &str, &str)]) -> Policies {
        let statements = statements.iter().map(|(action, resource, effect)| {
            serde_json::from_value(json!({"action":action,"resource":resource,"effect":effect}))
                .unwrap()
        });
        Policies::new(statements.collect()).unwrap()
    }

    #[test]
    fn scoped_accounts_keep_the_server_policy() {
        let id = "mcp_71de0242664c1b55";
        let scoped = format!("{id}_{}", "a".repeat(64));
        let denied = policies(&[
            ("integration.connect", id, "deny"),
            ("integration.use", "mcp_71de0242664c1b55#org", "deny"),
        ]);
        assert!(denied.connect(&scoped).is_err());
        assert!(
            policies(&[("integration.connect", &scoped, "deny")])
                .connect(&scoped)
                .is_err()
        );
        assert!(denied.integration(&scoped, Some(&json!({"metadata":{"orgID":"org"}}))));
        let allowed = policies(&[
            ("integration.connect", "*", "deny"),
            ("integration.connect", id, "allow"),
        ]);
        assert!(allowed.connect(&scoped).is_ok());
    }

    #[test]
    fn the_last_statement_decides_and_old_names_still_count() {
        let found = policies(&[
            ("mcp.use", "*", "deny"),
            ("mcp.use", "McpHub", "allow"),
            ("integration.use", "plugin:/tmp/*", "deny"),
            ("integration.use", "openai#team", "deny"),
            ("integration.use", "skill:*", "deny"),
            ("skill.use", "Hub:*", "allow"),
        ]);
        assert!(found.denies(Action::Skill, "report"));
        assert!(!found.denies(Action::Skill, "Hub:tidy"));
        assert!(found.denies(Action::Mcp, "github"));
        assert!(!found.denies(Action::Mcp, "McpHub"));
        assert!(found.plugin(Path::new("/tmp/a.js")));
        assert!(!found.plugin(Path::new("/home/a.js")));
        let account = |id: &str| json!({"metadata":{"accountID":id}});
        assert!(found.integration("openai", Some(&account("team"))));
        assert!(!found.integration("openai", Some(&account("own"))));
        assert!(!found.integration("openai", None));
        assert!(found.connect("exa").is_ok());
    }

    #[test]
    fn a_command_that_cannot_be_read_asks_once_some_are_denied() {
        let line = |text: &str| [text.to_owned()];
        let found = policies(&[
            ("tool.use", "shell:git push *", "deny"),
            ("experimental.tool.auto", "edit:*", "deny"),
            ("experimental.permission.save", "shell:git *", "deny"),
        ]);
        assert_eq!(
            found.tool("shell", &line("git push origin"), false),
            Tool::Denied
        );
        assert_eq!(found.tool("shell", &line("ls"), false), Tool::Open);
        assert_eq!(found.tool("shell", &line("eval x"), true), Tool::Ask);
        assert_eq!(found.tool("edit", &line("a"), false), Tool::Ask);
        assert!(found.unsaved("shell", &line("ls"), &line("git *")));
        let lifted = policies(&[
            ("tool.use", "shell:git push *", "deny"),
            ("tool.use", "shell:*", "allow"),
        ]);
        assert_eq!(lifted.tool("shell", &line("eval x"), true), Tool::Open);
    }
}
