//! Writes a plugin to start from.
use crate::{re, repo::Failed};
use std::{
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

const USAGE: &str = "Usage:
  scripts/new-plugin.sh <name> [--ts|--tsx|--js] [--dir <parent-dir>] [--force]

Options:
  --ts                 Generate a TypeScript plugin (init.ts, default)
  --tsx                Generate a zero-build TypeScript + JSX plugin (init.tsx)
  --js                 Generate a JavaScript plugin (init.js)
  --dir <parent-dir>   Parent directory to create <name>/ in (default: ./local-plugins)
  --force              Overwrite an existing plugin directory or shadow a built-in plugin id
  -h, --help           Show this help message

Examples:
  scripts/new-plugin.sh hello-demo
  scripts/new-plugin.sh hello-demo --tsx --dir ./my-plugins
  scripts/new-plugin.sh quick-note --js";

/// What the templates call the plugin.
const NAME: &str = "plugin-name";
const TITLE: &str = "Plugin Name";

#[derive(Clone, Copy)]
enum Language {
    Ts,
    Tsx,
    Js,
}

impl Language {
    fn end(self) -> &'static str {
        match self {
            Self::Ts => "ts",
            Self::Tsx => "tsx",
            Self::Js => "js",
        }
    }

    fn start(self) -> &'static str {
        match self {
            Self::Ts => include_str!("../templates/init.ts"),
            Self::Tsx => include_str!("../templates/init.tsx"),
            Self::Js => include_str!("../templates/init.js"),
        }
    }

    fn config(self) -> &'static str {
        match self {
            Self::Js => include_str!("../templates/tsconfig-js.json"),
            Self::Ts | Self::Tsx => include_str!("../templates/tsconfig.json"),
        }
    }
}

struct Wanted {
    name: String,
    language: Language,
    dir: PathBuf,
    force: bool,
}

/// What is asked, or nothing for the help.
fn read(args: &[String]) -> Result<Option<Wanted>, Failed> {
    let (mut name, mut language, mut force) = (None, Language::Ts, false);
    let (mut dir, mut from) = (PathBuf::from("local-plugins"), PathBuf::new());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--ts" => language = Language::Ts,
            "--tsx" => language = Language::Tsx,
            "--js" => language = Language::Js,
            "--force" => force = true,
            "--dir" => {
                let value = args.next().filter(|value| !value.starts_with('-'));
                dir = value.ok_or("missing value for --dir")?.into();
            }
            // The folder the script was called in, which moves to the workspace.
            "--from" => from = args.next().ok_or("missing value for --from")?.into(),
            _ if arg.starts_with("--dir=") => dir = arg["--dir=".len()..].into(),
            _ if arg.starts_with('-') => return Err(format!("unknown option: {arg}")),
            _ if name.is_none() => name = Some(arg.clone()),
            _ => return Err(format!("unexpected argument: {arg}")),
        }
    }
    if dir.as_os_str().is_empty() || dir.to_string_lossy().starts_with('-') {
        return Err("missing value for --dir".into());
    }
    let name = name.ok_or("missing plugin <name>")?;
    if name.len() > 64 {
        return Err(format!("plugin id \"{name}\" exceeds 64 characters"));
    }
    if !re!(r"^[a-z][a-z0-9]*(-[a-z0-9]+)*$").is_match(&name) {
        return Err(format!(
            "plugin id \"{name}\" must be lowercase kebab-case (^[a-z][a-z0-9-]*$, no trailing or repeated hyphens)"
        ));
    }
    Ok(Some(Wanted {
        name,
        language,
        dir: std::path::absolute(from.join(dir)).map_err(|error| error.to_string())?,
        force,
    }))
}

