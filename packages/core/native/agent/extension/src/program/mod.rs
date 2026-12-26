//! Runs one program of the model. It has no access to the machine: its tools, its requests and its
//! searches are messages to the host, which decides what each may do.
mod blocks;
mod scan;
mod strip;

use boa_engine::{
    Context, JsArgs, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction, Source,
    builtins::promise::{OperationType, PromiseState},
    context::HostHooks,
    js_string,
    object::{FunctionObjectBuilder, builtins::JsPromise},
    realm::Realm,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    cell::RefCell,
    collections::VecDeque,
    io::{self, BufRead, Read, Write},
    path::Path,
    rc::Rc,
};

/// The longest message in either direction.
pub const LIMIT: usize = 64 * 1024 * 1024;
const PRELUDE: &str = include_str!("prelude.js");
/// Marks the program's own places in a trace.
const PLACE: &str = "<program>:";
const FRAMES: usize = 10;
const NEVER: &str = "The program is waiting on a promise that can never settle: nothing else is running, so nothing can resolve it. There are no timers or sleep, so don't wait or poll inside a program.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    code: String,
    /// The tools by name, as nested objects. An empty object is a tool.
    tools: Value,
    /// Other globals, such as `sessionID`.
    #[serde(default)]
    globals: Map<String, Value>,
}

thread_local! {
    /// Answers read while looking for another one.
    static EARLY: RefCell<VecDeque<Value>> = const { RefCell::new(VecDeque::new()) };
    static DONE: RefCell<Option<Value>> = const { RefCell::new(None) };
}

#[derive(Default)]
struct Hooks {
    /// Promises that failed with nobody listening.
    lost: RefCell<Vec<JsPromise>>,
}

impl HostHooks for Hooks {
    fn promise_rejection_tracker(
        &self,
        promise: &JsObject<boa_engine::builtins::promise::Promise>,
        operation: OperationType,
        _: &mut Context,
    ) {
        let promise = JsPromise::from(promise.clone());
        let mut lost = self.lost.borrow_mut();
        match operation {
            OperationType::Reject => lost.push(promise),
            OperationType::Handle => lost.retain(|own| **own != *promise),
        }
    }
    fn ensure_can_compile_strings(
        &self,
        _: Realm,
        _: &[JsString],
        _: &JsString,
        _: bool,
        _: &mut Context,
    ) -> JsResult<()> {
        Err(JsNativeError::typ()
            .with_message("The Function constructor is not supported; write the function inline.")
            .into())
    }
}

fn wrong(message: &str) -> JsNativeError {
    JsNativeError::typ().with_message(message.to_owned())
}

fn text(args: &[JsValue], at: usize, ctx: &mut Context) -> JsResult<String> {
    Ok(args
        .get_or_undefined(at)
        .to_string(ctx)?
        .to_std_string_lossy())
}

fn given(value: String) -> JsValue {
    JsString::from(value).into()
}

fn send(value: &Value) -> io::Result<()> {
    let mut output = io::stdout().lock();
    serde_json::to_writer(&mut output, value)?;
    output.write_all(b"\n")?;
    output.flush()
}

