//! Hooks are scoped to this worker's own tools. The host has already approved the call.
use super::{
    Context, JsArray, JsNativeError, JsObject, JsValue, NativeFunction, Reply, finish, js_string,
    method, string,
};
use boa_engine::{
    JsResult,
    object::{FunctionObjectBuilder, builtins::JsPromise},
};
use serde_json::{Value, json};

pub fn install(domain: &JsObject, ctx: &mut Context) -> Reply<JsArray> {
    let slots = JsArray::new(ctx).map_err(|_| "hooks")?;
    method(
        ctx,
        domain,
        "hook",
        NativeFunction::from_copy_closure_with_captures(
            |_, args, entries, ctx| {
                let name = args
                    .first()
                    .and_then(JsValue::as_string)
                    .ok_or_else(JsNativeError::typ)?;
                if !(name == js_string!("execute.before") || name == js_string!("execute.after"))
                    || entries.length(ctx)? >= 64
                {
                    return Err(JsNativeError::typ()
                        .with_message("Unsupported tool hook")
                        .into());
                }
                let callback = args
                    .get(1)
                    .and_then(JsValue::as_callable)
                    .ok_or_else(JsNativeError::typ)?;
                let slot = JsObject::with_null_proto();
                slot.set(js_string!("name"), name, true, ctx)?;
                slot.set(js_string!("callback"), callback, true, ctx)?;
                entries.push(slot.clone(), ctx)?;
                registration(slot, ctx)
            },
            slots.clone(),
        ),
    )?;
    Ok(slots)
}

fn registration(slot: JsObject, ctx: &mut Context) -> JsResult<JsValue> {
    let registration = JsObject::with_null_proto();
    let dispose = FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_copy_closure_with_captures(
            |_, _, entry, ctx| {
                entry.set(js_string!("callback"), JsValue::undefined(), true, ctx)?;
                Ok(JsPromise::resolve(JsValue::undefined(), ctx)?.into())
            },
            slot,
        ),
    )
    .build();
    registration.set(js_string!("dispose"), dispose, true, ctx)?;
    Ok(JsPromise::resolve(registration, ctx)?.into())
}

// Materialize the tool list only once, after setup can dispose unused registrations.
// Later calls cannot replace a definition already offered for approval.
pub fn transforms(domain: &JsObject, ctx: &mut Context) -> Reply<JsArray> {
    let entries = JsArray::new(ctx).map_err(|_| "transforms")?;
    method(
        ctx,
        domain,
        "transform",
        NativeFunction::from_copy_closure_with_captures(
            |_, args, slots, ctx| {
                if slots.length(ctx)? >= 64 || !slots.is_extensible(ctx)? {
                    return Err(JsNativeError::typ()
                        .with_message("Tool registrations closed")
                        .into());
                }
                let callback = args
                    .first()
                    .and_then(JsValue::as_callable)
                    .ok_or_else(JsNativeError::typ)?;
                let slot = JsObject::with_null_proto();
                slot.set(js_string!("callback"), callback, true, ctx)?;
                slots.push(slot.clone(), ctx)?;
                registration(slot, ctx)
            },
            entries.clone(),
        ),
    )?;
    Ok(entries)
}

pub fn materialize(entries: JsArray, editor: JsObject, ctx: &mut Context) -> Reply<()> {
    if !entries
        .set_integrity_level(boa_engine::object::IntegrityLevel::Frozen, ctx)
        .map_err(|_| "transforms")?
    {
        return Err("transforms");
    }
    let input = JsValue::from(editor);
    for index in 0..entries.length(ctx).map_err(|_| "transforms")? {
        let slot = entries
            .get(index, ctx)
            .map_err(|_| "transform")?
            .as_object()
            .ok_or("transform")?;
        if let Some(callback) = slot
            .get(js_string!("callback"), ctx)
            .map_err(|_| "transform")?
            .as_callable()
        {
            let pending = callback
                .call(&JsValue::undefined(), std::slice::from_ref(&input), ctx)
                .map_err(|_| "transform")?;
            finish(pending, ctx)?;
        }
    }
    Ok(())
}

pub fn trigger(
    slots: &JsArray,
    context: &Value,
    name: &str,
    input: &Value,
    output: Option<&Value>,
    ctx: &mut Context,
) -> Reply<Option<Value>> {
    let phase = if output.is_none() {
        "execute.before"
    } else {
        "execute.after"
    };
    let mut event = context.clone();
    if !event.is_object() {
        return Err("context");
    }
    event["tool"] = json!(name);
    event["codemode"] = json!(false);
    event["input"] = input.clone();
    if let Some(response) = output {
        event["status"] = json!("completed");
        event["result"] = response.clone();
    }
    let count = slots.length(ctx).map_err(|_| "hooks")?;
    for index in 0..count {
        let slot = slots
            .get(index, ctx)
            .map_err(|_| "hook")?
            .as_object()
            .ok_or("hook")?;
        if string(&slot, "name", ctx)? != phase {
            continue;
        }
        let Some(callback) = slot
            .get(js_string!("callback"), ctx)
            .map_err(|_| "hook")?
            .as_callable()
        else {
            continue;
        };
        let object = JsValue::from_json(&event, ctx).map_err(|_| "event")?;
        let pending = callback
            .call(&JsValue::undefined(), std::slice::from_ref(&object), ctx)
            .map_err(|_| "hook")?;
        finish(pending, ctx)?;
        let edited = object.to_json(ctx).map_err(|_| "event")?.ok_or("event")?;
        if edited["tool"] != name || edited.get("input") != Some(input) {
            return Err("unapproved change");
        }
        if output.is_some() {
            if edited["status"] != "completed" || !edited["result"]["content"].is_string() {
                return Err("output");
            }
            event["result"] = json!({"content":edited["result"]["content"]});
        }
    }
    Ok(event.get("result").cloned())
}
