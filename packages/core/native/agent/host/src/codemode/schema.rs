//! Writes the JSON schemas of tools as the TypeScript types models read, as
//! `packages/codemode/src/codemode/tool-schema.ts` does.
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

const DEPTH: usize = 8;
const UNKNOWN: &str = "unknown";

type Definitions = BTreeMap<String, Value>;

pub fn identifier(name: &str) -> bool {
    let mut letters = name.chars();
    letters
        .next()
        .is_some_and(|own| own.is_ascii_alphabetic() || matches!(own, '_' | '$'))
        && letters.all(|own| own.is_ascii_alphanumeric() || matches!(own, '_' | '$'))
}

fn key(name: &str) -> String {
    if identifier(name) {
        name.into()
    } else {
        json!(name).to_string()
    }
}

fn definition(reference: &str) -> Option<String> {
    let path = reference.strip_prefix("#/")?;
    let name = path
        .strip_prefix("$defs/")
        .or_else(|| path.strip_prefix("definitions/"))?;
    let name = percent(name);
    (!name.contains('/')).then(|| name.replace("~1", "/").replace("~0", "~"))
}

fn percent(text: &str) -> String {
    let mut pairs = url::form_urlencoded::parse(text.as_bytes());
    match pairs.next() {
        Some((name, _)) if text.contains('%') => name.into_owned(),
        _ => text.into(),
    }
}

/// A number that some generators write as `number | "Infinity" | "-Infinity" | "NaN"`.
fn sentinel(schema: &Value) -> bool {
    schema["type"] == "string"
        && schema["enum"].as_array().is_some_and(|all| {
            !all.is_empty()
                && all
                    .iter()
                    .all(|own| matches!(own.as_str(), Some("NaN" | "Infinity" | "-Infinity")))
        })
}

fn hollow(schema: &Value) -> bool {
    const NOTES: [&str; 7] = [
        "not",
        "title",
        "description",
        "default",
        "examples",
        "readOnly",
        "writeOnly",
    ];
    schema["not"] == json!({"type":"null"})
        && schema
            .as_object()
            .is_some_and(|own| own.keys().all(|key| NOTES.contains(&key.as_str())))
}

fn both(members: Vec<String>) -> String {
    let known = members.into_iter().filter(|own| own != UNKNOWN);
    let known = known.collect::<Vec<_>>();
    match known.as_slice() {
        [] => UNKNOWN.into(),
        [one] => one.clone(),
        many => {
            let many = many.iter().map(|own| {
                if own.contains(" | ") {
                    format!("({own})")
                } else {
                    own.clone()
                }
            });
            many.collect::<Vec<_>>().join(" & ")
        }
    }
}

/// Whether it names a type that is missing, or that is made of itself.
fn unresolved(schema: &Value, known: &Definitions, seen: &BTreeSet<String>, depth: usize) -> bool {
    if depth > 64 {
        return true;
    }
    if let Some(reference) = schema["$ref"].as_str() {
        let Some(name) = definition(reference).filter(|name| !seen.contains(name)) else {
            return true;
        };
        let Some(own) = known.get(&name) else {
            return true;
        };
        let mut seen = seen.clone();
        seen.insert(name);
        if unresolved(own, known, &seen, depth + 1) {
            return true;
        }
    }
    let lists = ["anyOf", "oneOf", "allOf"].into_iter();
    let lists = lists.flat_map(|key| schema[key].as_array().into_iter().flatten());
    let fields = schema["properties"].as_object().into_iter().flatten();
    let more = [&schema["items"], &schema["additionalProperties"]].into_iter();
    lists
        .chain(fields.map(|(_, own)| own))
        .chain(more.filter(|own| own.is_object()))
        .any(|own| unresolved(own, known, seen, depth + 1))
}

fn tags(schema: &Value) -> String {
    let mut tags = Vec::new();
    if schema["deprecated"] == true {
        tags.push("@deprecated".into());
    }
    if let Some(value) = schema.get("default") {
        tags.push(format!("@default {value}"));
    }
    if let Some(format) = schema["format"].as_str() {
        tags.push(format!("@format {format}"));
    }
    let integer = schema["type"] == "integer";
    if integer {
        tags.push("@integer".into());
    }
    for key in [
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "multipleOf",
        "minLength",
        "maxLength",
        "pattern",
        "minItems",
        "maxItems",
    ] {
        let value = &schema[key];
        // The bounds of every whole number say nothing.
        let edge = value
            .as_i64()
            .is_some_and(|own| own.abs() == 9_007_199_254_740_991);
        if integer && edge && matches!(key, "minimum" | "maximum") {
            continue;
        }
        match (key, value) {
            ("pattern", Value::String(text)) => tags.push(format!("@pattern {text}")),
            (_, Value::Number(number)) if key != "pattern" => tags.push(format!("@{key} {number}")),
            _ => {}
        }
    }
    if schema["uniqueItems"] == true {
        tags.push("@uniqueItems true".into());
    }
    tags.join(" ")
}

