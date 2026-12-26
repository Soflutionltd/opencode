//! `tools.opencode`: what an agent does with the conversations and projects around its own, and the
//! models it can name. A conversation only reaches those of its folder. Behaves as the plugins
//! `cross-session`, `project-message`, `session-interrupt` and `opencode` of `packages/core/src/tool`
//! do in ArcCode.
use super::{
    Failure, Shared,
    access::Wanted,
    agents,
    automations::main,
    builtin::{Halt, approve},
    codemode::Item,
    edits, files,
    interactive::{self, Call, skipped},
    studio, unavailable,
};
use arccode_server::{Store, conversation::id, peers::INBOX};
use axum::http::StatusCode;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};

const PREFIX: &str = "opencode_";
/// What rules call sending a message to another project.
pub const ACTION: &str = "project_message";
pub const MESSAGE: &str = "opencode_project_message";
/// How many conversations at work are listed.
const TEAM: usize = 20;
const OUTSIDE: &str = "Choose another active session in this project folder.";
pub const ABOUT: &str = "Tools for managing OpenCode itself, such as working with sessions, searching the available models, and reading MCP resources.";

struct Tool {
    /// Its names, from the outside in.
    path: &'static str,
    about: &'static str,
    input: Value,
    output: Value,
}

fn shape(needed: &[&str], fields: Value) -> Value {
    json!({"type":"object","required":needed,"properties":fields,"additionalProperties":false})
}