fn receive() -> io::Result<Value> {
    let mut line = Vec::new();
    io::stdin()
        .lock()
        .take(LIMIT as u64)
        .read_until(b'\n', &mut line)?;
    if line.last() != Some(&b'\n') {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(serde_json::from_slice(&line)?)
}

mod base64 {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    pub fn encode(bytes: &[u8]) -> String {
        let mut made = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for part in bytes.chunks(3) {
            let at = |index: usize| u32::from(part.get(index).copied().unwrap_or(0));
            let value = at(0) << 16 | at(1) << 8 | at(2);
            for index in 0..4 {
                let letter = LETTERS[(value >> (18 - index * 6) & 63) as usize];
                made.push(if index <= part.len() {
                    letter as char
                } else {
                    '='
                });
            }
        }
        made
    }
    pub fn decode(text: &str) -> Option<Vec<u8>> {
        let mut made = Vec::with_capacity(text.len() / 4 * 3);
        for part in text.trim_end_matches('=').as_bytes().chunks(4) {
            let mut value = 0;
            for index in 0..4 {
                let own = match part.get(index) {
                    Some(letter) => LETTERS.iter().position(|item| item == letter)? as u32,
                    None => 0,
                };
                value = value << 6 | own;
            }
            let bytes = value.to_be_bytes();
            made.extend(bytes.get(1..part.len())?);
        }
        Some(made)
    }
}

fn parts(url: &url::Url) -> String {
    let port = url.port().map_or_else(String::new, |port| port.to_string());
    let host = url.host_str().unwrap_or("");
    let search = url.query().filter(|own| !own.is_empty());
    let hash = url.fragment().filter(|own| !own.is_empty());
    json!({
        "href": url.as_str(),
        "origin": url.origin().ascii_serialization(),
        "protocol": format!("{}:", url.scheme()),
        "username": url.username(),
        "password": url.password().unwrap_or(""),
        "host": if port.is_empty() { host.to_owned() } else { format!("{host}:{port}") },
        "hostname": host,
        "port": port,
        "pathname": url.path(),
        "search": search.map_or_else(String::new, |own| format!("?{own}")),
        "hash": hash.map_or_else(String::new, |own| format!("#{own}")),
    })
    .to_string()
}

/// The address with one part replaced. One that cannot be is left as it was.
fn change(url: &mut url::Url, field: &str, value: &str) -> Option<()> {
    let mark =
        |mark: char| Some(value.strip_prefix(mark).unwrap_or(value)).filter(|own| !own.is_empty());
    match field {
        "protocol" => url.set_scheme(value.trim_end_matches(':')).ok(),
        "username" => url.set_username(value).ok(),
        "password" => url.set_password(Some(value)).ok(),
        "port" if value.is_empty() => url.set_port(None).ok(),
        "port" => url.set_port(Some(value.parse().ok()?)).ok(),
        "pathname" => {
            url.set_path(value);
            Some(())
        }
        "search" => {
            url.set_query(mark('?'));
            Some(())
        }
        "hash" => {
            url.set_fragment(mark('#'));
            Some(())
        }
        "hostname" => url.set_host(Some(value)).ok(),
        "host" => {
            let (host, port) = match value.rsplit_once(':') {
                Some((host, port)) if !port.contains(']') => (host, port.parse().ok()),
                _ => (value, None),
            };
            url.set_host(Some(host)).ok()?;
            url.set_port(port).ok()
        }
        _ => None,
    }
}

/// Where the program is now, in the form of an error's `stack`.
fn trace(ctx: &Context) -> String {
    ctx.stack_trace()
        .map(|frame| frame.position())
        .map(|own| {
            let at = own.position.map_or_else(
                || "?:?".to_owned(),
                |at| format!("{}:{}", at.line_number(), at.column_number()),
            );
            let name = own.function_name.to_std_string_lossy();
            format!("\n    at {name} ({}:{at})", own.path)
        })
        .collect()
}

type Native = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

fn natives() -> [(JsString, Native); 11] {
    [
        (js_string!("encode"), |_, args, ctx| {
            Ok(given(base64::encode(text(args, 0, ctx)?.as_bytes())))
        }),
        (js_string!("decode"), |_, args, ctx| {
            let bytes =
                base64::decode(&text(args, 0, ctx)?).ok_or_else(|| wrong("Invalid bytes"))?;
            let strict = args.get_or_undefined(1).to_boolean();
            Ok(match String::from_utf8(bytes) {
                Ok(own) => given(own),
                Err(_) if strict => JsValue::undefined(),
                Err(own) => given(String::from_utf8_lossy(own.as_bytes()).into_owned()),
            })
        }),
        (js_string!("unescape"), |_, args, ctx| {
            let own = text(args, 0, ctx)?;
            let read = percent_encoding::percent_decode_str(&own).decode_utf8_lossy();
            Ok(given(read.into_owned()))
        }),
        (js_string!("url"), |_, args, ctx| {
            let href = text(args, 0, ctx)?;
            let base = args.get_or_undefined(1);
            let found = if base.is_undefined() {
                url::Url::parse(&href).ok()
            } else {
                let base = text(args, 1, ctx)?;
                url::Url::parse(&base)
                    .ok()
                    .and_then(|base| base.join(&href).ok())
            };
            Ok(found.map_or_else(JsValue::undefined, |own| given(parts(&own))))
        }),
        (js_string!("change"), |_, args, ctx| {
            let href = text(args, 0, ctx)?;
            let field = text(args, 1, ctx)?;
            let value = text(args, 2, ctx)?;
            let made = url::Url::parse(&href).ok().and_then(|mut own| {
                change(&mut own, &field, &value)?;
                Some(parts(&own))
            });
            Ok(made.map_or_else(JsValue::undefined, given))
        }),
        (js_string!("random"), |_, args, ctx| {
            let size = args.get_or_undefined(0).to_length(ctx)?;
            if size > 65536 {
                return Err(wrong("Too many random bytes at once").into());
            }
            let mut bytes = Vec::new();
            std::fs::File::open("/dev/urandom")
                .and_then(|file| file.take(size).read_to_end(&mut bytes))
                .map_err(|_| wrong("Random bytes are unavailable"))?;
            Ok(given(base64::encode(&bytes)))
        }),
        (js_string!("shift"), |_, args, ctx| {
            let time = args.get_or_undefined(0).to_number(ctx)?;
            let name = text(args, 1, ctx)?;
            let shift = jiff::Timestamp::from_millisecond(time as i64)
                .ok()
                .and_then(|time| Some(jiff::tz::TimeZone::get(&name).ok()?.to_offset(time)));
            Ok(shift.map_or_else(JsValue::undefined, |own| JsValue::from(own.seconds() / 60)))
        }),
        (js_string!("trace"), |_, _, ctx| Ok(given(trace(ctx)))),
        (js_string!("send"), |_, args, ctx| {
            let message =
                serde_json::from_str(&text(args, 0, ctx)?).map_err(|_| wrong("Invalid message"))?;
            send(&message).map_err(|_| wrong("The host is gone"))?;
            Ok(JsValue::undefined())
        }),
        (js_string!("answer"), |_, args, ctx| {
            let id = args.get_or_undefined(0).to_length(ctx)?;
            loop {
                let answer = receive().map_err(|_| wrong("The host is gone"))?;
                if answer["id"] == id {
                    return Ok(given(answer.to_string()));
                }
                EARLY.with_borrow_mut(|early| early.push_back(answer));
            }
        }),
        (js_string!("finish"), |_, args, ctx| {
            let done =
                serde_json::from_str(&text(args, 0, ctx)?).map_err(|_| wrong("Invalid result"))?;
            DONE.set(Some(done));
            Ok(JsValue::undefined())
        }),
    ]
}

/// The failure as it is told, with the places of the program it went through.
fn told(own: &Value, program: Option<&strip::Program>) -> Value {
    let label = |own: &str| {
        let own = own.trim().trim_start_matches("at ").trim_end_matches('(');
        own.trim().to_owned()
    };
    let mut message = own["header"].as_str().unwrap_or("").to_owned();
    // The engine's words for a name that was never declared.
    if let Some(name) = message
        .strip_prefix("ReferenceError: cannot assign to uninitialized global property `")
        .and_then(|own| own.strip_suffix('`'))
    {
        message = format!("ReferenceError: {name} is not defined");
    }
    let mut at = Vec::new();
    for line in own["stack"].as_str().unwrap_or("").lines() {
        let Some((name, place)) = line.split_once(PLACE) else {
            continue;
        };
        let mut numbers = place.trim_end_matches(')').split(':');
        let mut next = || numbers.next().and_then(|own| own.parse::<u32>().ok());
        let (Some(line), Some(column)) = (next(), next()) else {
            continue;
        };
        // The first line is the wrapper's.
        let line = line.saturating_sub(1).max(1);
        if at.is_empty()
            && let Some((clear, (line, column))) =
                program.and_then(|own| own.clarify(&message, line, column))
        {
            message = clear;
            at.push((label(name), line, column));
            continue;
        }
        let (line, column) = program.map_or((line, column), |own| own.place(line, column));
        at.push((label(name), line, column));
    }
    for (name, line, column) in at.iter().take(FRAMES) {
        message.push_str(&match name.as_str() {
            "" | "<main>" => format!("\n    at {PLACE}{line}:{column}"),
            name => format!("\n    at {name} ({PLACE}{line}:{column})"),
        });
    }
    let mut made = json!({ "kind": own["kind"], "message": message });
    if let Some((_, line, column)) = at.first() {
        made["location"] = json!({ "line": line, "column": column });
    }
    if let Some(list) = own.get("suggestions") {
        made["suggestions"] = list.clone();
    }
    made
}

/// A program that cannot start, with the lines around the reason.
fn unreadable(code: &str, own: &strip::Failure) -> Value {
    let (line, column) = strip::place(code, own.at);
    let mut message = format!(
        "SyntaxError: {}\n    at {PLACE}{line}:{column}",
        own.message
    );
    if own.kind == "ParseError" {
        message.push('\n');
        let width = (line + 1).to_string().len();
        let first = line.saturating_sub(2).max(1);
        for (at, text) in code
            .lines()
            .enumerate()
            .skip(first as usize - 1)
            .take((line + 2 - first) as usize)
        {
            let number = at as u32 + 1;
            let mark = if number == line { '>' } else { ' ' };
            message.push_str(&format!("\n{mark} {number:width$} | {text}"));
            if number == line {
                let empty = " ".repeat(column as usize - 1);
                message.push_str(&format!("\n  {:width$} | {empty}^", ""));
            }
        }
    }
    json!({
        "kind": own.kind,
        "message": message,
        "location": { "line": line, "column": column },
    })
}

struct Runner {
    ctx: Context,
    hooks: Rc<Hooks>,
    api: JsObject,
}

impl Runner {
    fn new() -> JsResult<Self> {
        let hooks = Rc::new(Hooks::default());
        let mut ctx = Context::builder().host_hooks(hooks.clone()).build()?;
        // Calls of the program do not use this thread's stack, those through built-ins do.
        ctx.runtime_limits_mut().set_recursion_limit(5_000);
        ctx.runtime_limits_mut().set_stack_size_limit(1024 * 1024);
        let native = JsObject::with_null_proto();
        for (name, own) in natives() {
            let made =
                FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(own)).build();
            native.set(name, made, true, &mut ctx)?;
        }
        native.set(js_string!("load"), js_string!(strip::LOAD), true, &mut ctx)?;
        let source = Source::from_bytes(PRELUDE).with_path(Path::new("<host>"));
        let prelude = ctx.eval(source)?;
        let api = prelude
            .as_callable()
            .ok_or_else(|| wrong("Invalid prelude"))?
            .call(&JsValue::undefined(), &[native.into()], &mut ctx)?
            .as_object()
            .ok_or_else(|| wrong("Invalid prelude"))?;
        Ok(Self { ctx, hooks, api })
    }

    fn call(&mut self, name: &str, args: &[JsValue]) -> JsResult<JsValue> {
        self.api
            .get(JsString::from(name), &mut self.ctx)?
            .as_callable()
            .ok_or_else(|| wrong("Invalid prelude"))?
            .call(&JsValue::undefined(), args, &mut self.ctx)
    }

    fn json(&mut self, name: &str, args: &[JsValue]) -> JsResult<Value> {
        let text = self.call(name, args)?.to_string(&mut self.ctx)?;
        serde_json::from_str(&text.to_std_string_lossy())
            .map_err(|_| wrong("Invalid prelude").into())
    }

    /// Runs the program up to its end and gives its result.
    fn finish(&mut self, run: &Run, program: &strip::Program) -> JsResult<Value> {
        let tools = JsValue::from_json(&run.tools, &mut self.ctx)?;
        let globals = JsValue::from_json(&Value::from(run.globals.clone()), &mut self.ctx)?;
        self.call("install", &[tools, globals])?;
        let source = format!("(async () => {{ \"use strict\";\n{}\n}})", program.code);
        let source = Source::from_bytes(&source).with_path(Path::new("<program>"));
        let function = self.ctx.eval(source)?;
        self.call("run", &[function])?;
        loop {
            self.ctx.run_jobs()?;
            if let Some(done) = DONE.take() {
                return Ok(done);
            }
            if self.call("waits", &[])?.to_length(&mut self.ctx)? == 0 {
                return Ok(json!({ "error": {
                    "kind": "ExecutionFailure",
                    "header": format!("Error: {NEVER}"),
                } }));
            }
            let early = EARLY.with_borrow_mut(VecDeque::pop_front);
            let answer = match early {
                Some(answer) => answer,
                None => receive().map_err(|_| wrong("The host is gone"))?,
            };
            self.call("settle", &[given(answer.to_string())])?;
        }
    }

    fn warnings(&mut self, program: &strip::Program) -> JsResult<Vec<Value>> {
        let lost = self.hooks.lost.take();
        let mut made = Vec::new();
        for promise in lost {
            let PromiseState::Rejected(reason) = promise.state() else {
                continue;
            };
            let mut own = self.json("explain", &[reason])?;
            let header = own["header"].as_str().unwrap_or("");
            own["header"] =
                format!("Unhandled rejection from an un-awaited promise: {header}").into();
            made.push(told(&own, Some(program)));
        }
        Ok(made)
    }
}

