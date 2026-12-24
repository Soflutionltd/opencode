//! Expose a projection of the managed configuration, never the connection objects.
use super::{Context, Reply, hub, read_optional};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

fn visible(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn json_file(path: &Path) -> Reply<Option<Value>> {
    read_optional(path)?
        .map(|s| serde_json::from_str(&s).map_err(|_| "settings"))
        .transpose()
}

pub fn servers(home: &Path) -> Reply<Vec<Value>> {
    let Some(config) = json_file(&home.join(".McpHub/config.json"))? else {
        return Ok(vec![]);
    };
    let Some(map) = config.get("mcpServers").or_else(|| config.get("servers")) else {
        return Ok(vec![]);
    };
    let mut keys = HashSet::new();
    let mut rows = vec![];
    for (name, entry) in map.as_object().ok_or("settings")? {
        let key = name.to_ascii_lowercase();
        if !visible(name)
            || key.starts_with(['_', '.'])
            || key.starts_with("memorypilot")
            || key.starts_with("mcphub")
            || !keys.insert(key)
        {
            continue;
        }
        rows.push(json!({"name":name,"kind":"mcp","disabled":entry["disabled"]==true}));
    }
    Ok(rows)
}

#[derive(Deserialize)]
struct Catalog {
    count: usize,
    skills: Vec<Skill>,
}
#[derive(Deserialize)]
struct Skill {
    name: String,
    origin: String,
}

fn skills(text: &str) -> Reply<Vec<Value>> {
    let list: Catalog = serde_json::from_str(text).map_err(|_| "catalog")?;
    if list.count != list.skills.len() {
        return Err("catalog");
    }
    let mut ids = HashSet::new();
    let mut rows = vec![];
    for item in list.skills {
        if item.name.len() > 512 || !item.name.split(':').all(visible) {
            return Err("catalog");
        }
        match item.origin.as_str() {
            "perso" | "vendor" => {}
            other => {
                let plugin = other
                    .strip_prefix("plugin:")
                    .filter(|p| visible(p))
                    .ok_or("catalog")?;
                if item.name.split_once(':').map(|(p, _)| p) != Some(plugin) {
                    return Err("catalog");
                }
            }
        }
        // A plugin prefix is part of the tool ID. Equal short names are not aliases.
        if ids.insert(item.name.to_ascii_lowercase()) {
            rows.push(json!({"kind":"skill","name":item.name,"origin":item.origin}));
        }
    }
    Ok(rows)
}

fn plugins(home: &Path) -> Reply<Vec<Value>> {
    let files = match fs::read_dir(home.join(".McpHub/agents/plugins")) {
        Ok(files) => files,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err("settings"),
    };
    let mut names = vec![];
    for entry in files {
        let entry = entry.map_err(|_| "settings")?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if visible(&name) && entry.file_type().map_err(|_| "settings")?.is_dir() {
            names.push(name)
        }
    }
    names.sort_by_key(|s| s.to_ascii_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    Ok(names
        .into_iter()
        .map(|name| json!({"kind":"plugin","name":name}))
        .collect())
}

fn inherited(home: &Path) -> Reply<Value> {
    let profile = home.join(".config/arccode-internal");
    let file = profile.join("soflution.json");
    // Match the service profile. Never follow a project-supplied instruction path.
    let Some(service) = json_file(&home.join(".config/opencode/service-arccode-internal.json"))?
    else {
        return Ok(Value::Null);
    };
    if service["env"]["OPENCODE_CONFIG"].as_str() != file.to_str() {
        return Ok(Value::Null);
    }
    let config = json_file(&file)?.ok_or("settings")?;
    let mut policies = vec![];
    let mut keys = HashSet::new();
    for rule in config["policies"].as_array().into_iter().flatten() {
        let action = rule["action"].as_str().ok_or("settings")?;
        let resource = rule["resource"].as_str().ok_or("settings")?;
        let effect = rule["effect"].as_str().ok_or("settings")?;
        if !visible(action)
            || !matches!(effect, "ask" | "allow" | "deny")
            || resource.len() > 180
            || !resource
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':' | b'*'))
        {
            return Err("settings");
        }
        if keys.insert((action, resource, effect)) {
            policies.push(json!({"action":action,"resource":resource,"effect":effect}));
        }
    }
    let mut docs = vec![];
    for (id, path) in [
        ("organization", home.join(".McpHub/agents/rules/AGENTS.md")),
        ("routing", profile.join("routing.md")),
    ] {
        if config["instructions"]
            .as_array()
            .is_some_and(|a| a.iter().any(|p| p.as_str() == path.to_str()))
        {
            if path.canonicalize().map_err(|_| "settings")? != path || !path.is_file() {
                return Err("settings");
            }
            let text = read_optional(&path)?.ok_or("settings")?;
            docs.push(json!({"origin":id,"text":text}));
        }
    }
    Ok(json!({"policies":policies,"documents":docs}))
}

