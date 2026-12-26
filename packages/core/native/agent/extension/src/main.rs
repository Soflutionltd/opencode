//! One ES module per child. Only framed JSON on stdin/stdout crosses the boundary.
#![forbid(unsafe_code)]
mod editor;
mod hooks;
mod legacy;
mod program;
mod schema;
use boa_engine::{
    Context, JsNativeError, JsObject, JsValue, Module, NativeFunction, Source,
    builtins::promise::PromiseState,
    js_string,
    module::MapModuleLoader,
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
    Run(program::Run),
    Compile {
        scripts: Vec<String>,
    },
    Scan {
        code: String,
    },
    Open {
        source: String,
        legacy_id: Option<String>,
        #[serde(default)]
        modules: BTreeMap<String, String>,
    },
    Setup {
        options: Value,
    },
    Call {
        name: String,
        input: Value,
        context: Option<Value>,
    },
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
    // Boa 0.22 rejects a bare async arrow as the default export. Group only
    // standalone factories, before evaluation, leaving all other modules intact.
    let module = match Module::parse(
        Source::from_bytes(&source).with_path(std::path::Path::new("bundle/entry")),
        None,
        ctx,
    ) {
        Ok(module) => module,
        Err(_) => {
            let arrow = source
                .trim()
                .strip_prefix("export default ")
                .filter(|body| body.starts_with("async () =>") || body.starts_with("async()=>"))
                .ok_or("syntax")?;
            let body = arrow.strip_suffix(';').unwrap_or(arrow);
            let grouped = format!("export default ({body})");
            Module::parse(Source::from_bytes(&grouped), None, ctx).map_err(|_| "syntax")?
        }
    };
    let pending = module.load_link_evaluate(ctx);
    finish(pending.into(), ctx)?;
    let plugin = legacy::factory(&module, ctx)?;
    if plugin.is_callable() {
        return Ok(plugin);
    }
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

fn tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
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
    hooks: Option<JsArray>,
    active: bool,
    legacy: bool,
    parameters: BTreeMap<String, Value>,
}

impl Registry {
    fn setup(&mut self, plugin: &JsObject, options: Value, ctx: &mut Context) -> Reply<Value> {
        if self.active || !options.is_object() {
            return Err("setup");
        }
        if plugin.is_callable() {
            let definitions = legacy::setup(plugin, &mut self.tools, ctx)?;
            self.active = true;
            for tool in definitions["tools"].as_array().ok_or("schema")? {
                self.parameters.insert(
                    tool["name"].as_str().ok_or("name")?.to_owned(),
                    tool["input"].clone(),
                );
            }
            self.legacy = true;
            return Ok(definitions);
        }
        let editor = JsObject::with_null_proto();
        let entries = editor::install(&editor, ctx)?;
        let domain = JsObject::with_null_proto();
        self.hooks = Some(hooks::install(&domain, ctx)?);
        let transforms = hooks::transforms(&domain, ctx)?;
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
        hooks::materialize(transforms, editor, ctx)?;
        let list = editor::snapshot(entries, ctx)?;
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
            let name = string(&item, "id", ctx)?;
            if !tool_name(&name) {
                return Err("name");
            }
            let description = string(&item, "description", ctx)?;
            let raw = item.get(js_string!("input"), ctx).map_err(|_| "input")?;
            let input = if raw.is_null_or_undefined() {
                let empty = json!({"type":"object","properties":{},"required":[],"additionalProperties":false});
                self.parameters.insert(name.clone(), empty.clone());
                empty
            } else {
                raw.to_json(ctx).map_err(|_| "input")?.ok_or("input")?
            };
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

    fn call(&self, name: &str, input: Value, context: Value, ctx: &mut Context) -> Reply<Value> {
        let execute = self.tools.get(name).ok_or("unknown")?;
        if let Some(schema) = self.parameters.get(name) {
            schema::validate(schema, &input)?;
        } else if self.legacy {
            return Err("schema");
        }
        if let Some(slots) = &self.hooks {
            hooks::trigger(slots, &context, name, &input, None, ctx)?;
        }
        let execution = JsValue::from_json(&context, ctx).map_err(|_| "context")?;
        let args = JsValue::from_json(&input, ctx).map_err(|_| "input")?;
        let outcome = execute
            .call(&JsValue::undefined(), &[args, execution], ctx)
            .map_err(|_| "execute")?;
        let response = finish(outcome, ctx)?;
        if self.legacy
            && let Some(text) = response.as_string()
        {
            return Ok(json!({"content":text.to_std_string().map_err(|_|"output")?}));
        }
        let response = response.as_object().ok_or("output")?;
        let output = json!({"content":string(&response,"content",ctx)?});
        match &self.hooks {
            Some(slots) => {
                hooks::trigger(slots, &context, name, &input, Some(&output), ctx)?.ok_or("output")
            }
            None => Ok(output),
        }
    }
}

fn read(reader: &mut impl BufRead, limit: usize) -> Reply<Option<Request>> {
    let mut buffer = Vec::new();
    let size = reader
        .take((limit + 1) as u64)
        .read_until(b'\n', &mut buffer)
        .map_err(|_| "read")?;
    if size == 0 {
        return Ok(None);
    }
    if size > limit || buffer.last() != Some(&b'\n') {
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
    let (source, legacy_id, modules) = match read(&mut reader, program::LIMIT)? {
        Some(Request::Run(run)) => {
            drop(reader);
            return program::serve(run).map_err(|_| "write");
        }
        Some(Request::Compile { scripts }) => {
            return program::compile(scripts).map_err(|_| "write");
        }
        Some(Request::Scan { code }) => return program::scan(&code).map_err(|_| "write"),
        Some(Request::Open {
            source,
            legacy_id,
            modules,
        }) if source.len() < LIMIT => (source, legacy_id, modules),
        _ => return Err("open"),
    };
    let loader = Rc::new(MapModuleLoader::new());
    let mut ctx = Context::builder()
        .module_loader(loader.clone())
        .build()
        .map_err(|_| "context")?;
    ctx.runtime_limits_mut().set_loop_iteration_limit(1_000_000);
    ctx.runtime_limits_mut().set_recursion_limit(128);
    loader.insert("@opencode/plugin", legacy::api(&mut ctx));
    if modules.len() > 64 {
        return Err("modules");
    }
    for (name, body) in modules {
        if !matches!(std::path::Path::new(&name).file_name(), Some(file) if file == name.as_str())
            || !(name.ends_with(".js") || name.ends_with(".mjs"))
        {
            return Err("module");
        }
        let path = std::path::Path::new("bundle").join(name);
        let module = Module::parse(Source::from_bytes(&body).with_path(&path), None, &mut ctx)
            .map_err(|_| "module")?;
        loader.insert(path.to_str().ok_or("module")?, module);
    }
    let plugin = load(source, &mut ctx)?;
    let id = if plugin.is_callable() {
        legacy_id.ok_or("id")?
    } else {
        string(&plugin, "id", &mut ctx)?
    };
    if id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
        return Err("id");
    }
    send(json!({"id":id}))?;
    let mut registry = Registry::default();
    while let Some(request) = read(&mut reader, LIMIT)? {
        match request {
            Request::Open { .. }
            | Request::Run(_)
            | Request::Compile { .. }
            | Request::Scan { .. } => {
                return Err("open");
            }
            Request::Setup { options } => send(registry.setup(&plugin, options, &mut ctx)?)?,
            Request::Call {
                name,
                input,
                context,
            } => send(registry.call(
                &name,
                input,
                context.unwrap_or_else(|| json!({})),
                &mut ctx,
            )?)?,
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