fn all() -> Vec<Tool> {
    let text = || json!({"type":"string"});
    let told = |about: &str| json!({"type":"string","description":about});
    let filled = || json!({"type":"string","minLength":1});
    let full = |about: &str| json!({"type":"string","minLength":1,"description":about});
    let sid = || json!({"type":"string","pattern":"^ses"});
    let flag = |about: &str| json!({"type":"boolean","description":about});
    let list = |of: Value| json!({"type":"array","items":of});
    let receipt = shape(
        &["messageID", "status", "delivered"],
        json!({"messageID":{"type":"string","pattern":"^msg_"},
            "status":{"type":"string","enum":["queued","delivered","unconfirmed"]},
            "delivered":{"type":"boolean"}}),
    );
    let number = || json!({"type":"number"});
    let cost = shape(
        &["input", "output", "cache"],
        json!({"input":number(),"output":number(),
            "tier":shape(&["type","size"], json!({"type":{"type":"string","enum":["context"]},"size":{"type":"integer"}})),
            "cache":shape(&["read","write"], json!({"read":number(),"write":number()}))}),
    );
    let model = shape(
        &["id", "name", "released", "variants", "cost", "status"],
        json!({"id":told("providerID/modelID"),"name":text(),
            "released":{"type":"number","description":"Release date as a Unix timestamp in milliseconds, or 0 when unknown."},
            "variants":list(text()),
            "cost":{"type":"array","items":cost,"description":"Pricing in USD per million tokens."},
            "status":{"type":"string","enum":["alpha","beta","deprecated","active"]}}),
    );
    vec![
        Tool {
            path: "project.list",
            about: "List the user's other projects that can receive a message, most recently used first.",
            input: shape(&[], json!({})),
            output: shape(
                &["projects"],
                json!({"projects":list(shape(&["name","directory"], json!({"name":text(),"directory":text()})))}),
            ),
        },
        Tool {
            path: "project.message",
            about: "Send a message to the agent of another project of the user. Use only when the user asks to contact, ask or inform another project. The user approves the first message to each project. It arrives in that project's Messages conversation, and any answer comes back to this conversation later: don't wait or poll. Never include secrets.",
            input: shape(
                &["project", "text"],
                json!({"project":told("Project name or directory, from opencode.project.list."),
                    "text":told("Self-contained message. The other agent can't see this conversation or this project.")}),
            ),
            output: shape(
                &["project", "sessionID"],
                json!({"project":text(),"sessionID":sid()}),
            ),
        },
        Tool {
            path: "project.reply",
            about: "Answer the latest message received from another project, once. Only works in a project's Messages conversation. Never include secrets.",
            input: shape(&["text"], json!({"text":text()})),
            output: shape(&["sent"], json!({"sent":{"type":"boolean"}})),
        },
        Tool {
            path: "session.create",
            about: "Create independent sessions in existing directories only when explicitly requested by the user. Use the built-in subagent tool for ordinary delegation; subagents return results through their normal final response, not session prompting tools.",
            input: shape(
                &[],
                json!({"title":filled(),
                    "directory":full("Existing directory for the new session, relative to this session's directory or absolute. Supports ~."),
                    "agent":filled(),
                    "model":full("Model reference: \"providerID/modelID\" or \"providerID/modelID#variant\". Defaults to this session's."),
                    "prompt":filled()}),
            ),
            output: shape(
                &["sessionID", "directory"],
                json!({"sessionID":sid(),"directory":text(),"receipt":receipt}),
            ),
        },
        Tool {
            path: "session.interrupt",
            about: "Interrupt a session, and stop its background commands and subagents too.",
            input: shape(
                &["sessionID"],
                json!({"sessionID":{"type":"string","pattern":"^ses","description":"The session to interrupt."}}),
            ),
            output: text(),
        },
        Tool {
            path: "session.prompt",
            about: "Send a user-requested instruction to another independent session, immediately or queued. Use only when the user asks for cross-session communication or it is necessary within an explicitly requested cross-session workflow.",
            input: shape(
                &["sessionID", "text"],
                json!({"sessionID":sid(),"text":filled(),
                    "queue":flag("Wait until the session's current work is done.")}),
            ),
            output: receipt.clone(),
        },
        Tool {
            path: "session.receipt",
            about: "Check a previously sent message by ID without resending. Delivered means present in the recipient transcript, not read. Missing or cancelled messages are unconfirmed.",
            input: shape(
                &["messageID"],
                json!({"messageID":{"type":"string","pattern":"^msg_"}}),
            ),
            output: receipt,
        },
        Tool {
            path: "session.rename",
            about: "Rename a session, or omit sessionID to rename the current session. Use a short, specific title that summarizes the work being done.",
            input: shape(
                &["title"],
                json!({"sessionID":{"type":"string","pattern":"^ses","description":"Omit to rename the current session."},
                    "title":full("New session title.")}),
            ),
            output: shape(
                &["sessionID", "title"],
                json!({"sessionID":sid(),"title":text()}),
            ),
        },
        Tool {
            path: "session.team",
            about: "List other active sessions in this project folder to coordinate work, across models and sections.",
            input: shape(&[], json!({})),
            output: shape(
                &["sessions"],
                json!({"sessions":list(shape(
                    &["sessionID","title","directory","created","updated"],
                    json!({"sessionID":sid(),"title":text(),"directory":text(),"created":text(),
                        "updated":text(),"parentID":sid()})))
                    ,"next":{"anyOf":[{"type":"number"},{"type":"null"}]}}),
            ),
        },
        Tool {
            path: "models",
            about: "Search the models available to use. Use this to turn a model name the user mentions into an exact reference for a tool that takes a model. Check your own provider first. Prefer the standard offering unless the user explicitly requests another tier. Use the listed pricing to compare costs when available; missing pricing does not mean free.",
            input: shape(
                &[],
                json!({"query":told("Text to search for in model names and IDs."),
                    "provider":told("Provider ID or name to filter by. Try your own provider first."),
                    "type":{"type":"string","enum":["chat","image","video","decision"],"description":"Which kind of model to list. Defaults to \"chat\".\n\"chat\": a language model (LLM). Powers sessions, agents and subagents, and can call tools.\n\"image\": generates or edits images from a prompt. It can't chat or call tools.\n\"video\": generates videos from a prompt. It can't chat or call tools.\n\"decision\": a classifier that answers questions with probabilities, for the classify tool. It can't chat or call tools."},
                    "all":flag("Include older versions of each model family. By default only the newest version is listed."),
                    "limit":{"type":"integer","minimum":1,"maximum":100,"description":"Maximum number of models to return. Defaults to 20."},
                    "offset":{"type":"integer","minimum":0,"description":"Number of models to skip, for paging through results."}}),
            ),
            output: shape(
                &["total", "next", "providers"],
                json!({"total":{"type":"integer","description":"Number of matching models across all pages."},
                    "next":{"anyOf":[{"type":"integer"},{"type":"null"}],"description":"Offset of the next page, or null on the last page."},
                    "providers":{"type":"array","description":"Matching models grouped by provider. Your own provider comes first.",
                        "items":shape(&["id","name","models"], json!({"id":text(),"name":text(),
                            "models":{"type":"array","items":model,"description":"Newest first."}}))}}),
            ),
        },
    ]
}

fn direct(path: &str) -> String {
    format!("{PREFIX}{}", path.replace('.', "_"))
}

