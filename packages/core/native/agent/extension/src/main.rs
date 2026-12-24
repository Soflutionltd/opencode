//! One ES module per child. Only framed JSON on stdin/stdout crosses the boundary.
#![forbid(unsafe_code)]
use boa_engine::{
    Context, JsNativeError, JsObject, JsValue, Module, NativeFunction, Source,
    builtins::promise::PromiseState,
    js_string,
    module::IdleModuleLoader,
    object::{FunctionObjectBuilder, builtins::JsArray},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, BufRead, Read, Write},
    rc::Rc,
};

const LIMIT: usize = 1024 * 1024;
type Reply<T> = Result<T, &'static str>;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Open { source: String },
    Setup { options: Value },
    Call { name: String, input: Value },
    Close,
}

fn finish(value: JsValue, ctx: &mut Context) -> Reply<JsValue> {
    ctx.run_jobs().map_err(|_| "job")?;
    let Some(promise) = value.as_promise() else {
        return Ok(value);
    };
    match promise.state() {
        PromiseState::Fulfilled(value) => Ok(value),
        PromiseState::Rejected(_) => Err("rejected"),
        PromiseState::Pending => Err("unresolved"),
    }
}

fn string(object: &JsObject, key: &str, ctx: &mut Context) -> Reply<String> {
    object
        .get(js_string!(key), ctx)
        .ok()
        .and_then(|v| v.as_string())
        .and_then(|s| s.to_std_string().ok())
        .ok_or("string")
}

fn load(source: String, ctx: &mut Context) -> Reply<JsObject> {
    let module = Module::parse(Source::from_bytes(&source), None, ctx).map_err(|_| "syntax")?;
    let pending = module.load_link_evaluate(ctx);
    finish(pending.into(), ctx)?;
    let plugin = module
        .get_value(js_string!("default"), ctx)
        .map_err(|_| "module")?
        .as_object()
        .ok_or("default")?;
    if plugin
        .get(js_string!("setup"), ctx)
        .map_err(|_| "setup")?
        .as_callable()
        .is_none()
    {
        return Err("setup");
    }
    Ok(plugin)
}

fn method(ctx: &mut Context, object: &JsObject, name: &str, callback: NativeFunction) -> Reply<()> {
    let function = FunctionObjectBuilder::new(ctx.realm(), callback).build();
    object
        .set(js_string!(name), function, true, ctx)
        .map_err(|_| "method")?;
    Ok(())
}

#[derive(Default)]
struct Registry {
    tools: BTreeMap<String, JsObject>,
    cleanup: Option<JsObject>,
    active: bool,
}

impl Registry {
    fn setup(&mut self, plugin: &JsObject, options: Value, ctx: &mut Context) -> Reply<Value> {
        if self.active || !options.is_object() {
            return Err("setup");
        }
        let list = JsArray::new(ctx).map_err(|_| "tools")?;
        let editor = JsObject::with_null_proto();
        method(
            ctx,
            &editor,
            "add",
            NativeFunction::from_copy_closure_with_captures(
                |_, args, entries, ctx| {
                    if entries.length(ctx)? >= 64 {
                        return Err(JsNativeError::range().with_message("Tool limit").into());
                    }
                    let Some(info) = args.first().and_then(JsValue::as_object) else {
                        return Err(JsNativeError::typ().into());
                    };
                    entries.push(info, ctx)?;
                    Ok(JsValue::undefined())
                },
                list.clone(),
            ),
        )?;
        let domain = JsObject::with_null_proto();
        method(
            ctx,
            &domain,
            "transform",
            NativeFunction::from_copy_closure_with_captures(
                |_, args, editor, ctx| {
                    let callback = args
                        .first()
                        .and_then(JsValue::as_callable)
                        .ok_or_else(JsNativeError::typ)?;
                    callback.call(&JsValue::undefined(), &[editor.clone().into()], ctx)
                },
                editor,
            ),
        )?;
        let host = JsObject::with_null_proto();
        host.set(js_string!("tool"), domain, true, ctx)
            .map_err(|_| "tool")?;
        let settings = JsValue::from_json(&options, ctx).map_err(|_| "options")?;
        host.set(js_string!("options"), settings, true, ctx)
            .map_err(|_| "options")?;
        let setup = plugin
            .get(js_string!("setup"), ctx)
            .map_err(|_| "setup")?
            .as_callable()
            .ok_or("setup")?;
        let outcome = setup
            .call(&plugin.clone().into(), &[host.into()], ctx)
            .map_err(|_| "setup")?;
        let cleanup = finish(outcome, ctx)?;
        if !cleanup.is_undefined() {
            self.cleanup = Some(cleanup.as_callable().ok_or("cleanup")?);
        }
        let mut definitions = Vec::new();
        let count = list.length(ctx).map_err(|_| "tools")?;
        if count == 0 || count > 64 {
            return Err("tools");
        }
        for index in 0..count {
            let item = list
                .get(index, ctx)
                .map_err(|_| "tool")?
                .as_object()
                .ok_or("tool")?;
            let name = string(&item, "name", ctx)?;
            if name.is_empty()
                || name.len() > 64
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
            {
                return Err("name");
            }
            let description = string(&item, "description", ctx)?;
            let input = item
                .get(js_string!("input"), ctx)
                .map_err(|_| "input")?
                .to_json(ctx)
                .map_err(|_| "input")?
                .ok_or("input")?;
            if !input.is_object() || input["type"] != "object" || description.len() > 8192 {
                return Err("schema");
            }
            let execute = item
                .get(js_string!("execute"), ctx)
                .map_err(|_| "execute")?
                .as_callable()
                .ok_or("execute")?;
            if self.tools.insert(name.clone(), execute).is_some() {
                return Err("duplicate");
            }
            definitions.push(json!({"name":name,"description":description,"input":input}));
        }
        self.active = true;
        Ok(json!({"tools":definitions}))
    }

