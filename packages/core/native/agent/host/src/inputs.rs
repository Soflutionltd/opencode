//! What models give to tools: small mistakes are repaired where the schema leaves no doubt, as
//! `packages/core/src/plugin/tool-input-repair.ts` does, and the others are told with what was expected.
use super::codemode::schema;
use serde_json::{Map, Value, json};

const DEPTH: usize = 6;
/// Told at most, of one call.
const ISSUES: usize = 5;

/// Names models carry over from other programs.
pub fn alias(name: &str) -> Option<&'static str> {
    matches!(name, "bash" | "Bash").then_some("shell")
}

/// What to say of a call that ran under another name than the one it used.
pub fn note(called: &str, name: &str, expression: Option<&str>) -> String {
    let text = match expression {
        None => format!(
            "There is no \"{called}\" tool, so this ran as \"{name}\". Call \"{name}\" next time."
        ),
        Some(own) => format!(
            "{called} is a Code Mode tool, so this ran inside execute as {own}(input). Call it there next time."
        ),
    };
    format!("<tool-repair>\n{text}\n</tool-repair>")
}

/// Puts the note before what the call gave, so it survives when a long result is cut.
pub fn noted(state: &mut Value, note: &str) {
    if let Some(Value::String(text)) = state.pointer_mut("/error/message") {
        *text = format!("{note}\n\n{text}");
        state["content"] = json!([{"type":"text","text":text.clone()}]);
        return;
    }
    if let Some(Value::Array(content)) = state.get_mut("content") {
        content.insert(0, json!({"type":"text","text":note}));
    }
}

/// The input as the tool wants it. What cannot be repaired without a guess stays as it is.
pub fn mend(name: &str, input: &Value, wanted: &Value) -> Value {
    let mut input = input.clone();
    // Models say `cwd` for the folder of a command, which would then run in the wrong one.
    if name == "shell"
        && let Some(fields) = input.as_object_mut()
        && !fields.contains_key("workdir")
        && let Some(folder) = fields.remove("cwd")
    {
        fields.insert("workdir".into(), folder);
    }
    if wanted["type"] == "object" {
        repair(&mut input, wanted, wanted, 0);
    }
    input
}

fn has(kinds: &[&Value], value: &Value) -> bool {
    let kind = match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) | Value::Object(_) => "object",
    };
    kinds.iter().any(|own| *own == kind)
}

/// The type a reference stands for.
fn named<'a>(schema: &Value, root: &'a Value) -> Option<&'a Value> {
    let path = schema["$ref"].as_str()?.strip_prefix("#/")?;
    let (group, name) = path.split_once('/')?;
    if !matches!(group, "$defs" | "definitions") || name.contains('/') {
        return None;
    }
    root[group].get(name.replace("~1", "/").replace("~0", "~"))
}

fn repair(value: &mut Value, schema: &Value, root: &Value, depth: usize) {
    if depth > DEPTH {
        return;
    }
    if schema["$ref"].is_string() {
        if let Some(own) = named(schema, root) {
            repair(value, own, root, depth + 1);
        }
        return;
    }
    if let Some(kinds) = schema["type"].as_array() {
        let kinds = kinds.iter().collect::<Vec<_>>();
        let mut real = kinds.iter().filter(|own| **own != "null");
        if let (Some(only), None) = (real.next(), real.next())
            && !has(&kinds, value)
        {
            let mut own = schema.clone();
            own["type"] = (*only).clone();
            repair(value, &own, root, depth + 1);
        }
        return;
    }
    match schema["type"].as_str() {
        Some("number" | "integer") => {
            let Some(text) = value.as_str().map(str::trim) else {
                return;
            };
            if let Ok(own) = text.parse::<i64>() {
                *value = own.into();
            } else if let Ok(own) = text.parse::<f64>()
                && own.is_finite()
                && (schema["type"] == "number" || own.fract() == 0.0)
            {
                *value = own.into();
            }
        }
        Some("boolean") => match value.as_str() {
            Some("true") => *value = true.into(),
            Some("false") => *value = false.into(),
            _ => {}
        },
        Some("object") => object(value, schema, root, depth),
        Some("array") => array(value, schema, root, depth),
        Some(_) => {}
        None => {
            let (any, one) = (schema["anyOf"].as_array(), schema["oneOf"].as_array());
            if any.is_some() && one.is_some() {
                return;
            }
            let branches = any.or(one).into_iter().flatten().collect::<Vec<_>>();
            let mut real = branches.iter().filter(|own| own["type"] != "null");
            let (Some(only), None) = (real.next(), real.next()) else {
                return;
            };
            let kinds = branches.iter().map(|own| &own["type"]).collect::<Vec<_>>();
            if !value.is_null() && !has(&kinds, value) {
                repair(value, only, root, depth + 1);
            }
        }
    }
}