fn notes(schema: &Value, width: usize) -> Vec<String> {
    let summary = tags(schema);
    let text = schema["description"]
        .as_str()
        .unwrap_or_default()
        .trim_end();
    let mut lines = text.split('\n').map(str::trim_end).collect::<Vec<_>>();
    while lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    if let [line] = lines.as_slice()
        && !summary.is_empty()
        && !summary.contains('\n')
    {
        let dot = if line.ends_with('.') { "" } else { "." };
        let inline = format!("{line}{dot} {summary}");
        if width + inline.encode_utf16().count() + 7 <= 120 {
            return vec![inline];
        }
    }
    let mut lines = lines.into_iter().map(String::from).collect::<Vec<_>>();
    if !summary.is_empty() {
        lines.extend(summary.split('\n').map(String::from));
    }
    lines
}

fn doc(schema: &Value, pad: &str) -> String {
    let mut content = notes(schema, pad.len());
    let is = |kind: &str| {
        let own = &schema["type"];
        own == kind || own.as_array().is_some_and(|own| own.contains(&json!(kind)))
    };
    let mut append = |label: &str, child: &Value| {
        let lines = notes(child, pad.len() + label.len() + 2);
        for (index, line) in lines.into_iter().enumerate() {
            content.push(match (index, line.is_empty()) {
                (0, _) => format!("{label}: {line}"),
                (_, true) => line,
                _ => format!("  {line}"),
            });
        }
    };
    if is("array") && schema["items"].is_object() {
        append("Each item", &schema["items"]);
    }
    let fields = schema["properties"].as_object();
    if (is("object") || fields.is_some()) && schema["additionalProperties"].is_object() {
        let some = fields.is_some_and(|own| !own.is_empty());
        let label = if some {
            "Each additional value"
        } else {
            "Each value"
        };
        append(label, &schema["additionalProperties"]);
    }
    let content = content.iter().map(|line| line.replace("*/", "* /"));
    let content = content.collect::<Vec<_>>();
    match content.as_slice() {
        [] => String::new(),
        [line] if pad.len() + line.encode_utf16().count() + 7 <= 120 => {
            format!("{pad}/** {line} */\n")
        }
        lines => {
            let lines = lines.iter().map(|line| {
                if line.is_empty() {
                    format!("{pad} *")
                } else {
                    format!("{pad} * {line}")
                }
            });
            let lines = lines.collect::<Vec<_>>().join("\n");
            format!("{pad}/**\n{lines}\n{pad} */\n")
        }
    }
}

struct Render<'a> {
    /// On several lines, with the descriptions.
    pretty: bool,
    known: &'a Definitions,
    depth: usize,
    seen: &'a BTreeSet<String>,
}

