//! `execute`: a program of the model that calls tools, searches them and makes requests. It runs in a
//! process of its own, which only asks for these. Behaves as `packages/core/src/codemode/tool.ts` does
//! without `full_codemode`.
use super::{
    Failure, Shared,
    access::Access,
    automations, browser, inputs,
    interactive::{Call, Kit, perform, skipped},
    live,
    mcp::{self, Offer},
    peers, studio, unavailable,
};
use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    process::Stdio,
    sync::OnceLock,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::mpsc,
    time::Instant,
};

pub mod alone;
pub mod catalog;
pub mod fetch;
pub mod schema;
mod search;

pub const NAME: &str = "execute";
/// The longest message of a program.
const FRAME: u64 = 64 * 1024 * 1024;
/// What the shown calls may take together, in characters.
const SHOWN: usize = 1_000_000;
const TEXT: usize = 16_000;
const PREVIEW: usize = 200;
/// How long reading a script may take.
const COMPILE: std::time::Duration = std::time::Duration::from_secs(5);
const LISTED: usize = 10;
const CHANGES: usize = 50;
/// The most text the shown changes take, in bytes.
const PATCHES: usize = 200_000;

/// The names servers cannot take.
pub fn taken() -> Vec<&'static str> {
    let own = [
        NAME,
        super::question::NAME,
        super::points::NAME,
        super::skills::NAME,
        super::agents::NAME,
        super::websearch::NAME,
        arccode_tools::shell::NAME,
    ];
    arccode_tools::NAMES.into_iter().chain(own).collect()
}

pub fn definition() -> Value {
    let about = [
        "Run JavaScript in a confined Code Mode runtime to script tool calls and HTTP requests and compose their results.",
        "Send plain JavaScript exactly as written: no code fence, JSON or other wrapper.",
        "The `sessionID` global is the calling session's ID.",
        "Each call is a fresh program; nothing carries over from earlier calls.",
        "Use `fetch` for HTTP requests. Imports, direct filesystem access, and timers (`setTimeout`, sleep) aren't available; all other external access goes through `tools`.",
        "Inside `execute`, call only tools listed in the Code Mode catalog instructions or returned by `search`, via `tools` with their exact paths and signatures; ignore tools shown outside that catalog, which this runtime lacks. Don't infer or normalize names; keep bracket notation like `tools.<namespace>[\"tool-name\"](input)`.",
        "Prefer an explicit `return`; if omitted, the final top-level expression becomes the result.",
        "Await every call whose completion matters; pending calls are interrupted when the script ends. Do as much as you can in one script: independent calls together with `Promise.allSettled`, dependent steps in order.",
    ];
    json!({"type":"function","function":{"name":NAME,"description":about.join("\n"),
        "parameters":{"type":"object","properties":{"code":{"type":"string"}},"required":["code"],"additionalProperties":false}}})
}

/// A tool programs can call.
pub struct Item {
    /// Its names, from the outside in, joined by dots.
    pub path: String,
    /// The name it has as a direct tool, which rules use.
    pub id: String,
    pub description: String,
    pub input: Value,
    pub output: Value,
    /// Whether it is told with its signature.
    pub pinned: bool,
    /// The first to come are told first when all do not fit.
    pub order: usize,
}

impl Item {
    fn signature(&self) -> String {
        let input = match schema::typescript(&self.input) {
            own if own == "{}" => String::new(),
            own => own,
        };
        // What the fields of a long reply mean shows in the reply itself.
        let output = match schema::typescript(&self.output) {
            own if own.len() > 600 => schema::compact(&self.output),
            own => own,
        };
        format!("{}({input}): Promise<{output}>", expression(&self.path))
    }
}

/// What rules call a tool.
pub fn action(id: &str) -> &str {
    match id {
        "write" | "patch" => "edit",
        peers::MESSAGE => peers::ACTION,
        id if mcp::accounts::named(id) && !mcp::accounts::looks(id) => mcp::accounts::ACTION,
        id if browser::tools::named(id) => browser::tools::ACTION,
        id => id,
    }
}

