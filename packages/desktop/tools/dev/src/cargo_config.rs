//! What a developer's own Cargo configuration says of sccache, for the scripts that add to it.
use crate::repo::Failed;
use serde_json::json;
use std::path::Path;
use toml::{Table, Value};

/// A variable that can be added to: nothing when it is not there, and an error when it is forced,
/// relative or not a text.
fn variable(env: Option<&Table>, name: &str) -> Result<Option<String>, Failed> {
    let Some(own) = env.and_then(|env| env.get(name)) else {
        return Ok(None);
    };
    let set = |name: &str| {
        own.get(name)
            .is_some_and(|own| own.as_bool() != Some(false))
    };
    let text = own.as_str().or_else(|| own.get("value")?.as_str());
    let text =
        text.filter(|text| !set("force") && !set("relative") && !text.contains(['\n', '\t']));
    text.map(|text| Some(text.to_owned()))
        .ok_or_else(|| format!("{name} can not be added to"))
}

/// As lines of a name and a value for a shell, or as JSON.
pub fn run(path: &Path, lines: bool) -> Result<(), Failed> {
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    let config = text.parse::<Table>().map_err(|error| error.to_string())?;
    let table = |name: &str| config.get(name).and_then(Value::as_table);
    let env = table("env");
    let dirs = variable(env, "SCCACHE_BASEDIRS")?;
    let verbatim = variable(env, "SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS")?;
    let flags = table("build").is_some_and(|build| build.contains_key("rustflags"));
    if lines {
        let own = [
            ("HAS_BUILD_RF", flags.then(|| "1".into())),
            ("BASEDIRS", dirs),
            ("VERBATIM", verbatim),
        ];
        for (name, value) in own {
            if let Some(value) = value {
                println!("{name}\t{value}");
            }
        }
        return Ok(());
    }
    let incremental = env.and_then(|env| env.get("SCCACHE_ALLOW_INCREMENTAL"));
    let incremental =
        incremental.and_then(|own| own.as_str().or_else(|| own.get("value")?.as_str()));
    let found = json!({
        "HasBuildRustflags": flags,
        "HasBasedirs": dirs.is_some(),
        "Basedirs": dirs.unwrap_or_default(),
        "HasVerbatim": verbatim.is_some(),
        "Verbatim": verbatim.unwrap_or_default(),
        "HasAllowIncremental": incremental.is_some_and(|own| !own.trim().is_empty()),
    });
    println!("{found}");
    Ok(())
}
