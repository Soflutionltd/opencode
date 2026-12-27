//! What the user starts by its name, such as `/review`: a prompt written in advance. Behaves as
//! `packages/core/src/command.ts` and the plugins that fill it do.
use super::{
    Failure, Reply, Shared, agents,
    builtin::Halt,
    config::{Selection, markdown},
    goals, interactive, invalid,
    terminal::Scope,
    unavailable,
};
use arccode_server::conversation::id;
use arccode_tools::shell::Program;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use futures_util::{StreamExt, TryStreamExt, stream};
use indexmap::IndexMap;
use regex::{Captures, Regex};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Seek},
    path::{Path as Folder, PathBuf},
    process::Stdio,
    sync::{LazyLock, Mutex, PoisonError},
};

const TEXT: usize = 1024 * 1024;
const AUTOMATION: &str = "Manage this project's automations.\n\nRequest: $ARGUMENTS\n\nUse `automation_create` to add one, and `automation_list`, `automation_update`, `automation_pause`, `automation_resume` or `automation_delete` to manage them (find ids with `automation_list`). Their descriptions explain triggers and actions. If the request is empty, list the automations with their name, trigger, status and next run.\n\nReply in one line: what changed and when it runs.";

/// A command as configured.
#[derive(Deserialize, Clone)]
pub struct Command {
    template: String,
    description: Option<String>,
    agent: Option<String>,
    model: Option<Selection>,
    /// Whether a subagent does the work. The agent's own mode says so otherwise.
    subagent: Option<bool>,
    /// The former name of `subagent`.
    subtask: Option<bool>,
    /// Set when it comes from a plugin: its scripts are not run before the model asks to.
    #[serde(skip)]
    foreign: bool,
}

/// The form of `command`, whose model is left out when it cannot be read.
#[derive(Deserialize)]
struct Older {
    template: String,
    description: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    variant: Option<String>,
    subtask: Option<bool>,
}

pub fn legacy(text: &str) -> Option<Command> {
    let older = serde_json::from_str::<Older>(text).ok()?;
    Some(Command {
        template: older.template,
        description: older.description,
        agent: older.agent,
        model: older
            .model
            .and_then(|model| Selection::named(&model, older.variant)),
        subagent: older.subtask,
        subtask: None,
        foreign: false,
    })
}

/// Where commands are described. A later one replaces another of the same name.
pub enum Source {
    Listed(String, Box<Command>),
    /// A configuration folder, with a file for each in `command` and `commands`.
    Folder(PathBuf),
    /// The folder of a plugin, whose commands start with its name.
    Plugin(String, PathBuf),
}

/// The commands of a plugin say what to do, not with which model.
fn borrowed(plugin: &str, folder: &Folder, path: &Folder) -> Option<(String, Command)> {
    let text = fs::read_to_string(path).ok()?;
    let (fields, template) = markdown::parse(&text)?;
    let about = fields
        .get("description")
        .and_then(yaml_serde::Value::as_str);
    let inner = path.strip_prefix(folder.join("commands")).ok()?;
    let inner = inner.with_extension("").to_string_lossy().replace('/', ":");
    let command = Command {
        template: template.trim().to_owned(),
        description: about.map(str::to_owned),
        agent: None,
        model: None,
        subagent: None,
        subtask: None,
        foreign: true,
    };
    Some((format!("{plugin}:{inner}"), command))
}

fn describe(folder: &Folder, path: &Folder) -> Option<(String, Command)> {
    let text = fs::read_to_string(path).ok()?;
    let (mut fields, template) = markdown::parse(&text)?;
    fields.insert("template".into(), template.trim().into());
    let command = serde_json::to_string(&fields).ok()?;
    let command = serde_json::from_str(&command).ok()?;
    let mut parts = path.strip_prefix(folder).ok()?.components();
    parts.next();
    let name = parts.as_path().with_extension("");
    Some((name.to_string_lossy().into_owned(), command))
}

#[derive(Default)]
pub struct Commands {
    sources: Vec<Source>,
    /// Files already said to be wrong.
    ignored: Mutex<BTreeSet<PathBuf>>,
    /// The last list, to say when it changes.
    last: Mutex<Option<Vec<Value>>>,
}

impl Commands {
    pub fn new(sources: Vec<Source>) -> Self {
        Self {
            sources,
            ..Self::default()
        }
    }