/// How a program writes a path.
fn expression(path: &str) -> String {
    path.split('.').fold("tools".into(), |made, name| {
        if schema::identifier(name) {
            format!("{made}.{name}")
        } else {
            format!("{made}[{}]", json!(name))
        }
    })
}

#[derive(Default)]
pub struct Inventory {
    /// In the order of their paths.
    items: Vec<Item>,
    /// What describes the namespaces.
    about: BTreeMap<String, String>,
    /// The namespaces of ArcCode itself, which are always listed.
    own: BTreeSet<String>,
    /// What a namespace says about itself to who looks for its tools.
    guides: BTreeMap<String, String>,
    index: OnceLock<search::Index>,
}

impl Inventory {
    /// What the agent may use through programs.
    pub fn gather(
        host: &Shared,
        access: &Access,
        offer: &Offer,
        kinds: &[studio::Kind],
    ) -> Result<Self, Failure> {
        let mut found = Vec::new();
        let mut about = BTreeMap::new();
        if host.setup.automations {
            found.extend(automations::items());
            about.insert("automation".into(), automations::ABOUT.into());
        }
        if access.browser {
            found.extend(browser::tools::items());
            about.insert("browser".into(), browser::tools::ABOUT.into());
        }
        found.extend(studio::items(kinds));
        found.extend(peers::items());
        about.insert("opencode".into(), peers::ABOUT.into());
        if host.access.control().is_some() && host.mcp.is_some() {
            found.extend(mcp::accounts::items());
            about.insert(mcp::accounts::NAME.into(), mcp::accounts::ABOUT.into());
        }
        found.extend(offer.items());
        let mut own = about.keys().cloned().collect::<BTreeSet<_>>();
        own.insert(mcp::links::MEMORY.into());
        let mut guides = BTreeMap::new();
        for (name, (said, guide)) in &offer.accounts {
            about.insert(name.clone(), said.clone());
            guides.extend(guide.clone().map(|guide| (name.clone(), guide)));
        }
        let mut items = BTreeMap::new();
        for (order, mut item) in found.into_iter().enumerate() {
            if !access.closed(action(&item.id))? {
                item.order = order;
                items.entry(item.path.clone()).or_insert(item);
            }
        }
        let items = items.into_values().collect();
        Ok(Self {
            items,
            about,
            own,
            guides,
            index: OnceLock::new(),
        })
    }

    fn about(&self, namespace: &str) -> Option<&str> {
        self.about.get(namespace).map(String::as_str)
    }

    fn index(&self) -> &search::Index {
        self.index.get_or_init(|| search::Index::new(self))
    }

    fn find(&self, path: &str) -> Option<&Item> {
        self.items.iter().find(|item| item.path == path)
    }

    /// Whether a server has a tool here.
    pub fn covers(&self, namespace: &str) -> bool {
        let own = self.items.iter();
        own.filter_map(|item| item.path.split_once('.'))
            .any(|(first, _)| first == namespace)
    }

    /// The names, one inside the other, with only some of them when `paths` says which.
    fn tree(&self, paths: Option<&[String]>) -> Value {
        let mut tree = json!({});
        let items = self.items.iter().map(|item| &item.path);
        let all = match paths {
            Some(paths) => paths.iter().collect::<Vec<_>>(),
            None => items.collect(),
        };
        for path in all {
            let path = path.split('.');
            path.fold(&mut tree, |above, name| &mut above[name]);
        }
        fn fill(own: &mut Value) {
            match own.as_object_mut() {
                Some(own) => own.values_mut().for_each(fill),
                None => *own = json!({}),
            }
        }
        fill(&mut tree);
        tree
    }
}

/// What went wrong, for a program or a model.
pub fn reason(failure: &Failure) -> String {
    let message = failure.1["message"].as_str();
    message.unwrap_or("Tool call failed").to_owned()
}

struct Row {
    tool: String,
    status: &'static str,
    input: Option<Value>,
}

impl Row {
    fn show(&self) -> Value {
        let mut shown = json!({"tool":self.tool,"status":self.status});
        if let Some(input) = &self.input {
            shown["input"] = input.clone();
        }
        shown
    }

