//! Shell commands: what a call may do before it runs, and what the model reads once it has. The host
//! runs the command, since that outlives the call when it moves to the background.
mod output;
mod parse;
mod pattern;
mod scan;

pub use output::{Shown, fits, page, show};

use crate::{
    Ask, Failure,
    path::{Kind, Root, external, show as shown},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env,
    path::{Path, PathBuf},
};

pub const NAME: &str = "shell";
const TIMEOUT: u64 = 2 * 60 * 1000;
const MAX_TIMEOUT: u64 = 10 * 60 * 1000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    command: String,
    workdir: Option<String>,
    timeout: Option<u64>,
    #[serde(default)]
    background: bool,
    #[serde(default)]
    outside: bool,
}

pub struct Request {
    pub command: String,
    pub directory: PathBuf,
    pub program: Program,
    /// Milliseconds. It moves a foreground command to the background, and stops a background one.
    pub timeout: Option<u64>,
    pub background: bool,
    /// Every approval this command needs before it starts.
    pub asks: Vec<Ask>,
    /// Why the script could not be split into commands. A rule that denies some of them cannot be
    /// checked then.
    pub opaque: Option<&'static str>,
    /// Whether it asks to run like any other where commands are held back.
    pub outside: bool,
    /// What runs the program, to hold it back.
    pub around: Vec<String>,
}

/// The shell that runs commands.
#[derive(Clone)]
pub struct Program(PathBuf);

impl Program {
    /// The user's own, unless its syntax is not the one models write.
    pub fn find() -> Self {
        let named = env::var_os("SHELL").map(Self::from_path).filter(|shell| {
            shell.0.is_absolute()
                && shell.0.is_file()
                && !matches!(shell.name().as_str(), "fish" | "nu")
        });
        let known = |path: &str| Path::new(path).is_file().then(|| Self(path.into()));
        named
            .or_else(|| {
                if cfg!(target_os = "macos") {
                    return known("/bin/zsh");
                }
                env::split_paths(&env::var_os("PATH").unwrap_or_default())
                    .map(|folder| folder.join("bash"))
                    .find(|path| path.is_absolute() && path.is_file())
                    .map(Self)
                    .or_else(|| known("/bin/bash"))
            })
            .unwrap_or_else(|| Self("/bin/sh".into()))
    }

    fn from_path(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    fn name(&self) -> String {
        let name = self.0.file_name().unwrap_or_default();
        name.to_string_lossy().to_lowercase()
    }

    pub fn arguments<'a>(&self, command: &'a str) -> Vec<&'a str> {
        // zsh aborts the whole line on an unmatched glob; pass it through literally as bash does.
        if self.name() == "zsh" {
            return vec!["+o", "nomatch", "-c", command];
        }
        vec!["-c", command]
    }
}

pub fn open(root: &Root, input: &Value) -> Result<Request, Failure> {
    let input: Input = crate::parse(input)?;
    if input.command.contains('\0') || input.command.trim().is_empty() {
        return Err("The command is empty or contains a null character".into());
    }
    let program = Program::find();
    let target = root.resolve(input.workdir.as_deref().unwrap_or("."), Kind::Directory);
    let parsed = parse::parse(
        &input.command,
        &program.name(),
        &target.absolute,
        root.home.as_deref(),
    );
    let ask = |action, resources, save, metadata| Ask {
        action,
        resources,
        save,
        metadata,
    };
    let about = || {
        let mut about = json!({"command":input.command});
        if target.absolute != root.directory {
            about["workdir"] = json!(shown(&target.absolute));
        }
        about
    };
    let (asks, opaque) = match parsed {
        Ok(parsed) => {
            let directories = parsed
                .directories
                .iter()
                .map(|named| root.resolve(&shown(&target.absolute.join(named)), Kind::Directory))
                .collect::<Vec<_>>();
            let mut asks = Vec::from_iter(external(
                &std::iter::once(&target)
                    .chain(&directories)
                    .collect::<Vec<_>>(),
            ));
            // Only a change of directory or variable has no command to approve.
            if !parsed.commands.is_empty() {
                asks.push(ask(NAME, parsed.commands, parsed.save, about()));
            }
            (asks, None)
        }
        // It may reach any directory, so only rules that allow every one of them settle it.
        Err(reason) => {
            let mut about = about();
            about["reason"] = json!(reason);
            let asks = vec![
                ask("external_directory", vec!["*".into()], vec![], json!({})),
                ask(NAME, vec![input.command.clone()], vec![], about),
            ];
            (asks, Some(reason))
        }
    };
    let requested = input.timeout.filter(|timeout| *timeout > 0);
    Ok(Request {
        command: input.command,
        directory: target.absolute,
        program,
        timeout: if input.background {
            requested
        } else {
            Some(requested.unwrap_or(TIMEOUT).min(MAX_TIMEOUT))
        },
        background: input.background,
        asks,
        opaque,
        outside: input.outside,
        around: vec![],
    })
}

