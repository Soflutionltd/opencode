//! Checks a value against the JSON schema of a tool, and leaves out the fields it does not have.
use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

/// The patterns of tabs, files and elements, which are all there are.
static KNOWN: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"^tab_[a-f0-9-]{36}$",
        r"^file_[a-f0-9-]{36}$",
        r"^@?e[1-9][0-9]*$",
    ]
    .iter()
    .filter_map(|own| Regex::new(own).ok())
    .collect()
});

pub struct Shape<'a> {
    /// The named types of the schema.
    pub known: &'a Value,
}

fn at(path: &[String]) -> String {
    if path.is_empty() {
        return String::new();
    }
    let path = path.iter().map(|own| format!("[{own}]"));
    format!("\n  at {}", path.collect::<String>())
}

/// Enough of a value to recognize it.
fn short(given: &Value) -> String {
    let text = given.to_string();
    let mut shown = text.chars().take(100).collect::<String>();
    if shown.len() < text.len() {
        shown.push('…');
    }
    shown
}

fn is(kind: &str, given: &Value) -> bool {
    match kind {
        "string" => given.is_string(),
        "number" => given.is_number(),
        "integer" => {
            given.is_i64() || given.is_u64() || given.as_f64().is_some_and(|own| own.fract() == 0.0)
        }
        "boolean" => given.is_boolean(),
        "null" => given.is_null(),
        "array" => given.is_array(),
        _ => given.is_object(),
    }
}

impl Shape<'_> {
    pub fn read(&self, schema: &Value, given: &Value) -> Result<Value, String> {
        self.step(schema, given, &mut Vec::new())
    }

    fn step(&self, schema: &Value, given: &Value, path: &mut Vec<String>) -> Result<Value, String> {
        let wrong = |wanted: &str| {
            let place = at(path);
            Err(format!("Expected {wanted}, got {}{place}", short(given)))
        };
        if let Some(name) = schema["$ref"].as_str() {
            let name = name.rsplit('/').next().unwrap_or_default();
            return match self.known.get(name) {
                Some(own) => self.step(own, given, path),
                None => Err(format!("Unknown type {name}")),
            };
        }
        if let Some(forms) = schema["anyOf"].as_array() {
            let own = forms
                .iter()
                .map(|form| self.step(form, given, &mut path.clone()));
            let mut own = own.collect::<Vec<_>>();
            if let Some(read) = own.iter().position(Result::is_ok) {
                return own.swap_remove(read);
            }
            // The form it means is told by its type.
            let meant = forms.iter().position(|form| {
                ["type", "state"].iter().any(|key| {
                    let own = form["properties"][key]["enum"].as_array();
                    own.is_some_and(|own| own.contains(&given[key]))
                })
            });
            return match meant {
                Some(meant) => own.swap_remove(meant),
                None if forms.iter().any(|form| form["type"] == "object") && given.is_object() => {
                    own.swap_remove(0)
                }
                None => wrong("one of its forms"),
            };
        }
        if let Some(all) = schema["enum"].as_array()
            && !all.contains(given)
        {
            let all = all.iter().map(Value::to_string).collect::<Vec<_>>();
            return wrong(&all.join(" | "));
        }
        let Some(kind) = schema["type"].as_str() else {
            return Ok(given.clone());
        };
        if !is(kind, given) {
            return wrong(kind);
        }
        let bound = |key: &str| schema[key].as_f64();
        if let Some(value) = given.as_f64() {
            if let Some(least) = bound("minimum").filter(|least| value < *least) {
                return wrong(&format!("a value of at least {least}"));
            }
            if let Some(most) = bound("maximum").filter(|most| value > *most) {
                return wrong(&format!("a value of at most {most}"));
            }
        }
        if let Some(text) = given.as_str() {
            if let Some(most) = bound("maxLength")
                && text.len() as f64 > most
                && text.encode_utf16().count() as f64 > most
            {
                return wrong(&format!("at most {most} characters"));
            }
            if let Some(pattern) = schema["pattern"].as_str() {
                let own = KNOWN.iter().find(|own| own.as_str() == pattern);
                if !own.is_some_and(|own| own.is_match(text)) {
                    return wrong(&format!("a string matching the RegExp {pattern}"));
                }
            }
        }
        if let Some(list) = given.as_array() {
            if bound("minItems").is_some_and(|least| (list.len() as f64) < least) {
                return wrong("a longer list");
            }
            if bound("maxItems").is_some_and(|most| list.len() as f64 > most) {
                return wrong("a shorter list");
            }
            let read = list.iter().enumerate().map(|(index, own)| {
                path.push(index.to_string());
                let read = self.step(&schema["items"], own, path)?;
                path.pop();
                Ok(read)
            });
            return read.collect();
        }
        let (Some(fields), Some(given)) = (schema["properties"].as_object(), given.as_object())
        else {
            return Ok(given.clone());
        };
        let required = schema["required"].as_array();
        let mut read = Map::new();
        for (name, own) in fields {
            path.push(json!(name).to_string());
            match given.get(name) {
                Some(value) => {
                    read.insert(name.clone(), self.step(own, value, path)?);
                }
                None if required.is_some_and(|own| own.iter().any(|own| own == name)) => {
                    return Err(format!("Missing key{}", at(path)));
                }
                None => {}
            }
            path.pop();
        }
        Ok(read.into())
    }
}