    fn line(&self, limit: usize) -> String {
        let input = self.input.as_ref().map_or("{}".into(), Value::to_string);
        let mut short = input.chars().take(limit).collect::<String>();
        if short.len() < input.len() {
            short.push('…');
        }
        format!("{}({short})", self.tool)
    }
}

/// The calls of a program, as they are shown.
#[derive(Default)]
struct Rows {
    rows: Vec<Row>,
    size: usize,
    /// Whether clients were not told of the last change.
    changed: bool,
}

impl Rows {
    fn cap(&mut self, value: &Value) -> Value {
        match value {
            Value::String(text) => {
                let limit = if self.size < SHOWN { TEXT } else { PREVIEW };
                let all = text.chars().count();
                self.size += all.min(limit);
                if all <= limit {
                    return value.clone();
                }
                let head = text.chars().take(limit).collect::<String>();
                format!("{head}… [{} more chars]", all - limit).into()
            }
            Value::Array(list) => list.iter().map(|own| self.cap(own)).collect(),
            Value::Object(fields) => {
                let fields = fields.iter();
                Value::Object(
                    fields
                        .map(|(key, own)| (key.clone(), self.cap(own)))
                        .collect(),
                )
            }
            _ => value.clone(),
        }
    }

    fn start(&mut self, tool: &str, input: &Value) -> usize {
        let input = match input {
            Value::Null => None,
            Value::Object(fields) if fields.is_empty() => None,
            Value::Object(_) => Some(self.cap(input)),
            _ => Some(json!({"input":self.cap(input)})),
        };
        self.changed = true;
        self.rows.push(Row {
            tool: tool.into(),
            status: "running",
            input,
        });
        self.rows.len() - 1
    }

    fn end(&mut self, row: Option<usize>, done: bool) {
        if let Some(row) = row.and_then(|row| self.rows.get_mut(row)) {
            self.changed = true;
            row.status = if done { "completed" } else { "error" };
        }
    }

