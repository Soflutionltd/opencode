//! Adapt self-contained tool factories without granting host filesystem or process access.
use super::{Context, JsObject, JsValue, Module, NativeFunction, Reply, finish, js_string, string};
use boa_engine::{
    module::SyntheticModuleInitializer, object::FunctionObjectBuilder, property::PropertyKey,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub fn api(ctx: &mut Context) -> Module {
    Module::synthetic(
        &[js_string!("Plugin"), js_string!("tool")],
        SyntheticModuleInitializer::from_copy_closure(|module, ctx| {
            let define = FunctionObjectBuilder::new(
                ctx.realm(),
                NativeFunction::from_copy_closure(|_, args, _| {
                    Ok(args.first().cloned().unwrap_or_default())
                }),
            )
            .build();
            let plugin = JsObject::with_null_proto();
            plugin.set(js_string!("define"), define.clone(), true, ctx)?;
            module.set_export(&js_string!("Plugin"), plugin.into())?;
            module.set_export(&js_string!("tool"), define.into())?;
            Ok(())
        }),
        None,
        None,
        ctx,
    )
}

pub fn factory(module: &Module, ctx: &mut Context) -> Reply<JsObject> {
    let namespace = module.namespace(ctx);
    let key = if namespace
        .has_own_property(js_string!("default"), ctx)
        .map_err(|_| "module")?
    {
        js_string!("default")
    } else {
        let mut keys = namespace
            .own_property_keys(ctx)
            .map_err(|_| "module")?
            .into_iter()
            .filter_map(|key| match key {
                PropertyKey::String(name) => Some(name),
                _ => None,
            });
        let key = keys.next().ok_or("default")?;
        if keys.next().is_some() {
            return Err("module");
        }
        key
    };
    namespace
        .get(key, ctx)
        .map_err(|_| "module")?
        .as_object()
        .ok_or("default")
}

pub fn setup(
    factory: &JsObject,
    tools: &mut BTreeMap<String, JsObject>,
    ctx: &mut Context,
) -> Reply<Value> {
    let outcome = factory
        .call(
            &JsValue::undefined(),
            &[JsObject::with_null_proto().into()],
            ctx,
        )
        .map_err(|_| "setup")?;
    let hooks = finish(outcome, ctx)?.as_object().ok_or("setup")?;
    // Never claim a plugin is active if it also requires unsupported hooks.
    if hooks.own_property_keys(ctx).map_err(|_| "setup")?.len() != 1 {
        return Err("setup");
    }
    let entries = hooks
        .get(js_string!("tool"), ctx)
        .map_err(|_| "tool")?
        .as_object()
        .ok_or("tools")?;
    let keys = entries.own_property_keys(ctx).map_err(|_| "tools")?;
    if keys.is_empty() || keys.len() > 64 {
        return Err("tools");
    }
    let mut definitions = vec![];
    for key in keys {
        let PropertyKey::String(raw) = key else {
            return Err("name");
        };
        let name = raw.to_std_string().map_err(|_| "name")?;
        let tool = entries
            .get(raw, ctx)
            .map_err(|_| "tool")?
            .as_object()
            .ok_or("tool")?;
        let description = string(&tool, "description", ctx)?;
        if !super::tool_name(&name) || description.len() > 8192 {
            return Err("name");
        }
        let args = tool.get(js_string!("args"), ctx).map_err(|_| "schema")?;
        let properties = if args.is_undefined() {
            json!({})
        } else {
            args.to_json(ctx).map_err(|_| "schema")?.ok_or("schema")?
        };
        let fields = properties.as_object().ok_or("schema")?;
        if fields.values().any(|field| {
            !matches!(
                field["type"].as_str(),
                Some("string" | "number" | "integer" | "boolean" | "object" | "array")
            )
        }) {
            return Err("schema");
        }
        let execute = tool
            .get(js_string!("execute"), ctx)
            .map_err(|_| "execute")?
            .as_callable()
            .ok_or("execute")?;
        let required = fields.keys().collect::<Vec<_>>();
        definitions.push(json!({"name":name,"description":description,"input":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}));
        tools.insert(name, execute);
    }
    Ok(json!({"tools":definitions}))
}