fn outcome(mut run: Run) -> Value {
    if run.code.trim().is_empty() {
        return json!({ "error": { "kind": "ParseError", "message": "Code cannot be empty." } });
    }
    let blocks = match blocks::parse(&run.code) {
        Ok(blocks) => blocks,
        Err((line, reason)) => {
            return json!({ "error": {
                "kind": "ParseError",
                "message": format!("SyntaxError: {reason}\n    at {PLACE}{line}:1"),
                "location": { "line": line, "column": 1 },
            } });
        }
    };
    let program = match strip::prepare(&blocks.code) {
        Ok(program) => program,
        Err(mut own) => {
            if own.kind == "ParseError" {
                own.message = blocks.explain(&own.message);
            }
            return json!({ "error": unreadable(&run.code, &own) });
        }
    };
    if !blocks.inputs.is_empty() {
        run.globals.insert("inputs".into(), blocks.inputs.into());
    }
    let mut runner = match Runner::new() {
        Ok(runner) => runner,
        Err(own) => {
            return json!({ "error": { "kind": "ExecutionFailure", "message": own.to_string() } });
        }
    };
    let mut done = match runner.finish(&run, &program) {
        Ok(done) => done,
        Err(own) => {
            let shown = own.to_string();
            let known = own
                .into_opaque(&mut runner.ctx)
                .and_then(|value| runner.json("explain", &[value]));
            // The engine's own limits cannot be told by the program.
            let error = known.unwrap_or_else(|_| {
                let mut lines = shown.splitn(2, '\n');
                let mut reason = lines.next().unwrap_or("");
                if reason.contains("recursive calls") || reason.contains("stack size") {
                    reason = "Maximum call stack size exceeded";
                }
                json!({
                    "kind": "ExecutionFailure",
                    "header": format!("RangeError: {reason}"),
                    "stack": lines.next().unwrap_or(""),
                })
            });
            json!({ "error": error })
        }
    };
    if let Some(own) = done.get("error") {
        done = json!({ "error": told(own, Some(&program)) });
    }
    if let Ok(logs) = runner.json("logs", &[])
        && logs.as_array().is_some_and(|own| !own.is_empty())
    {
        done["logs"] = logs;
    }
    if let Ok(warnings) = runner.warnings(&program)
        && !warnings.is_empty()
    {
        done["warnings"] = warnings.into();
    }
    done
}