fn required(schema: &Value, name: &str) -> bool {
    let needed = schema["required"].as_array();
    needed.is_some_and(|all| all.iter().any(|own| own == name))
}

fn composed(schema: &Value) -> bool {
    let kinds = ["allOf", "anyOf", "oneOf"];
    kinds.iter().any(|kind| schema[kind].is_array())
}

/// Only a bare type of its own surely refuses null and `{}`. Others may take them.
fn bare(schema: &Value) -> bool {
    const LOOSE: [&str; 7] = [
        "anyOf", "oneOf", "allOf", "enum", "const", "$ref", "nullable",
    ];
    schema["type"].as_str().is_some_and(|own| own != "null")
        && LOOSE.iter().all(|key| schema.get(key).is_none())
}

fn object(value: &mut Value, schema: &Value, root: &Value, depth: usize) {
    if let Some(text) = value.as_str() {
        match serde_json::from_str::<Value>(text) {
            Ok(own) if own.is_object() => *value = own,
            _ => return,
        }
    }
    let Some(fields) = value.as_object_mut() else {
        return;
    };
    let patterned = schema["patternProperties"].is_object();
    let whole = schema["required"].as_array().into_iter().flatten();
    let whole = whole
        .filter_map(Value::as_str)
        .all(|name| fields.contains_key(name));
    let mixed = composed(schema);
    let closed = schema["additionalProperties"] == false && !patterned && !mixed && whole;
    let empty = Map::new();
    let known = schema["properties"].as_object().unwrap_or(&empty);
    fields.retain(|name, own| {
        let Some(wanted) = known.get(name) else {
            return !closed;
        };
        let optional = !required(schema, name) && !mixed && bare(wanted);
        let hollow = own.as_object().is_some_and(Map::is_empty) && wanted["type"] != "object";
        !(optional && (own.is_null() || hollow))
    });
    let extra = &schema["additionalProperties"];
    for (name, own) in fields {
        match known.get(name) {
            Some(wanted) => repair(own, wanted, root, depth + 1),
            None if extra.is_object() && !patterned => repair(own, extra, root, depth + 1),
            None => {}
        }
    }
}

fn array(value: &mut Value, schema: &Value, root: &Value, depth: usize) {
    if let Some(text) = value.as_str()
        && let Ok(own @ Value::Array(_)) = serde_json::from_str::<Value>(text)
    {
        *value = own;
    }
    let prefix = schema["prefixItems"].as_array();
    let tuple = prefix.or(schema["items"].as_array());
    let rest = match (prefix, tuple) {
        (None, Some(_)) => &schema["additionalItems"],
        _ => &schema["items"],
    };
    if let Some(items) = value.as_array_mut() {
        for (index, item) in items.iter_mut().enumerate() {
            let own = tuple.and_then(|all| all.get(index)).unwrap_or(rest);
            repair(item, own, root, depth + 1);
        }
        return;
    }
    if tuple.is_some() || !rest.is_object() {
        return;
    }
    let mut alone = value.clone();
    repair(&mut alone, rest, root, depth + 1);
    let fits = match rest["type"].as_str() {
        Some("object") => alone.is_object(),
        Some("array") => alone.is_array(),
        Some("integer") => whole(&alone),
        Some("number") => alone.is_number(),
        Some("string") => alone.is_string(),
        Some("boolean") => alone.is_boolean(),
        _ => false,
    };
    if fits {
        *value = json!([alone]);
    }
}

fn whole(value: &Value) -> bool {
    value.as_f64().is_some_and(|own| own.fract() == 0.0)
}

/// The refusal of an input that does not fit. A program sees nothing else, so it is told the type too.
pub fn check(name: &str, input: &Value, wanted: &Value, program: bool) -> Result<(), String> {
    let mut issues = Vec::new();
    // Models leave out the input of a tool that needs nothing.
    let empty = json!({});
    let given = if input.is_null() { &empty } else { input };
    look(given, wanted, wanted, "", &mut issues);
    if issues.is_empty() {
        return Ok(());
    }
    Err(refusal(name, issues, input, program.then_some(wanted)))
}

pub fn refusal(
    name: &str,
    mut issues: Vec<String>,
    input: &Value,
    wanted: Option<&Value>,
) -> String {
    let more = issues.len().saturating_sub(ISSUES);
    issues.truncate(ISSUES);
    if more > 0 {
        let what = if more == 1 { "issue" } else { "issues" };
        issues.push(format!("- ...and {more} more {what}"));
    }
    let expected = wanted.map(|own| format!("\n\nExpected input: {}", schema::compact(own)));
    format!(
        "Invalid arguments for tool \"{name}\":\n{}{}\n\nArguments provided:\n{input:#}\n\nUpdate the arguments and call the tool again.",
        issues.join("\n"),
        expected.unwrap_or_default()
    )
}