    /// What a failure is told with: the call that caused it, and those that cannot be undone.
    fn told(&self, failure: bool) -> Vec<String> {
        let mut lines = Vec::new();
        let of = |wanted: &[&str]| {
            let own = self.rows.iter();
            own.filter(|row| wanted.contains(&row.status))
                .collect::<Vec<_>>()
        };
        if let [one] = of(&["error"])[..]
            && failure
            && self.rows.len() > 1
        {
            lines.extend([String::new(), format!("Failed call: {}", one.line(300))]);
        }
        let ran = of(&["completed", "interrupted"]);
        if ran.is_empty() {
            return lines;
        }
        let title = "Tool calls that already ran; a failed script doesn't undo them:";
        lines.extend([String::new(), title.into()]);
        let hidden = ran.len().saturating_sub(LISTED);
        if hidden > 0 {
            lines.push(format!("- … {hidden} earlier calls"));
        }
        lines.extend(ran[hidden..].iter().map(|row| {
            let partly = if row.status == "interrupted" {
                " (interrupted; it may have partly run)"
            } else {
                ""
            };
            format!("- {}{partly}", row.line(150))
        }));
        lines
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Asked {
    Call {
        call: Vec<String>,
        id: u64,
        input: Value,
    },
    Search {
        search: Value,
        id: u64,
    },
    Fetch {
        fetch: String,
        id: u64,
        input: fetch::Init,
    },
    Done {
        done: Done,
    },
}

#[derive(Deserialize)]
struct Done {
    #[serde(default)]
    value: Value,
    text: Option<String>,
    error: Option<Wrong>,
    #[serde(default)]
    logs: Vec<String>,
    #[serde(default)]
    warnings: Vec<Wrong>,
}

#[derive(Deserialize)]
struct Wrong {
    kind: String,
    message: String,
    #[serde(default)]
    suggestions: Vec<String>,
}

/// Why a program failed, with what could help.
fn told_reason(error: &Wrong) -> String {
    let hints = error.suggestions.iter();
    let hints = hints.filter(|hint| !error.message.contains(*hint));
    let lines = std::iter::once(&error.message).chain(hints);
    lines.cloned().collect::<Vec<_>>().join("\n")
}

impl Done {
    fn text(&self, rows: &Rows) -> String {
        let mut parts = Vec::new();
        if let Some(error) = &self.error {
            let mut lines = vec![told_reason(error)];
            lines.extend(rows.told(error.kind == "ToolFailure"));
            parts.push(lines.join("\n").trim().to_owned());
        } else {
            let text = self.text.as_deref().unwrap_or("null");
            let said = !self.logs.is_empty() || !self.warnings.is_empty();
            // A program that only logs returns nothing.
            if !(text == "null" && said) {
                parts.push(text.into());
            }
            if !self.warnings.is_empty() {
                let lines = self.warnings.iter();
                let lines = lines.map(|own| format!("\n- [{}] {}", own.kind, own.message));
                parts.push(format!("Warnings:{}", lines.collect::<String>()));
            }
        }
        if !self.logs.is_empty() {
            parts.push(format!("Logs:\n{}", self.logs.join("\n")));
        }
        parts.retain(|part| !part.is_empty());
        parts.join("\n\n")
    }
}

/// A failure as programs catch it.
struct Trouble {
    kind: &'static str,
    message: String,
    hint: Option<String>,
}

impl From<String> for Trouble {
    fn from(message: String) -> Self {
        Self {
            kind: "ToolFailure",
            message,
            hint: None,
        }
    }
}

/// What a call gave.
#[derive(Default)]
struct Found {
    value: Value,
    /// The files it shows to the model.
    files: Vec<Value>,
    /// What it changed on the disk.
    changes: Vec<Value>,
}

type Given = Result<Found, Trouble>;

/// The changes a program made to files, in their order. Those past the limits keep their counts, or
/// are left out.
#[derive(Default)]
struct Changes {
    all: Vec<Value>,
    size: usize,
}

impl Changes {
    fn add(&mut self, mut change: Value) {
        if self.all.len() >= CHANGES {
            return;
        }
        let size = change["patch"].as_str().map_or(0, str::len);
        if self.size + size <= PATCHES {
            self.size += size;
        } else if let Some(fields) = change.as_object_mut() {
            fields.remove("patch");
        }
        self.all.push(change);
    }
}

/// One program and the process it runs in, which ends with it.
struct Program {
    _child: tokio::process::Child,
    send: mpsc::UnboundedSender<String>,
    receive: mpsc::Receiver<Vec<u8>>,
}

impl Program {
    fn start(first: &Value) -> io::Result<Self> {
        let path = std::env::current_exe()?.with_file_name("arccode-extension");
        let mut child = Command::new(path)
            .current_dir("/")
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let gone = || io::Error::from(io::ErrorKind::BrokenPipe);
        let mut input = child.stdin.take().ok_or_else(gone)?;
        let mut output = BufReader::new(child.stdout.take().ok_or_else(gone)?);
        // Reading and writing never wait for each other, as both sides can have much to say.
        let (send, mut lines) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(line) = lines.recv().await {
                if input.write_all(line.as_bytes()).await.is_err() {
                    return;
                }
            }
        });
        let (forward, receive) = mpsc::channel(16);
        tokio::spawn(async move {
            loop {
                let mut line = Vec::new();
                let mut limited = (&mut output).take(FRAME);
                let read = limited.read_until(b'\n', &mut line).await;
                if read.is_err() || line.last() != Some(&b'\n') {
                    return;
                }
                if forward.send(line).await.is_err() {
                    return;
                }
            }
        });
        let program = Self {
            _child: child,
            send,
            receive,
        };
        program.tell(first);
        Ok(program)
    }

    /// A program that is gone is noticed when it is heard next.
    fn tell(&self, value: &Value) {
        let _ = self.send.send(format!("{value}\n"));
    }

    fn answer(&self, id: u64, given: Result<Value, Trouble>) {
        self.tell(&match given {
            Ok(value) => json!({"id":id,"value":value}),
            Err(own) => {
                let hints = own.hint.into_iter().collect::<Vec<_>>();
                json!({"id":id,"error":{"kind":own.kind,"message":own.message,"suggestions":hints}})
            }
        });
    }
}