pub async fn load(ctx: &Context) -> Reply<(Vec<Value>, Value, bool)> {
    let mut rows = servers(&ctx.home)?;
    rows.extend(plugins(&ctx.home)?);
    let rules = inherited(&ctx.home).unwrap_or_else(|_| json!({"unavailable":true}));
    let catalog = hub::catalog(ctx).await.and_then(|s| skills(&s));
    match catalog {
        Ok(items) => {
            rows.extend(items);
            Ok((rows, rules, false))
        }
        Err(_) => Ok((rows, rules, true)),
    }
}

#[cfg(test)]
mod tests {
    use super::{inherited, servers, skills};
    use serde_json::json;
    use std::fs;

    #[test]
    fn qualified_ids_are_unique_and_private_fields_do_not_cross_the_bridge() {
        let reply = json!({"count":5,"skills":[
            {"origin":"perso","name":"design","description":"private"},
            {"origin":"vendor","name":"DESIGN"},
            {"origin":"vendor","name":"layout"},
            {"origin":"plugin:studio","name":"studio:design"},
            {"origin":"plugin:studio","name":"studio:agent:design"}
        ]});
        let rows = skills(&reply.to_string()).unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(
            rows[0],
            json!({"origin":"perso","name":"design","kind":"skill"})
        );
        assert_eq!(rows[3]["name"], "studio:agent:design");
        assert!(skills(r#"{"count":1,"skills":[]}"#).is_err());
    }

    #[test]
    fn organization_instructions_are_read_only_from_known_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let profile = home.join(".config/arccode-internal");
        let service = home.join(".config/opencode");
        fs::create_dir_all(&profile).unwrap();
        fs::create_dir_all(&service).unwrap();
        let file = profile.join("soflution.json");
        let routing = profile.join("routing.md");
        fs::write(&routing, "approved").unwrap();
        let policy = json!({"action":"tool.use","resource":"*","effect":"deny"});
        fs::write(&file,json!({"instructions":[routing,routing,home.join("ignored")],"policies":[policy,policy]}).to_string()).unwrap();
        assert!(inherited(&home).unwrap().is_null());
        fs::write(
            service.join("service-arccode-internal.json"),
            json!({"env":{"OPENCODE_CONFIG":file}}).to_string(),
        )
        .unwrap();
        let view = inherited(&home).unwrap();
        assert_eq!(
            view["documents"],
            json!([{"origin":"routing","text":"approved"}])
        );
        assert_eq!(view["policies"], json!([policy]));
    }

    #[test]
    fn mcp_metadata_respects_precedence_and_redaction() {
        let tmp = tempfile::tempdir().unwrap();
        let hub = tmp.path().join(".McpHub");
        fs::create_dir(&hub).unwrap();
        fs::write(hub.join("config.json"),json!({
            "servers":{"unused":{}},
            "mcpServers":{"MemoryPilot":{},"_meta":{},"rocketwright":{"disabled":true,"command":"private","env":{"KEY":"private"}}}
        }).to_string()).unwrap();
        assert_eq!(
            servers(tmp.path()).unwrap(),
            vec![json!({"kind":"mcp","name":"rocketwright","disabled":true})]
        );
    }
}