impl Request {
    /// What the user runs: without approval, for as long as it takes.
    pub fn own(command: String, directory: PathBuf) -> Self {
        Self {
            command,
            directory,
            program: Program::find(),
            timeout: None,
            background: true,
            asks: vec![],
            opaque: None,
            outside: false,
            around: vec![],
        }
    }

    /// Checked after the approvals, so an unapproved path is not told apart from a missing one.
    pub fn check(&self) -> Result<(), Failure> {
        let place = shown(&self.directory);
        match std::fs::metadata(&self.directory) {
            Ok(info) if info.is_dir() => Ok(()),
            Ok(_) => Err(format!("Working directory is not a directory: {place}")),
            Err(_) => Err(format!("Working directory does not exist: {place}")),
        }
    }
}

/// How a model asks for a command to run like any other, where commands are held back.
pub fn held(definition: &mut Value) {
    let function = &mut definition["function"];
    function["parameters"]["properties"]["outside"] = json!({"type":"boolean","description":"Commands run in a protected space without asking the user: they can only change files of the project and the folder in TMPDIR, have no network (nor local servers), and cannot read files that hold secrets. Set to true to run this one outside of it, after the user agrees. Only do so when the command needs it, such as installing dependencies, pushing, or starting a server."});
}

pub fn definition() -> Value {
    let system = match env::consts::OS {
        "macos" => "macOS",
        "linux" => "Linux",
        other => other,
    };
    let about = format!(
        "Execute a shell command and return its output. Commands run on {system} using {}. Quote file paths containing spaces or special characters. Prefer dedicated tools over shell commands when possible. When output is large, the full result is saved to a file and a truncated preview is returned. Rely on automatic truncation unless filtering the output is more useful. Commands still running after their timeout move to the background. Background commands return immediately, and you will be notified when they complete. The current session ID is available in the OPENCODE_SESSION_ID environment variable.",
        Program::find().name()
    );
    json!({"type":"function","function":{"name":NAME,"description":about,"parameters":{
    "type":"object","required":["command"],"additionalProperties":false,"properties":{
        "command":{"type":"string","description":"Shell command string to execute"},
        "workdir":{"type":"string","description":"Working directory to execute the command in. Defaults to the project directory. When possible, avoid changing directories in the command and set the working directory here instead."},
        "timeout":{"type":"integer","minimum":0,"description":format!("Optional timeout in milliseconds. The foreground wait defaults to {TIMEOUT} and is capped at {MAX_TIMEOUT} (10 minutes). After that, the command moves to the background and you will be notified when it finishes. With background: true, an explicit timeout stops the command.")},
        "background":{"type":"boolean","description":"Run the command in the background and return immediately (useful for dev servers and long-running builds). You do not need to use '&' at the end of the command when using this parameter. You will be notified when it completes. DO NOT poll for completion."}
    }}}})
}