    /// Reads the files again.
    fn configured(&self) -> Vec<(String, Command)> {
        let mut found = Vec::new();
        for source in &self.sources {
            let folder = match source {
                Source::Folder(folder) => folder,
                Source::Plugin(name, folder) => {
                    let files = super::config::files(folder, "commands/**/*.md");
                    found.extend(files.iter().filter_map(|path| borrowed(name, folder, path)));
                    continue;
                }
                Source::Listed(name, command) => {
                    found.push((name.clone(), *command.clone()));
                    continue;
                }
            };
            for pattern in ["command/**/*.md", "commands/**/*.md"] {
                for path in super::config::files(folder, pattern) {
                    let command = describe(folder, &path);
                    let mut ignored = self.ignored.lock().unwrap_or_else(PoisonError::into_inner);
                    if command.is_some() {
                        ignored.remove(&path);
                    } else if ignored.insert(path.clone()) {
                        eprintln!("ArcCode configuration: ignored {}", path.display());
                    }
                    found.extend(command);
                }
            }
        }
        found
    }
}

enum Work {
    BuiltIn(&'static str),
    Goal,
    Configured(Box<Command>),
    /// A prompt of an MCP server.
    Served {
        server: String,
        prompt: Value,
    },
}

struct Known {
    about: Option<String>,
    work: Work,
}

fn plain(name: &str) -> String {
    let keep = |letter: char| letter.is_ascii_alphanumeric() || matches!(letter, '_' | '-');
    name.chars()
        .map(|letter| if keep(letter) { letter } else { '_' })
        .collect()
}

/// The commands of a project.
async fn known(host: &Shared) -> Result<IndexMap<String, Known>, Failure> {
    let owner = host.clone();
    let configured = tokio::task::spawn_blocking(move || owner.setup.commands.configured());
    let configured = configured.await.map_err(|_| unavailable())?;
    let mut found = IndexMap::new();
    for (name, about, template) in [
        (
            "init",
            "guided AGENTS.md setup",
            include_str!("../../texts/commands/initialize.txt"),
        ),
        (
            "review",
            "review changes [commit|branch|pr], defaults to uncommitted",
            include_str!("../../texts/commands/review.txt"),
        ),
        (
            "debug",
            "find the cause of a bug from temporary logs, fix it and remove them",
            include_str!("../../texts/commands/debug.txt"),
        ),
        (
            "automation",
            "create an automation, or list, update, pause, resume and delete this project's automations",
            AUTOMATION,
        ),
    ] {
        if name == "automation" && !(host.setup.automations && host.tools.is_some()) {
            continue;
        }
        let known = Known {
            about: Some(about.into()),
            work: Work::BuiltIn(template),
        };
        found.insert(name.to_owned(), known);
    }
    let goal = Known {
        about: Some(goals::ABOUT.into()),
        work: Work::Goal,
    };
    found.insert(goals::NAME.to_owned(), goal);
    let served = host.mcp.iter().flat_map(|servers| servers.prompts());
    for (server, prompt) in served {
        let own = prompt["name"].as_str().unwrap_or_default();
        let known = Known {
            about: prompt["description"].as_str().map(str::to_owned),
            work: Work::Served {
                server: server.clone(),
                prompt: prompt.clone(),
            },
        };
        found.insert(format!("{}:{}", plain(&server), plain(own)), known);
    }
    for (name, command) in configured {
        let known = Known {
            about: command.description.clone(),
            work: Work::Configured(Box::new(command)),
        };
        found.insert(name, known);
    }
    Ok(found)
}

/// What clients show, saying so when it changed since they asked.
pub async fn all(host: &Shared) -> Result<Vec<Value>, Failure> {
    let known = known(host).await?;
    let shown = known.iter().map(|(name, command)| {
        let mut info = json!({"name":name});
        if let Some(about) = &command.about {
            info["description"] = json!(about);
        }
        info
    });
    let shown = shown.collect::<Vec<_>>();
    let mut last = host.setup.commands.last.lock();
    let last = last.as_deref_mut();
    let before = last.map_or(None, |last| last.replace(shown.clone()));
    if before.is_some_and(|before| before != shown) {
        host.feed.send("command.updated", &json!({}));
    }
    Ok(shown)
}

pub async fn list(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    Ok(Json(
        json!({"location":host.location(),"data":all(&host).await?}),
    ))
}

static ARGUMENTS: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(?i)\[Image\s+\d+\]|"[^"]*"|'[^']*'|[^\s"']+"#).ok());
static PLACES: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\$(?:ARGUMENTS|([1-9][0-9]*))").ok());
static SCRIPTS: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new("!`([^`]+)`").ok());