impl Render<'_> {
    fn deeper(&self, schema: &Value) -> String {
        let depth = self.depth + 1;
        Render { depth, ..*self }.write(schema)
    }

    fn without(&self, schema: &Map<String, Value>, keys: &[&str]) -> String {
        let mut rest = schema.clone();
        rest.retain(|key, _| !keys.contains(&key.as_str()));
        self.deeper(&rest.into())
    }

    fn write(&self, schema: &Value) -> String {
        let Some(fields) = schema.as_object().filter(|_| self.depth <= DEPTH) else {
            return UNKNOWN.into();
        };
        let own = ["definitions", "$defs"].into_iter();
        let own = own.filter_map(|key| fields.get(key)?.as_object());
        let mut known = None;
        for own in own {
            let all = known.get_or_insert_with(|| self.known.clone());
            all.extend(own.iter().map(|(name, own)| (name.clone(), own.clone())));
        }
        let known = known.as_ref().unwrap_or(self.known);
        let inner = Render { known, ..*self };
        if let Some(reference) = schema["$ref"].as_str() {
            let name = definition(reference).filter(|name| !self.seen.contains(name));
            let Some((name, own)) = name.and_then(|name| Some((name.clone(), known.get(&name)?)))
            else {
                return UNKNOWN.into();
            };
            let mut seen = self.seen.clone();
            seen.insert(name);
            let seen = &seen;
            let named = Render { seen, ..inner }.write(own);
            return both(vec![named, inner.without(fields, &["$ref"])]);
        }
        if let Some(value) = fields.get("const") {
            return value.to_string();
        }
        if let Some(all) = schema["enum"].as_array() {
            // No value matches an empty one.
            if all.is_empty() {
                return "never".into();
            }
            let all = all.iter().map(Value::to_string);
            return all.collect::<Vec<_>>().join(" | ");
        }
        let listed = schema["anyOf"].as_array().or(schema["oneOf"].as_array());
        if let Some(listed) = listed {
            let number = listed.iter().any(|own| own["type"] == "number");
            let listed = listed.iter().filter(|own| !(number && sentinel(own)));
            let listed = listed.collect::<Vec<_>>();
            if number && listed.iter().all(|own| own["type"] == "number") {
                return "number".into();
            }
            if let [first, second] = listed.as_slice()
                && first["type"] == "object"
                && first.get("properties").is_none()
                && second["type"] == "array"
                && second.get("items").is_none()
            {
                return "{}".into();
            }
            let members = listed.iter().map(|own| inner.deeper(own));
            let members = members.collect::<Vec<_>>();
            if members.iter().any(|own| own == UNKNOWN) {
                return UNKNOWN.into();
            }
            let rest = inner.without(fields, &["anyOf", "oneOf"]);
            return both(vec![members.join(" | "), rest]);
        }
        if let Some(all) = schema["allOf"].as_array() {
            if all
                .iter()
                .any(|own| unresolved(own, known, &BTreeSet::new(), 0))
            {
                return UNKNOWN.into();
            }
            let mut members = vec![inner.without(fields, &["allOf"])];
            members.extend(all.iter().map(|own| inner.deeper(own)));
            return both(members);
        }
        if let Some(kinds) = schema["type"].as_array() {
            let kinds = kinds.iter().map(|kind| {
                let mut one = fields.clone();
                one.insert("type".into(), kind.clone());
                inner.deeper(&one.into())
            });
            return kinds.collect::<Vec<_>>().join(" | ");
        }
        match schema["type"].as_str() {
            Some("string") => return "string".into(),
            Some("number" | "integer") => return "number".into(),
            Some("boolean") => return "boolean".into(),
            Some("null") => return "null".into(),
            Some("array") => {
                let empty = json!({});
                let items = fields.get("items").unwrap_or(&empty);
                return format!("Array<{}>", inner.deeper(items));
            }
            Some("object") => {}
            _ if fields.get("properties").is_some_and(Value::is_object) => {}
            _ if hollow(schema) => return "{}".into(),
            _ => return UNKNOWN.into(),
        }
        let required = schema["required"].as_array();
        let needed = |name: &str| required.is_some_and(|own| own.contains(&json!(name)));
        let pad = "  ".repeat(self.depth + 1);
        let all = schema["properties"].as_object().into_iter().flatten();
        let more = &schema["additionalProperties"];
        let mut lines = all
            .map(|(name, own)| {
                let mark = if needed(name) { "" } else { "?" };
                let kind = inner.deeper(own);
                if !self.pretty {
                    return format!("{}{mark}: {kind}", key(name));
                }
                format!("{}{pad}{}{mark}: {kind},", doc(own, &pad), key(name))
            })
            .collect::<Vec<_>>();
        if more.is_object() {
            let own = format!("[key: string]: {}", inner.deeper(more));
            lines.push(if self.pretty {
                format!("{pad}{own},")
            } else {
                own
            });
        }
        if lines.is_empty() {
            return "{}".into();
        }
        if !self.pretty {
            return format!("{{ {} }}", lines.join("; "));
        }
        format!("{{\n{}\n{}}}", lines.join("\n"), "  ".repeat(self.depth))
    }
}

pub fn typescript(schema: &Value) -> String {
    render(schema, true)
}

/// The same on one line, without descriptions.
pub fn compact(schema: &Value) -> String {
    render(schema, false)
}

fn render(schema: &Value, pretty: bool) -> String {
    let (known, seen) = (&Definitions::new(), &BTreeSet::new());
    Render {
        pretty,
        known,
        depth: 0,
        seen,
    }
    .write(schema)
}

/// The names of its fields.
pub fn fields(schema: &Value) -> Vec<String> {
    let mut own = schema;
    if let Some(name) = schema["$ref"].as_str().and_then(definition) {
        let mut found = ["definitions", "$defs"].into_iter();
        let found = found.find_map(|key| schema[key].get(&name));
        own = found.unwrap_or(schema);
    }
    let own = own["properties"].as_object().into_iter().flatten();
    own.map(|(name, _)| name.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_keep_their_notes_and_stop_at_themselves() {
        let schema = json!({"type":"object","required":["title"],"$defs":{"User":{"type":"object",
            "properties":{"boss":{"$ref":"#/$defs/User"}}}},"properties":{
            "title":{"type":"string","description":"A */ name","minLength":1},
            "odd key":{"type":["integer","null"]},"who":{"$ref":"#/$defs/User"},
            "tags":{"type":"array","items":{"enum":["a",2]}}}});
        let shown = typescript(&schema);
        assert!(shown.contains("  /** A * / name. @minLength 1 */\n  title: string,"));
        assert!(shown.contains("\"odd key\"?: number | null,"), "{shown}");
        assert!(
            shown.contains("who?: {\n    boss?: unknown,\n  },"),
            "{shown}"
        );
        assert!(shown.contains("tags?: Array<\"a\" | 2>,"), "{shown}");
        assert_eq!(typescript(&json!({"type":"object"})), "{}");
        assert_eq!(typescript(&json!(true)), "unknown");
    }
}