/// Whether a value looks like this kind, by its type and the fields that name kinds.
fn meant(value: &Value, schema: &Value) -> bool {
    let kind = match schema["type"].as_str() {
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        _ => false,
    };
    let mut fields = schema["properties"].as_object().into_iter().flatten();
    kind && fields.all(|(name, own)| {
        let known = own["enum"].as_array();
        known.is_none_or(|known| known.contains(&value[name]))
    })
}

fn look(value: &Value, schema: &Value, root: &Value, at: &str, issues: &mut Vec<String>) {
    let mut say = |text: String| {
        let at = if at.is_empty() { "root" } else { at };
        issues.push(format!("- {at}: {text}"));
    };
    if schema["$ref"].is_string() {
        if let Some(own) = named(schema, root)
            && at.len() < 1000
        {
            look(value, own, root, at, issues);
        }
        return;
    }
    if let Some(known) = schema["enum"].as_array() {
        if !known.contains(value) {
            let known = known.iter().map(Value::to_string).collect::<Vec<_>>();
            say(format!("Expected {}", known.join(" | ")));
        }
        return;
    }
    if let Some(all) = schema["anyOf"].as_array().or(schema["oneOf"].as_array()) {
        let fits = all.iter().any(|own| {
            let mut found = Vec::new();
            look(value, own, root, at, &mut found);
            found.is_empty()
        });
        if fits {
            return;
        }
        // The one that was meant says more than all of them.
        let mut near = all.iter().filter(|own| meant(value, own));
        match (near.next(), near.next()) {
            (Some(own), None) => look(value, own, root, at, issues),
            _ => say(format!("Expected {}", schema::compact(schema))),
        }
        return;
    }
    let Some(kind) = schema["type"].as_str() else {
        return;
    };
    let fits = match kind {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "number" => value.is_number(),
        "integer" => whole(value),
        "null" => value.is_null(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => true,
    };
    if !fits {
        return say(match kind {
            "integer" if value.is_number() => "Expected an integer".into(),
            "integer" => "Expected number".into(),
            _ => format!("Expected {kind}"),
        });
    }
    let limit = |key: &str| schema[key].as_f64();
    let long = |own: usize| limit("minLength").is_some_and(|least| (own as f64) < least);
    match value {
        Value::String(text) => {
            let length = text.encode_utf16().count();
            if long(length) {
                let least = &schema["minLength"];
                say(format!(
                    "Expected a value with a length of at least {least}"
                ));
            }
            // Other patterns are left to the tool.
            let start = schema["pattern"]
                .as_str()
                .and_then(|own| own.strip_prefix('^'));
            let plain = |own: &&str| {
                own.bytes()
                    .all(|own| own.is_ascii_alphanumeric() || own == b'_')
            };
            if let Some(start) = start.filter(plain)
                && !text.starts_with(start)
            {
                say(format!("Expected a string starting with \"{start}\""));
            }
        }
        Value::Number(own) => {
            let own = own.as_f64().unwrap_or_default();
            match (limit("minimum"), limit("maximum")) {
                (Some(least), Some(most)) if own < least || own > most => {
                    say(format!("Expected a value between {least} and {most}"));
                }
                (Some(least), None) if own < least => {
                    say(format!("Expected a value greater than or equal to {least}"));
                }
                (None, Some(most)) if own > most => {
                    say(format!("Expected a value less than or equal to {most}"));
                }
                _ => {}
            }
            if let Some(least) = limit("exclusiveMinimum").filter(|least| own <= *least) {
                say(format!("Expected a value greater than {least}"));
            }
        }
        Value::Array(items) => {
            let count = items.len() as f64;
            if limit("minItems").is_some_and(|least| count < least) {
                let least = &schema["minItems"];
                say(format!(
                    "Expected a value with a length of at least {least}"
                ));
            }
            if limit("maxItems").is_some_and(|most| count > most) {
                let most = &schema["maxItems"];
                say(format!("Expected a value with a length of at most {most}"));
            }
            for (index, item) in items.iter().enumerate() {
                look(
                    item,
                    &schema["items"],
                    root,
                    &format!("{at}[{index}]"),
                    issues,
                );
            }
        }
        Value::Object(fields) => {
            for (name, wanted) in schema["properties"].as_object().into_iter().flatten() {
                let at = if at.is_empty() {
                    name.clone()
                } else {
                    format!("{at}.{name}")
                };
                match fields.get(name) {
                    Some(Value::Null) | None
                        if required(schema, name) && wanted["type"].is_string() =>
                    {
                        issues.push(format!("- {at}: Missing key"));
                    }
                    // Models fill in fields they do not use.
                    Some(Value::Null) | None => {}
                    Some(own) => look(own, wanted, root, &at, issues),
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_mistakes_are_repaired() {
        let schema = json!({"type":"object","required":["name"],"additionalProperties":false,"$defs":{"Count":{"type":"integer"}},
            "properties":{"name":{"type":"string"},"limit":{"type":"integer"},"on":{"type":"boolean"},
            "tags":{"type":"array","items":{"type":"string"}},"counts":{"type":"array","items":{"$ref":"#/$defs/Count"}},
            "maybe":{"type":["number","null"]},"other":{"anyOf":[{"type":"number"},{"type":"null"}]},
            "pair":{"type":"array","prefixItems":[{"type":"number"},{"type":"boolean"}]},
            "inner":{"type":"object","additionalProperties":{"type":"number"}},"kind":{"type":"string","enum":["a"]}}});
        let mend = |given: Value| mend("tool", &given, &schema);
        assert_eq!(
            mend(
                json!({"name":"a","limit":" 20 ","on":"false","tags":"one","counts":"[\"1\",2]","maybe":"1.5",
                "other":"2","pair":["2","true"],"inner":"{\"a\":\"1\"}","extra":1})
            ),
            json!({"name":"a","limit":20,"on":false,"tags":["one"],"counts":[1,2],"maybe":1.5,
                "other":2,"pair":[2,true],"inner":{"a":1}})
        );
        assert_eq!(mend(json!("{\"name\":\"a\"}")), json!({"name":"a"}));
        // Fields left empty go, unless the schema may take them.
        assert_eq!(
            mend(json!({"name":"a","limit":null,"tags":{},"inner":{},"maybe":null,"kind":null})),
            json!({"name":"a","inner":{},"maybe":null,"kind":null})
        );
        // Without what it needs, an unknown field may be a name written wrong.
        for same in [
            json!({"nam":"a"}),
            json!({"name":"a","limit":"2.5"}),
            json!(["a"]),
        ] {
            assert_eq!(mend(same.clone()), same);
        }
        let shell = json!({"type":"object","properties":{"workdir":{"type":"string"}},"additionalProperties":false});
        assert_eq!(
            super::mend("shell", &json!({"cwd":"/a"}), &shell),
            json!({"workdir":"/a"})
        );
    }

    #[test]
    fn the_others_are_told_with_what_was_expected() {
        let schema = json!({"type":"object","required":["name","list"],"properties":{
            "name":{"type":"string","minLength":1},"id":{"type":"string","pattern":"^ses"},
            "limit":{"type":"integer","minimum":1,"maximum":9},"kind":{"enum":["a","b"]},
            "list":{"type":"array","minItems":1,"items":{"type":"object","required":["x"],"properties":{"x":{"type":"number"}}}}}});
        let given = json!({"name":"","id":"a","limit":10,"kind":"c","list":[{"x":1},{},{"x":"a"}]});
        let told = check("tool", &given, &schema, true).unwrap_err();
        let start = "Invalid arguments for tool \"tool\":\n- name: Expected a value with a length of at least 1\n- id: Expected a string starting with \"ses\"\n- limit: Expected a value between 1 and 9\n- kind: Expected \"a\" | \"b\"\n- list[1].x: Missing key\n- ...and 1 more issue\n\nExpected input: { name: string; id?: string; limit?: number; kind?: \"a\" | \"b\"; list: Array<{ x: number }> }\n\nArguments provided:\n{\n  \"name\": \"\",";
        assert!(told.starts_with(start), "{told}");
        assert_eq!(
            check(
                "tool",
                &json!({"name":"a","list":[{"x":1}],"id":null}),
                &schema,
                false
            ),
            Ok(())
        );
        assert_eq!(
            check("tool", &Value::Null, &json!({"type":"object"}), false),
            Ok(())
        );
        let kinds = json!({"anyOf":[{"type":"string"},{"type":"object","required":["k","x"],"properties":{
            "k":{"enum":["a"]},"x":{"type":"string"}}}]});
        let told = |given: Value| check("tool", &given, &kinds, false).unwrap_err();
        assert!(told(json!({"k":"a"})).contains("- x: Missing key"));
        assert!(
            told(json!({"k":"b"})).contains("- root: Expected string | { k: \"a\"; x: string }")
        );
    }
}