#[derive(Deserialize)]
struct Input {
    code: String,
}

pub async fn execute(
    host: &Shared,
    sid: &str,
    mid: &str,
    builtin: Option<&arccode_tools::Root>,
    kit: &Kit<'_>,
    call: &Call,
) -> Result<Value, Failure> {
    let Some(inventory) = kit.inventory else {
        return Ok(skipped(&call.input, "Unknown tool: execute"));
    };
    let input = match Input::deserialize(&call.input) {
        Ok(input) => input,
        Err(error) => {
            let reason = format!("Invalid tool input: {error}");
            return Ok(skipped(&call.input, &reason));
        }
    };
    let run = json!({"op":"run","code":input.code,"tools":inventory.tree(None),"globals":{"sessionID":sid}});
    let ran = self::run(host, (sid, mid, call), builtin, kit, &run, None).await;
    let Ran {
        done,
        rows,
        files,
        changes,
    } = match ran {
        Ok(ran) => ran,
        Err(error) => {
            let reason = format!("The program could not start: {error}");
            return Ok(skipped(&call.input, &reason));
        }
    };
    let shared = host.clone();
    let text = done.text(&rows);
    let shown = tokio::task::spawn_blocking(move || shared.shells.show(text)).await;
    let shown = shown.map_err(|_| unavailable())?;
    let (shown, file) = match shown {
        Ok(shown) => shown,
        Err(error) => {
            let reason = format!("The result could not be saved: {error}");
            return Ok(skipped(&call.input, &reason));
        }
    };
    let mut metadata = told(&rows, &changes);
    metadata["truncated"] = json!(shown.truncated);
    if done.error.is_some() {
        metadata["error"] = json!(true);
    }
    if let Some(file) = file {
        metadata["outputPath"] = json!(file);
    }
    let mut content = vec![json!({"type":"text","text":shown.text})];
    content.extend(files.into_values().flatten());
    Ok(json!({"status":"completed","input":call.input,"metadata":metadata,"content":content}))
}

/// What came of a program.
struct Ran {
    done: Done,
    rows: Rows,
    files: BTreeMap<u64, Vec<Value>>,
    changes: Changes,
}

