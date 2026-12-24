//! A deliberately bounded subset of the historical tool.schema API.
use super::{Context, JsNativeError, JsObject, JsValue, NativeFunction, Reply, js_string};
use boa_engine::{JsError, JsResult, object::FunctionObjectBuilder};
use serde_json::{Value, json};

fn invalid() -> JsError {
    JsNativeError::typ()
        .with_message("Unsupported tool schema")
        .into()
}

fn descriptor(value: &JsValue, ctx: &mut Context) -> JsResult<Value> {
    let obj = value.as_object().ok_or_else(invalid)?;
    let spec = obj.get(js_string!("__arcSpec"), ctx)?;
    let target = if spec.is_undefined() { value } else { &spec };
    target.to_json(ctx)?.ok_or_else(invalid)
}

fn field(spec: Value, ctx: &mut Context) -> JsResult<JsValue> {
    let object = JsObject::with_null_proto();
    let raw = JsValue::from_json(&spec, ctx)?;
    object.set(js_string!("__arcSpec"), raw, true, ctx)?;
    for method in ["optional", "describe", "int", "min", "max"] {
        let func = NativeFunction::from_copy_closure(move |this, args, ctx| {
            let mut next = descriptor(this, ctx)?;
            let arg = || args.first().ok_or_else(invalid);
            match method {
                "optional" => next["optional"] = json!(true),
                "describe" => {
                    next["description"] = json!(
                        arg()?
                            .as_string()
                            .ok_or_else(invalid)?
                            .to_std_string()
                            .map_err(|_| invalid())?
                    )
                }
                "int" if next["type"] == "number" => next["type"] = json!("integer"),
                "min" | "max" => {
                    let value = arg()?
                        .as_number()
                        .filter(|n| n.is_finite())
                        .ok_or_else(invalid)?;
                    let key = match next["type"].as_str() {
                        Some("integer" | "number") => {
                            if method == "min" {
                                "minimum"
                            } else {
                                "maximum"
                            }
                        }
                        Some("string") if value >= 0.0 && value.fract() == 0.0 => {
                            if method == "min" {
                                "minLength"
                            } else {
                                "maxLength"
                            }
                        }
                        _ => return Err(invalid()),
                    };
                    let value = match next[key].as_f64() {
                        Some(prior) if method == "min" => prior.max(value),
                        Some(prior) => prior.min(value),
                        None => value,
                    };
                    next[key] = if key.ends_with("Length") {
                        json!(value as u64)
                    } else {
                        json!(value)
                    };
                }
                _ => return Err(invalid()),
            }
            field(next, ctx)
        });
        let func = FunctionObjectBuilder::new(ctx.realm(), func).build();
        object.set(js_string!(method), func, true, ctx)?;
    }
    Ok(object.into())
}

pub fn api(ctx: &mut Context) -> JsResult<JsObject> {
    let schema = JsObject::with_null_proto();
    for kind in ["string", "number", "boolean", "enum", "array"] {
        let func = NativeFunction::from_copy_closure(move |_, args, ctx| {
            let spec = match kind {
                "enum" => {
                    let values = args
                        .first()
                        .ok_or_else(invalid)?
                        .to_json(ctx)?
                        .ok_or_else(invalid)?;
                    if !values.as_array().is_some_and(|items| {
                        !items.is_empty() && items.iter().all(Value::is_string)
                    }) {
                        return Err(invalid());
                    }
                    json!({"type":"string","enum":values})
                }
                "array" => {
                    json!({"type":"array","items":descriptor(args.first().ok_or_else(invalid)?,ctx)?})
                }
                _ => json!({"type":kind}),
            };
            field(spec, ctx)
        });
        let func = FunctionObjectBuilder::new(ctx.realm(), func).build();
        schema.set(js_string!(kind), func, true, ctx)?;
    }
    Ok(schema)
}

pub fn parameters(args: &JsValue, ctx: &mut Context) -> Reply<Value> {
    let mut fields = serde_json::Map::new();
    let mut required = vec![];
    if !args.is_undefined() {
        let args = args.as_object().ok_or("schema")?;
        for key in args.own_property_keys(ctx).map_err(|_| "schema")? {
            let boa_engine::property::PropertyKey::String(name) = key else {
                return Err("schema");
            };
            let key = name.to_std_string().map_err(|_| "schema")?;
            let entry = args.get(name, ctx).map_err(|_| "schema")?;
            let mut spec = descriptor(&entry, ctx).map_err(|_| "schema")?;
            if !matches!(
                spec["type"].as_str(),
                Some("string" | "number" | "integer" | "boolean" | "object" | "array")
            ) {
                return Err("schema");
            }
            if spec.as_object_mut().ok_or("schema")?.remove("optional") != Some(Value::Bool(true)) {
                required.push(key.clone());
            }
            fields.insert(key, spec);
        }
    }
    Ok(
        json!({"type":"object","properties":fields,"required":required,"additionalProperties":false}),
    )
}

fn accepts(field: &Value, value: &Value) -> bool {
    if let Some(choices) = field["enum"].as_array()
        && !choices.contains(value)
    {
        return false;
    }
    match field["type"].as_str() {
        Some("boolean") => value.is_boolean(),
        Some("object") => value.is_object(),
        Some("array") => value.as_array().is_some_and(|items| {
            field["items"].is_null() || items.iter().all(|item| accepts(&field["items"], item))
        }),
        Some("string") => value.as_str().is_some_and(|text| {
            let count = text.encode_utf16().count() as u64;
            field["minLength"].as_u64().is_none_or(|v| count >= v)
                && field["maxLength"].as_u64().is_none_or(|v| count <= v)
        }),
        Some("integer" | "number") => value.as_f64().is_some_and(|n| {
            (field["type"] == "number" || n.fract() == 0.0)
                && field["minimum"].as_f64().is_none_or(|min| n >= min)
                && field["maximum"].as_f64().is_none_or(|max| n <= max)
        }),
        _ => false,
    }
}

pub fn validate(params: &Value, input: &Value) -> Reply<()> {
    let fields = input.as_object().ok_or("input")?;
    if params["required"]
        .as_array()
        .ok_or("schema")?
        .iter()
        .all(|key| key.as_str().is_some_and(|name| fields.contains_key(name)))
        && fields
            .iter()
            .all(|(name, value)| accepts(&params["properties"][name], value))
    {
        return Ok(());
    }
    Err("input")
}