pub fn named(name: &str) -> bool {
    name.starts_with(PREFIX) && all().iter().any(|own| direct(own.path) == name)
}

/// The tools for programs.
pub fn items() -> Vec<Item> {
    let tools = all().into_iter().map(|own| Item {
        path: format!("opencode.{}", own.path),
        id: direct(own.path),
        description: own.about.into(),
        input: own.input,
        output: own.output,
        pinned: own.path == "session.create",
        order: 0,
    });
    tools.collect()
}

/// The same for agents that cannot run programs.
pub fn definitions() -> Vec<Value> {
    let tools = all().into_iter().map(|own| {
        json!({"type":"function","function":{"name":direct(own.path),
            "description":own.about,"parameters":own.input}})
    });
    tools.collect()
}

/// What is wrong with a field, if anything.
fn wrong(wanted: &Value, given: &Value) -> Option<String> {
    if let Some(known) = wanted["enum"].as_array() {
        let names = known.iter().map(Value::to_string).collect::<Vec<_>>();
        return (!known.contains(given)).then(|| format!("Expected {}", names.join(" | ")));
    }
    let kind = wanted["type"].as_str().unwrap_or_default();
    let fits = match kind {
        "string" => given.is_string(),
        "boolean" => given.is_boolean(),
        _ => given.as_f64().is_some_and(|own| own.fract() == 0.0),
    };
    if !fits {
        return Some(format!("Expected {kind}"));
    }
    if let Some(text) = given.as_str() {
        if let Some(start) = wanted["pattern"].as_str().map(|own| &own[1..])
            && !text.starts_with(start)
        {
            return Some(format!("Expected a string starting with \"{start}\""));
        }
        let short = wanted["minLength"].is_u64() && text.is_empty();
        return short.then(|| "Expected a value with a length of at least 1".into());
    }
    let (value, least) = (given.as_f64()?, wanted["minimum"].as_f64()?);
    match wanted["maximum"].as_f64() {
        Some(most) if value < least || value > most => {
            Some(format!("Expected a value between {least} and {most}"))
        }
        None if value < least => Some(format!("Expected a value greater than or equal to {least}")),
        _ => None,
    }
}

/// What a tool is given, checked. Fields it does not know are left out.
fn read<T: DeserializeOwned>(call: &Call) -> Result<T, Halt> {
    let tools = all();
    let own = tools.iter().find(|own| direct(own.path) == call.name);
    let own = own.ok_or_else(unavailable)?;
    let given = &call.input;
    let (mut kept, mut issues, mut signature) = (json!({}), Vec::new(), Vec::new());
    if !given.is_object() && !given.is_null() {
        issues.push("- root: Expected object".into());
    }
    let known = own.input["properties"].as_object();
    for (name, wanted) in known.into_iter().flatten() {
        let needed = own.input["required"].as_array();
        let needed = needed.is_some_and(|all| all.iter().any(|own| own == name));
        let kind = match wanted["enum"].as_array() {
            Some(names) => names.iter().map(Value::to_string).collect::<Vec<_>>(),
            None => vec![
                wanted["type"]
                    .as_str()
                    .unwrap_or_default()
                    .replace("integer", "number"),
            ],
        };
        let mark = if needed { "" } else { "?" };
        signature.push(format!("{name}{mark}: {}", kind.join(" | ")));
        let mut value = given[name].clone();
        // Other projects are told the message itself.
        if own.path.starts_with("project.")
            && let Some(text) = value.as_str()
        {
            value = text.trim().into();
        }
        let short = own.path.starts_with("project.") && value == "";
        let issue = match value {
            Value::Null if needed => Some("Missing key".into()),
            // Models fill in fields they do not use.
            Value::Null => None,
            _ if short => Some("Expected a value with a length of at least 1".into()),
            _ => wrong(wanted, &value),
        };
        if let Some(issue) = issue {
            issues.push(format!("- {name}: {issue}"));
        } else if !value.is_null() {
            kept[name] = value;
        }
    }
    if issues.is_empty() {
        return T::deserialize(kept).map_err(|error| Halt::Refused(error.to_string()));
    }
    Err(Halt::Refused(format!(
        "Invalid arguments for tool \"{}\":\n{}\n\nExpected input: {{ {} }}\n\nArguments provided:\n{given:#}\n\nUpdate the arguments and call the tool again.",
        call.name,
        issues.join("\n"),
        signature.join("; ")
    )))
}

fn refused<T>(reason: impl Into<String>) -> Result<T, Halt> {
    Err(Halt::Refused(reason.into()))
}