    fn call(&self, name: &str, input: Value, ctx: &mut Context) -> Reply<Value> {
        let execute = self.tools.get(name).ok_or("unknown")?;
        let args = JsValue::from_json(&input, ctx).map_err(|_| "input")?;
        let outcome = execute
            .call(&JsValue::undefined(), &[args], ctx)
            .map_err(|_| "execute")?;
        let response = finish(outcome, ctx)?.as_object().ok_or("output")?;
        Ok(json!({"content":string(&response,"content",ctx)?}))
    }
}

fn read(reader: &mut impl BufRead) -> Reply<Option<Request>> {
    let mut buffer = Vec::new();
    let size = reader
        .take((LIMIT + 1) as u64)
        .read_until(b'\n', &mut buffer)
        .map_err(|_| "read")?;
    if size == 0 {
        return Ok(None);
    }
    if size > LIMIT || buffer.last() != Some(&b'\n') {
        return Err("size");
    }
    serde_json::from_slice(&buffer)
        .map(Some)
        .map_err(|_| "request")
}
fn send(value: Value) -> Reply<()> {
    let bytes = serde_json::to_vec(&value).map_err(|_| "output")?;
    if bytes.len() >= LIMIT {
        return Err("size");
    }
    let mut output = io::stdout().lock();
    output
        .write_all(&bytes)
        .and_then(|()| output.write_all(b"\n"))
        .and_then(|()| output.flush())
        .map_err(|_| "write")
}
fn serve() -> Reply<()> {
    use rustix::process::{Resource, Rlimit, setrlimit};
    setrlimit(
        Resource::Core,
        Rlimit {
            current: Some(0),
            maximum: Some(0),
        },
    )
    .map_err(|_| "limits")?;
    let mut reader = io::stdin().lock();
    let Some(Request::Open { source }) = read(&mut reader)? else {
        return Err("open");
    };
    let mut ctx = Context::builder()
        .module_loader(Rc::new(IdleModuleLoader))
        .build()
        .map_err(|_| "context")?;
    ctx.runtime_limits_mut().set_loop_iteration_limit(1_000_000);
    ctx.runtime_limits_mut().set_recursion_limit(128);
    let plugin = load(source, &mut ctx)?;
    let id = string(&plugin, "id", &mut ctx)?;
    if id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
        return Err("id");
    }
    send(json!({"id":id}))?;
    let mut registry = Registry::default();
    while let Some(request) = read(&mut reader)? {
        match request {
            Request::Open { .. } => return Err("open"),
            Request::Setup { options } => send(registry.setup(&plugin, options, &mut ctx)?)?,
            Request::Call { name, input } => send(registry.call(&name, input, &mut ctx)?)?,
            Request::Close => {
                if let Some(cleanup) = registry.cleanup.take() {
                    let outcome = cleanup
                        .call(&JsValue::undefined(), &[], &mut ctx)
                        .map_err(|_| "cleanup")?;
                    finish(outcome, &mut ctx)?;
                }
                send(json!({"closed":true}))?;
                break;
            }
        }
    }
    Ok(())
}
fn main() -> std::process::ExitCode {
    match serve() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(code) => {
            let _ = send(json!({"error":code}));
            std::process::ExitCode::FAILURE
        }
    }
}