/// The arguments, where quoted text and `[Image 1]` are one.
fn arguments(input: &str) -> Vec<&str> {
    let found = ARGUMENTS.iter().flat_map(|regex| regex.find_iter(input));
    let trimmed = found.map(|found| {
        let text = found.as_str();
        let text = text.strip_prefix(['"', '\'']).unwrap_or(text);
        text.strip_suffix(['"', '\'']).unwrap_or(text)
    });
    trimmed.collect()
}

/// A template with the arguments in their places. The last place takes all that are left, and
/// without any the arguments come after the text.
fn fill(template: &str, input: &str) -> String {
    let given = arguments(input);
    let Some(places) = &*PLACES else {
        return template.trim().to_owned();
    };
    let place = |found: &Captures| {
        let place = found.get(1)?.as_str();
        // One too large to count is past every argument.
        Some(place.parse().unwrap_or(usize::MAX))
    };
    let found = places.captures_iter(template).map(|found| place(&found));
    let found = found.collect::<Vec<_>>();
    let last = found.iter().flatten().max().copied();
    let text = places.replace_all(template, |found: &Captures| match place(found) {
        None => input.to_owned(),
        Some(place) if place > given.len() => String::new(),
        Some(place) if Some(place) == last => given[place - 1..].join(" "),
        Some(place) => given[place - 1].to_owned(),
    });
    if found.is_empty() && !input.trim().is_empty() {
        return format!("{text}\n\n{input}").trim().to_owned();
    }
    text.trim().to_owned()
}

/// Runs one script and returns all it wrote.
async fn output(directory: PathBuf, script: String) -> Result<String, String> {
    let work = async {
        let program = Program::find();
        // One file for both, so that they stay in order.
        let mut file = tempfile::tempfile()?;
        tokio::process::Command::new(program.path())
            .args(program.arguments(&script))
            .current_dir(directory)
            .stdin(Stdio::null())
            .stdout(file.try_clone()?)
            .stderr(file.try_clone()?)
            .kill_on_drop(true)
            .status()
            .await?;
        let mut bytes = Vec::new();
        file.rewind()?;
        file.take(TEXT as u64 + 1).read_to_end(&mut bytes)?;
        Ok::<_, std::io::Error>(String::from_utf8_lossy(&bytes).into_owned())
    };
    let done = work.await;
    done.map_err(|error| format!("Shell interpolation failed for {}: {error}", json!(script)))
}

/// Replaces each script written as !`script` with what it says.
async fn interpolate(host: &Shared, text: String) -> Result<String, String> {
    let found = SCRIPTS.iter().flat_map(|regex| regex.captures_iter(&text));
    let scripts = found.filter_map(|found| Some((found.get(0)?.range(), found.get(1)?.as_str())));
    let scripts = scripts.collect::<Vec<_>>();
    if scripts.is_empty() {
        return Ok(text);
    }
    let mut outputs = Vec::with_capacity(scripts.len());
    for (_, script) in &scripts {
        outputs.push(output(host.feed.directory.clone(), (*script).to_owned()));
    }
    let outputs = stream::iter(outputs).buffered(2).try_collect::<Vec<_>>();
    let outputs = outputs.await?;
    let (mut filled, mut from) = (String::new(), 0);
    for ((range, _), output) in scripts.iter().zip(outputs) {
        filled.push_str(&text[from..range.start]);
        filled.push_str(&output);
        from = range.end;
    }
    filled.push_str(&text[from..]);
    Ok(filled)
}

/// The text of a built-in command.
fn built_in(host: &Shared, template: &str, input: &str) -> String {
    let directory = &host.feed.directory;
    let root = directory
        .ancestors()
        .find(|path| path.join(".git").exists());
    let root = root.unwrap_or(directory).to_string_lossy();
    let (template, input) = (template.replacen("${path}", &root, 1), input.trim());
    if template.contains("$ARGUMENTS") {
        return template.replace("$ARGUMENTS", input);
    }
    format!("{template}\n\n{input}").trim_end().to_owned()
}