/// Runs a program to its end. With `only`, it can call nothing but these.
async fn run(
    host: &Shared,
    (sid, mid, call): (&str, &str, &Call),
    builtin: Option<&arccode_tools::Root>,
    kit: &Kit<'_>,
    first: &Value,
    only: Option<&[String]>,
) -> io::Result<Ran> {
    let none = Inventory::default();
    let inventory = kit.inventory.unwrap_or(&none);
    let mut program = Program::start(first)?;
    let mut rows = Rows::default();
    let mut files = BTreeMap::new();
    let mut changes = Changes::default();
    let mut under = FuturesUnordered::new();
    let mut next = Instant::now();
    let done = loop {
        let heard = tokio::select! {
            () = tokio::time::sleep_until(next), if rows.changed => {
                rows.changed = false;
                next = Instant::now() + live::EVERY;
                live::progress(&host.feed, sid, call, &told(&rows, &changes));
                continue;
            }
            Some((id, row, given)) = under.next(), if !under.is_empty() => {
                let given: Given = given;
                rows.end(row, given.is_ok());
                program.answer(id, given.map(|found| {
                    files.insert(id, found.files);
                    found.changes.into_iter().for_each(|own| changes.add(own));
                    found.value
                }));
                continue;
            }
            heard = program.receive.recv() => heard,
        };
        let asked = heard.and_then(|line| serde_json::from_slice(&line).ok());
        match asked {
            Some(Asked::Done { done }) => break done,
            Some(Asked::Search { search, id }) => {
                let found = search::search(inventory, &search);
                if found.is_ok() {
                    let row = rows.start("search", &search);
                    rows.end(Some(row), true);
                }
                program.answer(id, found.map_err(|error| Trouble {
                    kind: "InvalidToolInput",
                    message: format!("Invalid input for tool 'search': {error}"),
                    hint: Some("Pass search a query string or an object, such as search(\"issues\") or search({ namespace: \"github\" }).".into()),
                }));
            }
            Some(Asked::Fetch { fetch, id, input }) => {
                let row = Some(rows.start("fetch", &fetch::shown(&fetch, &input)));
                let work = async move {
                    let found = fetch::fetch(host, sid, mid, call, &fetch, &input).await;
                    let found = found.map(|value| Found {
                        value,
                        ..Found::default()
                    });
                    let found = found.map_err(|message| Trouble {
                        kind: "ExecutionFailure",
                        ..message.into()
                    });
                    (id, row, found)
                };
                under.push(work.boxed());
            }
            Some(Asked::Call {
                call: path,
                id,
                input,
            }) => {
                let path = path.join(".");
                let known = only.is_none_or(|only| only.contains(&path));
                let name = known.then(|| name(kit, inventory, &path)).flatten();
                let Some(name) = name else {
                    let (message, hint) = search::missing(inventory, &path);
                    let kind = "UnknownTool";
                    program.answer(
                        id,
                        Err(Trouble {
                            kind,
                            message,
                            hint: Some(hint),
                        }),
                    );
                    continue;
                };
                let hides = mcp::accounts::named(&name);
                let wanted = kit.wanted(&name);
                let given = input;
                let mut input = match wanted {
                    Some((_, wanted, _)) => inputs::mend(&name, &given, wanted),
                    None => given.clone(),
                };
                // Secrets are found by their names, which a text only has once it is mended.
                let row = Some(match hides {
                    true => rows.start(&path, &mcp::accounts::masked(&input)),
                    false => rows.start(&path, &given),
                });
                if let Some((_, wanted, _)) = wanted.filter(|_| kit.owns(&name))
                    && let Err(reason) = match hides {
                        true => mcp::accounts::check(&name, &input, wanted),
                        false => inputs::check(&name, &input, wanted, true),
                    }
                {
                    program.answer(id, Err(reason.into()));
                    rows.end(row, false);
                    continue;
                }
                if input.is_null() {
                    input = json!({});
                }
                // Its approvals show on the program's own call.
                let inner = Call {
                    id: call.id.clone(),
                    name,
                    input,
                };
                let work =
                    async move { (id, row, nested(host, sid, mid, builtin, kit, &inner).await) };
                under.push(work.boxed());
            }
            None => {
                break Done {
                    value: Value::Null,
                    text: None,
                    error: Some(Wrong {
                        kind: "ExecutionFailure".into(),
                        message:
                            "The program stopped unexpectedly. It may have used too much memory."
                                .into(),
                        suggestions: vec![],
                    }),
                    logs: vec![],
                    warnings: vec![],
                };
            }
        }
    };
    drop(under);
    drop(program);
    for row in &mut rows.rows {
        if row.status == "running" {
            row.status = "interrupted";
        }
    }
    Ok(Ran {
        done,
        rows,
        files,
        changes,
    })
}

/// What a program did, as clients show it.
fn told(rows: &Rows, changes: &Changes) -> Value {
    let mut metadata = json!({"toolCalls":rows.rows.iter().map(Row::show).collect::<Vec<_>>()});
    if !changes.all.is_empty() {
        metadata["files"] = json!(changes.all);
    }
    metadata
}

/// The direct name of what a program calls. Direct tools can be called too.
fn name(kit: &Kit<'_>, inventory: &Inventory, path: &str) -> Option<String> {
    if let Some(item) = inventory.find(path) {
        return Some(item.id.clone());
    }
    let direct = kit.tools.definitions.iter();
    let mut direct = direct.filter_map(|tool| tool["function"]["name"].as_str());
    // The tools of a server called directly keep their place under its name.
    let joined = path.replacen('.', "_", 1);
    let own = direct.find(|own| (*own == path || *own == joined) && *own != NAME)?;
    Some(own.to_owned())
}

