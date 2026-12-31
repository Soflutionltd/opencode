//! Opt-in routing from the trusted launch profile. An unassigned folder gets no servers.
use super::{Config, Refused, Settings};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::DirBuilder,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Route {
    root: PathBuf,
    account: String,
    #[serde(default)]
    credentials: BTreeMap<String, String>,
    servers: BTreeMap<String, Config>,
}

impl Route {
    pub(crate) fn account_at(&self, directory: &Path) -> Option<&str> {
        (self.root == directory && !self.account.trim().is_empty()).then_some(&self.account)
    }
}

impl Settings {
    pub(crate) fn route(&mut self, project: &Path, routes: &[Route]) -> Result<(), &'static str> {
        let current = project.canonicalize().map_err(|_| "MCP project root")?;
        self.servers.clear();
        self.credentials.clear();
        self.direct = Some(String::new());
        for route in routes {
            if !route.root.is_absolute() || route.account.trim().is_empty() {
                return Err("Invalid MCP account binding");
            }
            if route.root.canonicalize().map_err(|_| "MCP account root")? != current {
                continue;
            }
            if self.direct.as_deref() != Some("") {
                return Err("Ambiguous MCP account binding");
            }
            for (name, config) in &route.servers {
                if name.is_empty()
                    || !name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                    || matches!(
                        name.to_lowercase().as_str(),
                        "mcphub" | "opaque" | "discovery"
                    )
                {
                    return Err("Invalid direct MCP name");
                }
                match config {
                    Config::Local {
                        command,
                        cwd,
                        environment,
                        ..
                    } => {
                        if command.len() != 1
                            || cwd.is_some()
                            || !environment.is_empty()
                            || command
                                .first()
                                .is_none_or(|program| !Path::new(program).is_absolute())
                        {
                            return Err(
                                "Direct MCP requires an absolute executable and an isolated environment",
                            );
                        }
                    }
                    Config::Remote {
                        url,
                        headers,
                        oauth,
                        ..
                    } => {
                        let address =
                            url::Url::parse(url).map_err(|_| "Invalid direct MCP address")?;
                        if matches!(oauth, Some(super::Accounts::With(_)))
                            || !headers.is_empty()
                            || address.scheme() != "https"
                            || !address.username().is_empty()
                            || address.password().is_some()
                            || address.query().is_some()
                            || address.fragment().is_some()
                        {
                            return Err("Direct MCP requires HTTPS without embedded credentials");
                        }
                    }
                }
            }
            self.direct = Some(route.account.clone());
            self.credentials.clone_from(&route.credentials);
            self.servers.clone_from(&route.servers);
        }
        Ok(())
    }
}

pub(super) fn isolate(
    root: &Path,
    name: &str,
    environment: &mut BTreeMap<String, String>,
) -> Result<PathBuf, Refused> {
    let home = root.join(format!("{:x}", Sha256::digest(name)));
    for (key, folder) in [
        ("HOME", ""),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_STATE_HOME", "state"),
        ("TMPDIR", "tmp"),
    ] {
        let path = home.join(folder);
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)
            .map_err(|_| Refused::Failed("Cannot create private MCP directory".into()))?;
        if path.canonicalize().ok().as_deref() != Some(path.as_path()) {
            return Err(Refused::Failed("MCP directory is not canonical".into()));
        }
        environment.insert(
            key.into(),
            path.to_str()
                .ok_or_else(|| Refused::Failed("Invalid private MCP path".into()))?
                .into(),
        );
    }
    environment.insert("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into());
    Ok(home)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn local_profiles_use_distinct_private_directories() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap();
        let mut env = BTreeMap::new();
        let first = isolate(&path, "first", &mut env).ok().unwrap();
        assert_eq!(Path::new(&env["HOME"]), first);
        assert!(Path::new(&env["TMPDIR"]).starts_with(&first));
        let second = isolate(&path, "second", &mut env).ok().unwrap();
        assert_ne!(first, second);
        assert!(second.starts_with(path));
    }

    #[test]
    fn direct_routes_reject_ambient_credentials_and_arguments() {
        let root = tempfile::tempdir().unwrap();
        for server in [
            json!({"type":"local","command":["/usr/bin/example","--profile"]}),
            json!({"type":"remote","url":"https://example.org","headers":{"X-Example":"sample"}}),
            json!({"type":"remote","url":"https://example.org","oauth":{"scope":"demo"}}),
        ] {
            let routes: Vec<Route> = serde_json::from_value(
                json!([{"root":root.path(),"account":"one","servers":{"demo":server}}]),
            )
            .unwrap();
            assert!(Settings::default().route(root.path(), &routes).is_err());
        }
    }

    #[test]
    fn account_is_exact_and_unassigned_projects_never_inherit() {
        let root = tempfile::tempdir().unwrap();
        let child = tempfile::tempdir_in(root.path()).unwrap();
        let routes: Vec<Route> = serde_json::from_value(json!([{"root":root.path(),"account":"one","servers":{"demo":{"type":"remote","url":"https://example.org/mcp"}}}])).unwrap();
        let mut settings = Settings::default();
        settings.route(root.path(), &routes).unwrap();
        assert!(settings.servers.contains_key("demo"));
        settings.route(child.path(), &routes).unwrap();
        assert!(settings.servers.is_empty());
        assert!(
            settings
                .route(root.path(), &[routes[0].clone(), routes[0].clone()])
                .is_err()
        );
    }
}