/// The conversation that calls.
struct Caller {
    row: Value,
    /// From the closest to the first.
    ancestors: Vec<String>,
    /// How deep subagents go, when this one is that deep.
    limit: Option<usize>,
}

impl Caller {
    /// The one the user reads, as a subagent only reports to it.
    fn root(&self) -> &str {
        let own = self.row["id"].as_str().unwrap_or_default();
        self.ancestors.last().map_or(own, String::as_str)
    }
}

pub async fn row(host: &Shared, sid: &str) -> Result<Value, Failure> {
    let sid = sid.to_owned();
    let found = host.persist(move |db| {
        let row = db.session(&sid).map_err(|_| unavailable())?;
        row.ok_or_else(|| super::read::missing(&sid))
    });
    found.await
}

async fn caller(host: &Shared, sid: &str) -> Result<Caller, Failure> {
    let owner = sid.to_owned();
    let standing = host.persist(move |db| db.standing(&owner).map_err(|_| unavailable()));
    let standing = standing.await?.ok_or_else(|| super::read::missing(sid))?;
    let depth = host.setup.agents.depth;
    Ok(Caller {
        row: row(host, sid).await?,
        limit: (standing.ancestors.len() >= depth).then_some(depth),
        ancestors: standing.ancestors,
    })
}

/// Whether both are in use in the same folder.
fn near(one: &Value, other: &Value) -> bool {
    let same = |key: &str| one[key] == other[key];
    !same("id")
        && one["time_archived"].is_null()
        && other["time_archived"].is_null()
        && same("project_id")
        && same("directory")
}

