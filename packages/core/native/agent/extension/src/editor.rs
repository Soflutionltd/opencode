//! A transform can only edit this worker's own tools before publication.
use super::{
    Context, JsArray, JsNativeError, JsObject, JsValue, NativeFunction, Reply, js_string, method,
    tool_name,
};
use boa_engine::{JsResult, JsString, property::PropertyKey};

fn lookup(args: &[JsValue]) -> JsResult<JsString> {
    args.first()
        .and_then(JsValue::as_string)
        .ok_or_else(|| JsNativeError::typ().into())
}

fn draft(value: &JsValue, ctx: &mut Context) -> JsResult<JsObject> {
    let item = JsObject::with_null_proto();
    item.copy_data_properties::<PropertyKey>(value, vec![], ctx)?;
    let options = item.get(js_string!("options"), ctx)?;
    if options.is_object() {
        let copy = JsObject::with_null_proto();
        copy.copy_data_properties::<PropertyKey>(&options, vec![], ctx)?;
        item.set(js_string!("options"), copy, true, ctx)?;
    }
    Ok(item)
}

fn list(entries: &JsObject, ctx: &mut Context) -> JsResult<JsArray> {
    let items = JsArray::new(ctx)?;
    for key in entries.own_property_keys(ctx)? {
        let item = draft(&entries.get(key, ctx)?, ctx)?;
        items.push(item, ctx)?;
    }
    Ok(items)
}

fn tool_id(item: &JsObject, ctx: &mut Context) -> JsResult<JsString> {
    let raw = item
        .get(js_string!("name"), ctx)?
        .as_string()
        .ok_or_else(JsNativeError::typ)?;
    let mut name = raw.to_std_string().map_err(|_| JsNativeError::typ())?;
    if !tool_name(&name) {
        return Err(JsNativeError::typ().into());
    }
    if let Some(options) = item.get(js_string!("options"), ctx)?.as_object() {
        let namespace = options.get(js_string!("namespace"), ctx)?;
        if !namespace.is_undefined() {
            let prefix = namespace
                .as_string()
                .ok_or_else(JsNativeError::typ)?
                .to_std_string()
                .map_err(|_| JsNativeError::typ())?;
            if !prefix.split('.').all(tool_name) {
                return Err(JsNativeError::typ().into());
            }
            name = format!("{}_{name}", prefix.replace('.', "_"));
        }
    }
    if !tool_name(&name) {
        return Err(JsNativeError::typ().into());
    }
    Ok(js_string!(name.as_str()))
}

pub fn install(editor: &JsObject, ctx: &mut Context) -> Reply<JsObject> {
    let entries = JsObject::with_null_proto();
    method(
        ctx,
        editor,
        "add",
        NativeFunction::from_copy_closure_with_captures(
            |_, args, entries, ctx| {
                let value = args
                    .first()
                    .filter(|v| v.is_object())
                    .ok_or_else(JsNativeError::typ)?;
                let info = draft(value, ctx)?;
                let id = tool_id(&info, ctx)?;
                if entries.has_own_property(id.clone(), ctx)?
                    || entries.own_property_keys(ctx)?.len() >= 64
                {
                    return Err(JsNativeError::range()
                        .with_message("Duplicate or too many tools")
                        .into());
                }
                info.set(js_string!("id"), id.clone(), true, ctx)?;
                entries.set(id, info, true, ctx)?;
                Ok(JsValue::undefined())
            },
            entries.clone(),
        ),
    )?;
    method(
        ctx,
        editor,
        "list",
        NativeFunction::from_copy_closure_with_captures(
            |_, _, entries, ctx| Ok(list(entries, ctx)?.into()),
            entries.clone(),
        ),
    )?;
    method(
        ctx,
        editor,
        "get",
        NativeFunction::from_copy_closure_with_captures(
            |_, args, entries, ctx| {
                let value = entries.get(lookup(args)?, ctx)?;
                if value.is_undefined() {
                    return Ok(value);
                }
                Ok(draft(&value, ctx)?.into())
            },
            entries.clone(),
        ),
    )?;
    method(
        ctx,
        editor,
        "remove",
        NativeFunction::from_copy_closure_with_captures(
            |_, args, entries, ctx| {
                entries.delete_property_or_throw(lookup(args)?, ctx)?;
                Ok(JsValue::undefined())
            },
            entries.clone(),
        ),
    )?;
    method(
        ctx,
        editor,
        "update",
        NativeFunction::from_copy_closure_with_captures(
            |_, args, entries, ctx| {
                let id = lookup(args)?;
                let current = entries.get(id.clone(), ctx)?;
                if current.is_undefined() {
                    return Ok(current);
                }
                let update = args
                    .get(1)
                    .and_then(JsValue::as_callable)
                    .ok_or_else(JsNativeError::typ)?;
                let item = draft(&current, ctx)?;
                let name = item.get(js_string!("name"), ctx)?;
                let namespace = match item.get(js_string!("options"), ctx)?.as_object() {
                    Some(options) => options.get(js_string!("namespace"), ctx)?,
                    None => JsValue::undefined(),
                };
                let returned = update.call(&JsValue::undefined(), &[item.clone().into()], ctx)?;
                if returned.as_promise().is_some() {
                    return Err(JsNativeError::typ().into());
                }
                let saved = draft(&item.into(), ctx)?;
                saved.set(js_string!("name"), name, true, ctx)?;
                saved.set(js_string!("id"), id.clone(), true, ctx)?;
                if let Some(options) = saved.get(js_string!("options"), ctx)?.as_object() {
                    options.set(js_string!("namespace"), namespace, true, ctx)?;
                } else if !namespace.is_undefined() {
                    let options = JsObject::with_null_proto();
                    options.set(js_string!("namespace"), namespace, true, ctx)?;
                    saved.set(js_string!("options"), options, true, ctx)?;
                }
                entries.set(id, saved, true, ctx)?;
                Ok(JsValue::undefined())
            },
            entries.clone(),
        ),
    )?;
    Ok(entries)
}

pub fn snapshot(entries: JsObject, ctx: &mut Context) -> Reply<JsArray> {
    if !entries
        .set_integrity_level(boa_engine::object::IntegrityLevel::Frozen, ctx)
        .map_err(|_| "tools")?
    {
        return Err("tools");
    }
    list(&entries, ctx).map_err(|_| "tools")
}