/// The text an MCP server gives for one of its prompts.
async fn served(
    host: &Shared,
    name: &str,
    (server, prompt): (&str, &Value),
    input: &str,
) -> Result<String, String> {
    let given = arguments(input);
    let own = prompt["name"].as_str().unwrap_or_default();
    let declared = prompt["arguments"].as_array().map(Vec::as_slice);
    let declared = declared.unwrap_or_default().iter();
    let declared = declared.map(|item| {
        let own = item["name"].as_str().unwrap_or_default();
        (own, item["required"] == true)
    });
    let declared = declared.collect::<Vec<_>>();
    let missing = declared.iter().skip(given.len());
    let missing = missing.filter(|(_, required)| *required);
    let missing = missing.map(|(name, _)| *name).collect::<Vec<_>>();
    if !missing.is_empty() {
        let usage = declared.iter().map(|(name, required)| match required {
            true => format!(" <{name}>"),
            false => format!(" [{name}]"),
        });
        return Err(format!(
            "/{name} needs {}. Usage: /{name}{}",
            missing.join(", "),
            usage.collect::<String>()
        ));
    }
    let filled = declared.iter().zip(given);
    let filled = filled.map(|((name, _), value)| ((*name).to_owned(), json!(value)));
    let servers = host.mcp.as_ref().ok_or("No MCP server is connected")?;
    let reply = servers.prompt(server, own, filled.collect()).await;
    let reply = reply.map_err(|error| format!("MCP prompt {server}:{own} failed: {error}"))?;
    let messages = reply["messages"].as_array().into_iter().flatten();
    // Pictures and other files have no text to send.
    let texts = messages.map(|message| {
        let content = &message["content"];
        let text = match content["type"].as_str() {
            Some("resource") => &content["resource"]["text"],
            _ => &content["text"],
        };
        text.as_str().unwrap_or_default()
    });
    Ok(texts.collect::<Vec<_>>().join("\n").trim().to_owned())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    name: String,
    text: String,
    #[serde(default)]
    files: Vec<super::attach::File>,
    #[serde(default)]
    agents: Vec<super::attach::Named>,
    #[serde(default)]
    skills: Vec<super::skills::Named>,
    delivery: Option<String>,
}

/// Runs a command in a conversation. Most send a prompt, and this returns before it is answered.
pub async fn run(
    State(host): State<Shared>,
    Path(sid): Path<String>,
    Json(input): Json<Input>,
) -> Result<StatusCode, Failure> {
    host.live()?;
    let host = host.owner(&sid).await?;
    let name = input.name.clone();
    let Some(command) = known(&host).await?.swap_remove(&name) else {
        let message = format!("Command not found: {name}");
        return Err(Failure(
            StatusCode::NOT_FOUND,
            json!({"_tag":"CommandNotFoundError","command":name,"message":message}),
        ));
    };
    let reason = match execute(&host, sid, command, input).await {
        Ok(()) => return Ok(StatusCode::NO_CONTENT),
        Err(Halt::Refused(reason)) => reason,
        Err(Halt::Ended(Failure(_, body))) => {
            let reason = body["message"].as_str();
            reason.unwrap_or("Command execution failed").to_owned()
        }
    };
    Err(Failure(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"_tag":"CommandExecutionError","command":name,"message":reason}),
    ))
}