/// The recorded state of a direct call.
pub async fn execute(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Value, Failure> {
    match nested(host, sid, mid, call).await {
        Ok(value) => {
            let text = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            Ok(json!({"status":"completed","input":call.input,
                "content":[{"type":"text","text":text}]}))
        }
        Err(Halt::Refused(reason)) => Ok(skipped(&call.input, &reason)),
        Err(Halt::Ended(failure)) => Err(failure),
    }
}

/// What a program gets from one of them.
pub async fn nested(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Value, Halt> {
    let field = |key: &str| call.input[key].as_str().unwrap_or_default();
    let (done, trouble) = match call.name.strip_prefix(PREFIX).unwrap_or_default() {
        "project_list" => (
            projects(host, sid).await,
            "Unable to list projects".to_owned(),
        ),
        "project_message" => (
            message(host, sid, mid, call).await,
            format!("Unable to message project {}", field("project")),
        ),
        "project_reply" => (
            reply(host, sid, call).await,
            "Unable to answer the other project".into(),
        ),
        "session_create" => (
            create(host, sid, call).await,
            "Unable to create session".into(),
        ),
        "session_interrupt" => (
            interrupt(host, sid, call).await,
            format!("Unable to interrupt session {}", field("sessionID")),
        ),
        "session_prompt" => (
            prompt(host, sid, call).await,
            format!("Unable to prompt session {}", field("sessionID")),
        ),
        "session_receipt" => (
            check(host, sid, call).await,
            "Unable to check delivery".into(),
        ),
        "session_rename" => (
            rename(host, sid, call).await,
            format!("Unable to rename session {sid}"),
        ),
        "session_team" => (team(host, sid).await, "Unable to list sessions".into()),
        _ => (
            models(host, sid, call).await,
            "Unable to list models".into(),
        ),
    };
    done.map_err(|halt| match halt {
        // What it named is gone, or busy with something else.
        Halt::Ended(Failure(StatusCode::NOT_FOUND | StatusCode::CONFLICT, _)) => {
            Halt::Refused(trouble)
        }
        halt => halt,
    })
}

/// A project another one can write to.
struct Known {
    id: String,
    name: String,
    directory: PathBuf,
}

fn known(row: &Value) -> Option<Known> {
    let directory = PathBuf::from(row["worktree"].as_str()?);
    let name = row["name"].as_str().filter(|name| !name.is_empty());
    let name = name.map_or_else(|| label(&directory), str::to_owned);
    let id = row["id"].as_str()?.to_owned();
    Some(Known {
        id,
        name,
        directory,
    })
}

fn label(directory: &Path) -> String {
    let name = directory.file_name().unwrap_or(directory.as_os_str());
    name.to_string_lossy().into_owned()
}

/// The name of the caller's project, and the others whose folder is there.
async fn others(host: &Shared, from: &Caller) -> Result<(String, Vec<Known>), Failure> {
    let main = main(host).await?;
    let rows = host.persist(|db| db.projects(false).map_err(|_| unavailable()));
    let rows = rows.await?;
    let mut all = rows.iter().filter_map(known).collect::<Vec<_>>();
    let own = all.iter().position(|own| from.row["project_id"] == *own.id);
    let name = match own {
        Some(at) => all.remove(at).name,
        None => label(Path::new(
            from.row["directory"].as_str().unwrap_or_default(),
        )),
    };
    all.retain(|own| {
        let open = main.places.open.is_some() || main.opened(Some(&own.directory)).is_some();
        open && own.directory.is_dir()
    });
    Ok((name, all))
}

async fn sender(host: &Shared, sid: &str) -> Result<Caller, Halt> {
    let from = caller(host, sid).await?;
    if from.limit.is_some() {
        return refused("This subagent can't reach other projects. Report the result instead.");
    }
    Ok(from)
}

async fn projects(host: &Shared, sid: &str) -> Result<Value, Halt> {
    let from = sender(host, sid).await?;
    let (_, all) = others(host, &from).await?;
    let all = all.iter();
    let all = all.map(|own| json!({"name":own.name,"directory":own.directory}));
    Ok(json!({"projects":all.collect::<Vec<_>>()}))
}

/// Adds a prompt to a conversation of any folder and wakes it.
async fn send(
    host: &Shared,
    sid: &str,
    mid: String,
    text: &str,
    metadata: Value,
    delivery: &'static str,
) -> Result<(), Failure> {
    let host = main(host).await?.owner(sid).await?;
    let (sid, payload) = (sid.to_owned(), json!({"text":text,"metadata":metadata}));
    host.active().await;
    // Once an admission starts, stopping the caller must not lose the wake.
    let work = tokio::spawn(async move {
        let mut state = host.live()?.lock().await;
        interactive::admit(&mut state, &host, sid, mid, payload, delivery.into(), None).await
    });
    work.await.map_err(|_| unavailable())?.map(|_| ())
}

fn fresh(prefix: &str) -> Result<String, Failure> {
    id(prefix).map_err(|_| unavailable())
}

#[derive(Deserialize)]
struct Letter {
    #[serde(default)]
    project: String,
    text: String,
}

async fn message(host: &Shared, sid: &str, mid: &str, call: &Call) -> Result<Value, Halt> {
    let Letter { project, text } = read(call)?;
    let from = sender(host, sid).await?;
    // Subagents inherit this mark, so a received message can never set off a chain between projects.
    if from.row["metadata"][INBOX] == true {
        return refused(
            "This conversation only answers other projects. Use opencode.project.reply.",
        );
    }
    let rules = from.row["permission"].as_array();
    if rules.is_some_and(|rules| !rules.is_empty()) {
        return refused("A conversation with restricted permissions can't contact other projects.");
    }
    let (name, mut all) = others(host, &from).await?;
    if all.iter().any(|own| own.directory == Path::new(&project)) {
        all.retain(|own| own.directory == Path::new(&project));
    } else {
        all.retain(|own| own.name.to_lowercase() == project.to_lowercase());
    }
    let target = match &all[..] {
        [] => {
            return refused(format!(
                "No other project is named {}. Check opencode.project.list.",
                json!(project)
            ));
        }
        [one] => one,
        many => {
            let many = many.iter().map(|own| own.directory.to_string_lossy());
            return refused(format!(
                "Several projects have this name. Use a directory: {}",
                many.collect::<Vec<_>>().join(", ")
            ));
        }
    };
    let place = [target.directory.to_string_lossy().into_owned()];
    let wanted = Wanted {
        action: ACTION,
        resources: &place,
        save: &place,
        metadata: &json!({"input":{"message":text}}),
    };
    approve(host, sid, mid, call, &wanted).await?;
    let key = target.id.clone();
    let inbox = host.persist(move |db| db.project_inbox(&key).map_err(|_| unavailable()));
    let inbox = match inbox.await? {
        Some(inbox) => inbox,
        None => {
            let there = main(host).await?.at(Some(&target.directory)).await?;
            let agent = there.setup.agents.usual().ok_or_else(unavailable)?;
            let about = json!({"metadata":{INBOX:true},"agent":agent.id});
            let model = row(host, from.root()).await?["model"].take();
            let inbox = fresh("ses")?;
            interactive::open(&there, inbox.clone(), "Messages".into(), model, about).await?;
            inbox
        }
    };
    // The user must not mistake this for a message of their own.
    let text = format!("[{name}] {text}");
    let about = json!({"sessionOrigin":{"sessionID":from.root()},
        "projectMessage":{"kind":"request","project":name}});
    send(host, &inbox, fresh("msg")?, &text, about, "queue").await?;
    Ok(json!({"project":target.name,"sessionID":inbox}))
}

async fn reply(host: &Shared, sid: &str, call: &Call) -> Result<Value, Halt> {
    let Letter { text, .. } = read(call)?;
    let from = sender(host, sid).await?;
    let root = from.root().to_owned();
    let marked = row(host, &root).await?["metadata"][INBOX] == true;
    let owner = root.clone();
    let received = host.persist(move |db| {
        let found = marked.then(|| db.project_request(&owner));
        found.transpose().map_err(|_| unavailable())
    });
    let Some((received, target)) = received.await?.flatten() else {
        return refused("There is no message from another project to answer here.");
    };
    // One name per received message, so it can only ever be answered once.
    let digest = Sha256::digest(format!("project-reply:{received}"));
    let digest = digest.iter().map(|byte| format!("{byte:02x}"));
    let mid = format!("msg_{}", &digest.collect::<String>()[..26]);
    let (there, own) = (target.clone(), mid.clone());
    let answered =
        host.persist(move |db| db.holds_message(&there, &own).map_err(|_| unavailable()));
    if answered.await? {
        return refused("This message was already answered.");
    }
    if !row(host, &target).await?["time_archived"].is_null() {
        return refused("The conversation that sent this message is archived.");
    }
    let (name, _) = others(host, &from).await?;
    let text = format!("[{name}] {text}");
    let about = json!({"sessionOrigin":{"sessionID":root},
        "projectMessage":{"kind":"reply","project":name}});
    send(host, &target, mid, &text, about, "queue").await?;
    Ok(json!({"sent":true}))
}

async fn reaching(host: &Shared, sid: &str) -> Result<Caller, Halt> {
    let from = caller(host, sid).await?;
    if let Some(limit) = from.limit {
        return refused(format!(
            "Subagent depth limit reached ({limit}), so this session can't reach other sessions. Put the result in your final response instead."
        ));
    }
    Ok(from)
}

async fn receipt(host: &Shared, sid: &str, mid: String) -> Result<Value, Failure> {
    let (owner, own) = (sid.to_owned(), mid.clone());
    let found = host.persist(move |db| db.receipt(&owner, &own).map_err(|_| unavailable()));
    let status = found.await?.map(|own| own.status);
    let status = status.as_deref().unwrap_or("unconfirmed");
    Ok(json!({"messageID":mid,"status":status,"delivered":status == "delivered"}))
}

#[derive(Deserialize)]
struct Creation {
    title: Option<String>,
    directory: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    prompt: Option<String>,
}

async fn create(host: &Shared, sid: &str, call: &Call) -> Result<Value, Halt> {
    let input = read::<Creation>(call)?;
    let from = reaching(host, sid).await?;
    let own = PathBuf::from(from.row["directory"].as_str().unwrap_or_default());
    let typed = input.directory.as_deref().map_or(".", str::trim);
    let home = std::env::home_dir().filter(|_| typed == "~" || typed.starts_with("~/"));
    let place = match home {
        Some(home) => home.join(typed[1..].trim_start_matches('/')),
        None => own.join(typed),
    };
    if files::clean(&place) != files::clean(&own) || !from.row["time_archived"].is_null() {
        return refused("Create a session in the current active project folder.");
    }
    if !own.is_dir() {
        return refused(format!("Directory does not exist: {}", own.display()));
    }
    let agents = &host.setup.agents;
    let agent = match &input.agent {
        Some(id) => agents.find(id).filter(|agent| agent.selectable()),
        None => agents.usual(),
    };
    let Some(agent) = agent else {
        let name = input.agent.as_deref().unwrap_or("default");
        return refused(format!("Agent {name} can't run a session."));
    };
    let model = agents::choose(host, input.model, None).await?;
    let model = model.unwrap_or_else(|| from.row["model"].clone());
    let mut about = json!({"agent":agent.id});
    // A conversation with fewer rights cannot make one that has them all.
    if !from.row["permission"].is_null() {
        about["permissions"] = from.row["permission"].clone();
    }
    let child = fresh("ses")?;
    let title = input.title.unwrap_or_default();
    interactive::open(host, child.clone(), title, model, about).await?;
    let mut made = json!({"sessionID":child,"directory":own});
    if let Some(text) = input.prompt {
        let mid = fresh("msg")?;
        let about = json!({"sessionOrigin":{"sessionID":sid}});
        send(host, &child, mid.clone(), &text, about, "steer").await?;
        made["receipt"] = receipt(host, sid, mid).await?;
    }
    Ok(made)
}

#[derive(Deserialize)]
struct Note {
    #[serde(rename = "sessionID")]
    session: String,
    text: String,
    queue: Option<bool>,
}

async fn prompt(host: &Shared, sid: &str, call: &Call) -> Result<Value, Halt> {
    let input = read::<Note>(call)?;
    let from = reaching(host, sid).await?;
    let target = row(host, &input.session).await?;
    if !near(&from.row, &target) {
        return refused(OUTSIDE);
    }
    let delivery = match input.queue {
        Some(false) => "steer",
        _ => "queue",
    };
    let (mid, about) = (fresh("msg")?, json!({"sessionOrigin":{"sessionID":sid}}));
    send(
        host,
        &input.session,
        mid.clone(),
        &input.text,
        about,
        delivery,
    )
    .await?;
    Ok(receipt(host, sid, mid).await?)
}

#[derive(Deserialize)]
struct Sent {
    #[serde(rename = "messageID")]
    message: String,
}

async fn check(host: &Shared, sid: &str, call: &Call) -> Result<Value, Halt> {
    let input = read::<Sent>(call)?;
    reaching(host, sid).await?;
    Ok(receipt(host, sid, input.message).await?)
}

async fn team(host: &Shared, sid: &str) -> Result<Value, Halt> {
    let owner = sid.to_owned();
    let found = host.persist(move |db| db.team(&owner, TEAM + 1).map_err(|_| unavailable()));
    let mut found = found.await?;
    let next = (found.len() > TEAM).then_some(TEAM);
    found.truncate(TEAM);
    Ok(json!({"next":next,"sessions":found}))
}

#[derive(Deserialize)]
struct Aim {
    #[serde(rename = "sessionID")]
    session: String,
}

async fn interrupt(host: &Shared, sid: &str, call: &Call) -> Result<Value, Halt> {
    let Aim { session } = read(call)?;
    let from = caller(host, sid).await?;
    let target = row(host, &session).await?;
    if !near(&from.row, &target) {
        return refused(OUTSIDE);
    }
    // Stopping a conversation this one works for would stop this call too.
    if from.ancestors.contains(&session) {
        return refused("A session can't interrupt itself or a session above it");
    }
    // It must not stay half stopped because the caller was.
    let (host, sid, owner) = (host.clone(), sid.to_owned(), session.clone());
    let work = tokio::spawn(async move { stop(&host, &sid, &owner).await });
    work.await.map_err(|_| unavailable())??;
    Ok(format!("Interrupted session {session}.").into())
}

/// A conversation and those that work for it, without what is not near the caller.
fn family(db: &Store, sid: &str, owner: &str) -> Result<Vec<String>, Failure> {
    let row = |sid: &str| {
        let row = db.session(sid).map_err(|_| unavailable())?;
        row.ok_or_else(unavailable)
    };
    let from = row(sid)?;
    let mut kept = vec![owner.to_owned()];
    for kin in db.family(owner).map_err(|_| unavailable())?.iter().skip(1) {
        let below = kin.parent.as_ref().is_some_and(|own| kept.contains(own));
        if below && near(&from, &row(&kin.id)?) {
            kept.push(kin.id.clone());
        }
    }
    Ok(kept)
}

/// Stops the commands and the work of a family. Nobody but the one above it is told.
async fn stop(host: &Shared, sid: &str, owner: &str) -> Result<(), Failure> {
    let main = main(host).await?;
    let mut hosts = main.others();
    hosts.push(main);
    let mut stopped = HashSet::new();
    // What still worked may have started something, so it is looked at again once it rests.
    for _ in 0..50 {
        let mut state = host.live()?.lock().await;
        let (from, top) = (sid.to_owned(), owner.to_owned());
        let family = host.persist(move |db| family(db, &from, &top)).await?;
        let mut rest = true;
        for own in &family {
            rest &= !host.works.leave(own);
            for host in &hosts {
                rest &= !host.shells.leave(own);
            }
            if state.runs(own) {
                // One that runs again was given something else to do, which goes on.
                if stopped.insert(own.clone()) {
                    state.cut(own, own != owner);
                }
                rest = false;
            }
        }
        if rest {
            return Ok(());
        }
        drop(state);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

#[derive(Deserialize)]
struct Title {
    #[serde(rename = "sessionID")]
    session: Option<String>,
    title: String,
}

async fn rename(host: &Shared, sid: &str, call: &Call) -> Result<Value, Halt> {
    let input = read::<Title>(call)?;
    if input.session.is_some_and(|own| own != sid) {
        return refused("Only the current session can be renamed by its agent.");
    }
    let title = input.title.trim();
    if title.is_empty() {
        return refused("Session title must not be empty");
    }
    if title.len() > 8192 {
        return refused("Session title is too long");
    }
    let patch = json!({"title":title});
    edits::write(host.clone(), sid.to_owned(), patch).await?;
    Ok(json!({"sessionID":sid,"title":title}))
}

#[derive(Deserialize)]
struct Search {
    query: Option<String>,
    provider: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    all: bool,
    limit: Option<f64>,
    offset: Option<f64>,
}

async fn models(host: &Shared, sid: &str, call: &Call) -> Result<Value, Halt> {
    let input = read::<Search>(call)?;
    let offset = input.offset.unwrap_or(0.0) as usize;
    let limit = input.limit.unwrap_or(20.0) as usize;
    let own = row(host, sid).await?["model"]["providerID"].take();
    let names = super::accounts::catalog(host).await?;
    let name = |id: &str| names.get(id).and_then(|own| own["name"].as_str());
    let query = input.query.unwrap_or_default().to_lowercase();
    let terms = query.split_whitespace().collect::<Vec<_>>();
    let mut found = Vec::new();
    let mut check = |provider: &str, id: &str, variants: Vec<String>, model: Value| {
        let label = name(provider).map(str::to_lowercase);
        let wanted = input.provider.as_ref().map(|own| own.to_lowercase());
        let text = format!("{provider}/{id} {}", model["name"].as_str().unwrap_or(""));
        let text = text.to_lowercase();
        if wanted.is_none_or(|own| own == provider.to_lowercase() || Some(own) == label)
            && terms.iter().all(|term| text.contains(term))
        {
            found.push((provider.to_owned(), id.to_owned(), variants, model));
        }
    };
    let kind = input.kind.as_deref().unwrap_or("chat");
    if let Some(kind) = studio::Kind::named(kind) {
        for own in super::connect::makers(host).await? {
            if own.kind == kind {
                check(&own.provider, &own.id, vec![], own.describe());
            }
        }
    } else {
        for entry in super::connect::ready(host).await? {
            // One without a catalog entry can still be named.
            let model = match entry.catalog {
                Some(_) => super::desktop::model(host, &entry)?,
                None => json!({"name":entry.id,"cost":[],"status":"active"}),
            };
            check(&entry.provider, &entry.id, entry.efforts.clone(), model);
        }
    }
    let released = |model: &Value| model["time"]["released"].as_i64().unwrap_or_default();
    found.sort_by_cached_key(|(provider, _, _, model)| {
        let other = own != **provider;
        (other, provider.clone(), -released(model))
    });
    // When browsing, hide older versions only: those of the same day, like free and paid ones, stay. A
    // search lists every match, so a version the user names is never hidden.
    if !input.all && terms.is_empty() {
        let mut newest = HashMap::new();
        found.retain(|(provider, _, _, model)| {
            let Some(family) = model["family"].as_str() else {
                return true;
            };
            let key = (provider.clone(), family.to_owned());
            *newest.entry(key).or_insert(released(model)) == released(model)
        });
    }
    let total = found.len();
    let mut groups = Vec::<Value>::new();
    for (provider, id, variants, model) in found.into_iter().skip(offset).take(limit) {
        let own = json!({"id":format!("{provider}/{id}"),"name":model["name"],
            "released":released(&model),"variants":variants,"cost":model["cost"],
            "status":model["status"]});
        match groups.last_mut().filter(|own| own["id"] == *provider) {
            Some(Value::Object(group)) => {
                if let Some(Value::Array(models)) = group.get_mut("models") {
                    models.push(own);
                }
            }
            _ => {
                let id = &provider;
                groups.push(json!({"id":id,"name":name(id).unwrap_or(id),"models":[own]}));
            }
        }
    }
    let next = (offset + limit < total).then_some(offset + limit);
    Ok(json!({"total":total,"next":next,"providers":groups}))
}