/// Whether the app comes with a plugin of that name.
fn built_in(root: &Path, name: &str) -> Result<bool, Failed> {
    let folder = root.join("plugins");
    for entry in fs::read_dir(&folder).map_err(|error| format!("plugins: {error}"))? {
        let path = entry.map_err(|error| format!("plugins: {error}"))?.path();
        let Ok(manifest) = fs::read_to_string(path.join("plugin.toml")) else {
            continue;
        };
        let id = re!(r#"(?m)^\s*id\s*=\s*"([^"]+)""#).captures(&manifest);
        let own = path.file_name().map(|own| own.to_string_lossy());
        if id.map_or_else(|| own.is_some_and(|own| own == name), |id| &id[1] == name) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn create(root: &Path, wanted: &Wanted) -> Result<PathBuf, Failed> {
    let Wanted {
        name,
        language,
        dir,
        force,
    } = wanted;
    let failed = |path: &Path, error: std::io::Error| format!("{}: {error}", path.display());
    if !force && built_in(root, name)? {
        return Err(format!(
            "plugin id \"{name}\" shadows a built-in plugin in plugins/{name}/plugin.toml.\nChoose a different id or pass --force if you intentionally want to override it."
        ));
    }
    let contract = root.join("crates/opencode-plugin-spec/contract.json");
    let text = fs::read_to_string(&contract).map_err(|error| failed(&contract, error))?;
    let contract = serde_json::from_str::<serde_json::Value>(&text).ok();
    let contract = contract.as_ref().and_then(|own| own["contract"].as_str());
    let contract = contract.ok_or("contract.json names no contract")?;

    let target = dir.join(name);
    if target.exists() && !force {
        return Err(format!(
            "directory already exists: {}\nPass --force to overwrite it.",
            target.display()
        ));
    }
    if target.exists() && !target.is_dir() {
        return Err(format!(
            "target path exists and is not a directory: {}",
            target.display()
        ));
    }
    let types = target.join("types");
    fs::create_dir_all(&types).map_err(|error| failed(&types, error))?;
    let entry = format!("init.{}", language.end());
    for stale in ["init.ts", "init.tsx", "init.js", "init.jsx"] {
        let stale = target.join(stale);
        if stale.exists() {
            fs::remove_file(&stale).map_err(|error| failed(&stale, error))?;
        }
    }
    let words = name.split('-').map(|word| {
        let (first, rest) = word.split_at(1);
        first.to_uppercase() + rest
    });
    let title = words.collect::<Vec<_>>().join(" ");
    let manifest = include_str!("../templates/plugin.toml")
        .replace("CONTRACT", contract)
        .replace("ENTRY", &entry);
    for (path, text) in [
        ("plugin.toml", manifest.as_str()),
        (&entry, language.start()),
        ("tsconfig.json", language.config()),
    ] {
        let path = target.join(path);
        let text = text.replace(NAME, name).replace(TITLE, &title);
        fs::write(&path, text).map_err(|error| failed(&path, error))?;
    }
    let ours = root.join("plugins");
    let own = fs::read_dir(ours.join("types")).map_err(|error| failed(&ours, error))?;
    let mut copied = vec!["opencode.d.ts".to_owned(), "plugin.schema.json".to_owned()];
    for entry in own {
        let entry = entry.map_err(|error| failed(&ours, error))?.file_name();
        let entry = entry.to_string_lossy();
        if entry.ends_with(".d.ts") {
            copied.push(format!("types/{entry}"));
        }
    }
    for path in copied {
        let to = target.join(&path);
        fs::copy(ours.join(&path), &to).map_err(|error| failed(&to, error))?;
    }
    Ok(target)
}

pub fn run(args: &[String]) -> Result<ExitCode, Failed> {
    let root = crate::home();
    let wanted = match read(args) {
        Ok(None) => {
            println!("{USAGE}");
            return Ok(ExitCode::SUCCESS);
        }
        Ok(Some(wanted)) => wanted,
        Err(error) => {
            eprintln!("error: {error}\n\n{USAGE}");
            return Ok(ExitCode::FAILURE);
        }
    };
    let target = match create(&root, &wanted) {
        Ok(target) => target,
        Err(error) => {
            eprintln!("error: {error}");
            return Ok(ExitCode::FAILURE);
        }
    };
    let end = wanted.language.end();
    let shown = target.display().to_string();
    println!(
        "Created OpenCode plugin \"{}\" ({}) in {shown}\n\nFiles:",
        wanted.name,
        end.to_uppercase()
    );
    for file in [
        "plugin.toml",
        &format!("init.{end}"),
        "tsconfig.json",
        "opencode.d.ts",
    ] {
        println!("  - {}", target.join(file).display());
    }
    let plain = re!(r"^[A-Za-z0-9_./:\\-]+$").is_match(&shown);
    let quoted = match (plain, cfg!(windows)) {
        (true, _) => shown,
        (false, true) => format!("\"{shown}\""),
        (false, false) => format!("'{}'", shown.replace('\'', "'\\''")),
    };
    println!("\nNext:\n  opencode-desktop --plugin-dir {quoted} --plugin-hot");
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_names_are_taken() {
        let ok = |name: &str| read(&[name.to_owned()]).is_ok();
        assert!(ok("hello-demo") && ok("a1-b2"));
        for name in ["Hello", "1a", "a--b", "a-", "../a", "a b", ""] {
            assert!(!ok(name), "{name}");
        }
        assert!(!ok(&"a".repeat(65)));
    }

    #[test]
    fn a_plugin_is_written_once_and_a_built_in_is_not_shadowed() -> Result<(), Failed> {
        let dir = std::env::temp_dir().join(format!("dev-tools-plugin-{}", std::process::id()));
        let wanted = |name: &str, force| Wanted {
            name: name.into(),
            language: Language::Tsx,
            dir: dir.clone(),
            force,
        };
        let root = crate::home();
        let made = create(&root, &wanted("quick-note", false))?;
        let entry = fs::read_to_string(made.join("init.tsx")).map_err(|error| error.to_string())?;
        assert!(entry.contains("Open Quick Note") && !entry.contains("lugin Name"));
        let manifest =
            fs::read_to_string(made.join("plugin.toml")).map_err(|error| error.to_string())?;
        assert!(manifest.contains("entry = \"init.tsx\"") && !manifest.contains("CONTRACT"));
        assert!(made.join("types/ui.d.ts").is_file());
        assert!(create(&root, &wanted("quick-note", false)).is_err());
        assert!(create(&root, &wanted("quick-note", true)).is_ok());
        assert!(create(&root, &wanted("review", false)).is_err());
        fs::remove_dir_all(&dir).map_err(|error| error.to_string())
    }
}