/// Tells which of these can be read as scripts. None of them runs.
/// Tells which tools a program names, or why it cannot be known.
pub fn scan(code: &str) -> io::Result<()> {
    let refused = |error: Value| json!({ "error": error["message"] });
    if code.trim().is_empty() {
        return send(&json!({ "error": "Code cannot be empty." }));
    }
    let blocks = match blocks::parse(code) {
        Ok(blocks) => blocks,
        Err((line, reason)) => {
            let message = format!("SyntaxError: {reason}\n    at {PLACE}{line}:1");
            return send(&json!({ "error": message }));
        }
    };
    if let Err(mut own) = strip::prepare(&blocks.code) {
        own.message = blocks.explain(&own.message);
        return send(&refused(unreadable(code, &own)));
    }
    send(&match scan::scan(&blocks.code) {
        Ok(found) => json!({ "tools": found.tools, "fetch": found.fetch }),
        Err(own) => json!({ "error": own.message }),
    })
}

pub fn compile(scripts: Vec<String>) -> io::Result<()> {
    let read = move || {
        let mut ctx = Context::default();
        let own = scripts.iter().map(|own| {
            let source = Source::from_bytes(own.as_bytes());
            boa_engine::Script::parse(source, None, &mut ctx).is_ok()
        });
        own.collect::<Vec<_>>()
    };
    let read = std::thread::Builder::new()
        .stack_size(1024 * 1024 * 1024)
        .spawn(read)?
        .join()
        .unwrap_or_default();
    send(&json!(read))
}

pub fn serve(run: Run) -> io::Result<()> {
    // Built-ins calling back into the program, such as `map`, use this thread's own stack.
    let done = std::thread::Builder::new()
        .stack_size(1024 * 1024 * 1024)
        .spawn(move || outcome(run))?
        .join()
        .unwrap_or_else(|_| {
            json!({ "error": { "kind": "ExecutionFailure", "message": "The program could not go on." } })
        });
    send(&json!({ "done": done }))
}