async fn execute(host: &Shared, sid: String, command: Known, input: Input) -> Result<(), Halt> {
    let delivery = input.delivery.unwrap_or_else(|| "steer".into());
    if !matches!(delivery.as_str(), "steer" | "queue") {
        return Err(invalid().into());
    }
    let (mut agent, mut model, mut apart) = (None, None, false);
    let mut text = match &command.work {
        Work::Goal => {
            let asked = goals::Asked {
                text: input.text,
                files: input.files,
                agents: input.agents,
                skills: input.skills,
                delivery,
            };
            return goals::command(host, sid, asked).await;
        }
        Work::BuiltIn(template) => built_in(host, template, &input.text),
        Work::Served { server, prompt } => {
            let text = served(host, &input.name, (server, prompt), &input.text).await;
            text.map_err(Halt::Refused)?
        }
        Work::Configured(own) => {
            if let Some(name) = &own.agent {
                let unknown = || Halt::Refused(format!("Agent not found: {name}"));
                agent = Some(host.setup.agents.find(name).ok_or_else(unknown)?);
            }
            let usual = agent.as_ref().and_then(|agent| agent.model.clone());
            model = own.model.clone().or(usual);
            let usual = || agent.as_ref().is_some_and(|agent| agent.subordinate());
            apart = own.subagent.or(own.subtask).unwrap_or_else(usual);
            let text = fill(&own.template, &input.text);
            match (own.foreign, &*SCRIPTS) {
                (true, Some(scripts)) => {
                    let told = "`$1` (run this command first, and use what it says)";
                    scripts.replace_all(&text, told).into_owned()
                }
                _ => interpolate(host, text).await.map_err(Halt::Refused)?,
            }
        }
    };
    if text.is_empty() && input.files.is_empty() && input.skills.is_empty() {
        return Err(Halt::Refused("The command has nothing to say".into()));
    }
    if text.len() > TEXT {
        return Err(Halt::Refused("The command says too much".into()));
    }
    if apart {
        text = format!("{}\n{text}", agents::SPAWNED);
    }
    let payload = interactive::compose(host, text, input.files, input.agents, input.skills);
    let payload = payload.await?;
    let host = host.clone();
    // As for a prompt, losing the client must not lose the wake.
    let work = tokio::spawn(async move {
        if apart {
            let title = command.about.unwrap_or(input.name);
            return agents::delegate(&host, &sid, agent, title, model, payload).await;
        }
        let model = agents::choose(&host, None, model.as_ref()).await?;
        if agent.is_some() || model.is_some() {
            let agent = agent.map(|agent| agent.id.clone());
            agents::switch(&host, &sid, agent, model).await?;
        }
        let mut state = host.live()?.lock().await;
        let mid = id("msg").map_err(|_| unavailable())?;
        interactive::admit(&mut state, &host, sid, mid, payload, delivery.into()).await?;
        Ok(())
    });
    work.await.map_err(|_| unavailable())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_take_their_places() {
        for (template, input, expected) in [
            ("Explain $ARGUMENTS.", "$&", "Explain $&."),
            ("Explain $1.", "\"$$\"", "Explain $$."),
            ("Explain.", "$1", "Explain.\n\n$1"),
            ("Explain $ARGUMENTS.", "\"a b\"", "Explain \"a b\"."),
            (
                "First $1. Rest $2.",
                "\"alpha beta\" gamma delta",
                "First alpha beta. Rest gamma delta.",
            ),
            (
                "Run '{print $0}'.",
                "app.log",
                "Run '{print $0}'.\n\napp.log",
            ),
            (
                "First $1. Rest $2.",
                "\"$ARGUMENTS\" tail",
                "First $ARGUMENTS. Rest tail.",
            ),
            ("$1 and $3.", "one", "one and ."),
            ("$99999999999999999999999", "one", ""),
            ("Only.", " ", "Only."),
        ] {
            assert_eq!(fill(template, input), expected, "{template} {input}");
        }
        assert_eq!(
            arguments("a \"b c\" [Image 1] d'e f' \"open"),
            ["a", "b c", "[Image 1]", "d", "e f", "open"]
        );
    }

    #[test]
    fn files_are_read_again_and_replace_what_is_written_before() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write(
            "commands/review.md",
            "---\ndescription: File\nmodel: a/b\nvariant: high\nsubtask: true\n---\nReview files\n",
        );
        write("commands/nested/docs.md", "Write docs");
        write("command/bad.md", "---\ndescription: [a]\n---\nBad");
        let inline = legacy(r#"{"template":"Inline","model":"nothing"}"#).unwrap();
        let commands = Commands::new(vec![
            Source::Listed("review".into(), Box::new(inline)),
            Source::Folder(root.to_owned()),
        ]);
        let found = commands.configured();
        let names = found.iter().map(|(name, _)| name.as_str());
        assert_eq!(
            names.collect::<Vec<_>>(),
            ["review", "nested/docs", "review"]
        );
        assert!(found[0].1.model.is_none());
        let review = &found[2].1;
        assert_eq!(review.template, "Review files");
        assert_eq!(review.model.as_ref().unwrap().model, "b");
        assert_eq!((review.subagent, review.subtask), (None, Some(true)));
        write("commands/nested/docs.md", "Again");
        assert_eq!(commands.configured()[1].1.template, "Again");
    }
}
