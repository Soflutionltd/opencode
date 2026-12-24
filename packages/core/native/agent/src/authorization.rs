use arccode_settings::{DecisionInput, Layer, Rule};
use napi::bindgen_prelude::{Error, Result};
use napi_derive::napi;
use std::path::Path;

#[napi]
pub fn default_permissions() -> String {
    serde_json::Value::Array(arccode_settings::standard()).to_string()
}

#[napi]
pub fn local_decision(
    root: String,
    rules: String,
    memory: bool,
    action: String,
    resources: Vec<String>,
    internal: bool,
) -> Result<String> {
    let [global, local]: [Vec<Rule>; 2] =
        serde_json::from_str(&rules).map_err(|_| Error::from_reason("Invalid rules"))?;
    Ok(arccode_settings::decide(DecisionInput {
        root: Path::new(&root),
        action: &action,
        resources: &resources,
        internal,
        global: Layer {
            rules: &global,
            memory,
        },
        local: Layer {
            rules: &local,
            memory: true,
        },
    })
    .to_string())
}

#[napi]
pub fn review_action(request: String) -> Result<&'static str> {
    let input = serde_json::from_str(&request)
        .map_err(|_| Error::from_reason("Invalid approval request"))?;
    Ok(arccode_settings::review(input))
}