impl Kit<'_> {
    /// The tool a model names at the top level, with how programs write it when only they can call it.
    pub fn wanted(&self, called: &str) -> Option<(&str, &Value, Option<String>)> {
        let direct = |name: &str| {
            let mut all = self.tools.definitions.iter().map(|tool| &tool["function"]);
            let own = all.find(|own| own["name"] == *name)?;
            Some((own["name"].as_str()?, &own["parameters"], None))
        };
        let own = direct(called).or_else(|| direct(inputs::alias(called)?));
        own.or_else(|| {
            let mut items = self.inventory?.items.iter();
            let own = items.find(|own| own.id == called || own.path == called)?;
            Some((&*own.id, &own.input, Some(expression(&own.path))))
        })
    }
}

/// How a program knows a tool.
fn path<'a>(kit: &'a Kit<'_>, call: &'a Call) -> &'a str {
    let mut all = kit.inventory.iter().flat_map(|own| &own.items);
    let own = all.find(|item| item.id == call.name);
    own.map_or(&call.name, |item| &item.path)
}

/// Which of these scripts can be read as they are.
pub async fn compiles(scripts: &[&str]) -> Option<Vec<bool>> {
    let mut program = Program::start(&json!({"op":"compile","scripts":scripts})).ok()?;
    let told = tokio::time::timeout(COMPILE, program.receive.recv()).await;
    serde_json::from_slice(&told.ok()??).ok()
}

/// Boxed by name, as what it runs can reach this again.
fn nested<'a>(
    host: &'a Shared,
    sid: &'a str,
    mid: &'a str,
    builtin: Option<&'a arccode_tools::Root>,
    kit: &'a Kit<'a>,
    call: &'a Call,
) -> BoxFuture<'a, Given> {
    async move {
        if automations::named(&call.name) {
            let done = automations::nested(host, sid, mid, call).await?;
            return Ok(Found {
                value: done,
                ..Found::default()
            });
        }
        if peers::named(&call.name) {
            let done = peers::nested(host, sid, mid, call).await;
            return Ok(Found {
                value: done.map_err(|halt| halt.reason())?,
                ..Found::default()
            });
        }
        if mcp::accounts::named(&call.name) {
            let done = mcp::accounts::nested(host, sid, mid, call).await;
            return Ok(Found {
                value: done.map_err(|halt| halt.reason())?,
                ..Found::default()
            });
        }
        if studio::named(&call.name) {
            let done = studio::nested(host, sid, mid, call).await;
            return Ok(Found {
                value: done.map_err(|halt| halt.reason())?,
                ..Found::default()
            });
        }
        if browser::tools::named(&call.name) {
            let found = browser::tools::nested(host, sid, mid, call).await;
            let (value, files) = found.map_err(|stop| match stop {
                browser::tools::Stop::Halt(halt) => halt.reason().into(),
                browser::tools::Stop::Input(reason) => Trouble {
                    kind: "InvalidToolInput",
                    message: format!("Invalid input for tool '{}': {reason}", path(kit, call)),
                    hint: Some(
                        "The signature may have changed. Use search to get the current signature."
                            .into(),
                    ),
                },
            })?;
            return Ok(Found {
                value,
                files,
                ..Found::default()
            });
        }
        if let Some(found) = mcp::nested(host, sid, mid, kit.offer, call).await {
            let (value, mut files) = found?;
            for file in files.iter_mut().filter_map(Value::as_object_mut) {
                file.remove("name");
            }
            return Ok(Found {
                value,
                files,
                ..Found::default()
            });
        }
        let state = perform(host, sid, mid, builtin, kit, call).await;
        let state = state.map_err(|failure| reason(&failure))?;
        let (mut text, mut files) = (Vec::new(), Vec::new());
        for part in state["content"].as_array().into_iter().flatten() {
            match part["text"].as_str() {
                Some(own) => text.push(own),
                None => files.push(part.clone()),
            }
        }
        let text = text.join("\n");
        if state["status"] != "completed" {
            return Err(text.into());
        }
        let value = if text.is_empty() {
            Value::Null
        } else {
            text.into()
        };
        let changes = state["metadata"]["files"].as_array();
        let changes = changes.cloned().unwrap_or_default();
        Ok(Found {
            value,
            files,
            changes,
        })
    }
    .boxed()
}
