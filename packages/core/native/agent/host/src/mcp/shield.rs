//! Holds back the programs of connections: they do their work, but cannot read what opens the user's
//! other accounts, nor leave something that runs later.
use crate::cage;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
};

/// Besides what commands cannot read either.
const SECRETS: [&str; 31] = [
    ".config/stripe",
    ".config/github-copilot",
    ".config/supabase",
    ".supabase",
    ".wrangler",
    ".terraform.d",
    ".mcp-auth",
    ".xurl",
    ".private_keys",
    ".password-store",
    ".vault-token",
    ".localvault",
    ".claude",
    ".codex",
    ".cursor",
    ".gemini",
    ".codeium",
    ".config/arccode-internal",
    ".zsh_history",
    ".bash_history",
    "Library/LaunchAgents",
    "Library/Group Containers/2BUA8C4S2C.com.1password",
    "Library/Application Support/1Password",
    "Library/Application Support/BraveSoftware",
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/Firefox",
    "Library/Application Support/Microsoft Edge",
    "Library/Application Support/Arc",
    "Library/Safari",
    "Library/Messages",
    "Library/Mail",
];
/// Read by many programs, which run what they say.
const KEPT: [&str; 10] = [
    ".gitconfig",
    ".config/git",
    ".config/fish",
    ".zshrc",
    ".zshenv",
    ".zprofile",
    ".zlogin",
    ".bashrc",
    ".bash_profile",
    ".profile",
];
/// What reads the keychain, or has the system do something outside.
const PROGRAMS: [&str; 10] = [
    "/usr/bin/security",
    "/bin/launchctl",
    "/usr/bin/osascript",
    "/usr/bin/osacompile",
    "/usr/bin/open",
    "/usr/bin/automator",
    "/usr/bin/shortcuts",
    "/usr/bin/crontab",
    "/usr/bin/at",
    "/usr/bin/batch",
];

/// What the user opens for one connection.
#[derive(Deserialize, Clone, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Shield {
    off: bool,
    read: Vec<String>,
    write: Vec<String>,
    /// Names such as "open".
    run: Vec<String>,
}

fn text(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    let known = |own: char| !own.is_control() && !matches!(own, '"' | '\\');
    text.chars().all(known).then(|| format!("\"{text}\""))
}

impl Shield {
    pub fn open() -> Self {
        Self {
            off: true,
            ..Self::default()
        }
    }

    /// What goes before the program, which runs in `place`. None when this computer cannot hold it back.
    pub fn around(
        &self,
        home: &Path,
        place: &Path,
        arguments: &[String],
        environment: &BTreeMap<String, String>,
    ) -> Option<Vec<String>> {
        if self.off {
            return Some(vec![]);
        }
        if !cage::available() {
            return None;
        }
        let home = home.canonicalize().ok()?;
        let hidden = cage::SECRETS.iter().chain(&SECRETS);
        let hidden = hidden.map(|own| home.join(own)).collect::<Vec<_>>();
        let whole = |given: &str| {
            let path = match given.strip_prefix("~/") {
                Some(rest) => home.join(rest),
                None => PathBuf::from(given),
            };
            let plain = path.components().all(|own| own != Component::ParentDir);
            (path.is_absolute() && plain).then_some(path)
        };
        // A path above a secret would open it with everything else.
        let above = |path: &Path| {
            hidden
                .iter()
                .any(|own| own.starts_with(path) && own != path)
        };
        // One file it was given by name, such as a key.
        let words = arguments.iter().map(|own| {
            let value = own.strip_prefix("--").and_then(|own| own.split_once('='));
            value.map_or(&**own, |(_, value)| value)
        });
        let values = environment.iter().filter(|(name, _)| *name != "PATH");
        let named = words.chain(values.map(|(_, value)| &**value));
        let named = named.filter_map(whole).filter(|path| {
            let inside = |own: &PathBuf| path.starts_with(own) && path != own;
            hidden.iter().any(inside)
        });
        let read = self.read.iter().filter_map(|own| whole(own));
        let read = named.chain(read).filter(|own| !above(own));
        let write = self.write.iter().filter_map(|own| whole(own));
        let write = write.filter(|own| !above(own));
        let write = write.chain([place.to_owned()]);

        let mut profile = String::from("(version 1)\n(allow default)\n");
        let mut rule = |kind: &str, paths: Vec<PathBuf>| {
            let paths = paths.iter().filter_map(|own| text(own));
            let paths = paths.map(|own| format!("(subpath {own})"));
            let paths = paths.collect::<Vec<_>>();
            if !paths.is_empty() {
                profile += &format!("({kind} {})\n", paths.join(" "));
            }
        };
        rule("deny file-read* file-write*", hidden.clone());
        rule("allow file-read*", read.collect());
        rule("allow file-read* file-write*", write.collect());
        let kept = KEPT.iter().map(|own| home.join(own)).collect();
        rule("deny file-write*", kept);
        // A program that asks for the full path of its folder looks at each one above it.
        if let Some(own) = text(place) {
            profile += &format!("(allow file-read-metadata (path-ancestors {own}))\n");
        }
        profile += "(deny file-write* (regex #\"/\\.git/hooks(/|$)\"))\n";
        for program in PROGRAMS {
            let name = program.rsplit('/').next().unwrap_or(program);
            if !self.run.iter().any(|own| own == name) {
                profile += &format!("(deny process-exec (literal \"{program}\"))\n");
            }
        }
        Some(vec![
            cage::PROGRAM.into(),
            "-p".into(),
            profile,
            "--".into(),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn a_program_reads_only_the_secret_it_was_given() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        for (folder, file) in [(".ssh", "id"), (".private_keys", "a.p8"), ("work", "note")] {
            fs::create_dir(home.join(folder)).unwrap();
            fs::write(home.join(folder).join(file), "text").unwrap();
        }
        let key = home.join(".private_keys/a.p8");
        let environment = [
            ("KEY".to_owned(), key.to_str().unwrap().to_owned()),
            ("ROOT".to_owned(), home.to_str().unwrap().to_owned()),
        ];
        let words = Shield::default().around(&home, &home.join("place"), &[], &environment.into());
        let words = words.unwrap();
        let runs = |script: &str| {
            let mut command = Command::new(&words[0]);
            command.args(&words[1..]).args(["/bin/sh", "-c", script]);
            command
                .current_dir(&home)
                .output()
                .unwrap()
                .status
                .success()
        };
        assert!(runs(
            "cat work/note && cat .private_keys/a.p8 && echo b > work/new"
        ));
        assert!(!runs("cat .ssh/id"));
        let place = home.join("Library/Application Support/ArcCode/maestro");
        fs::create_dir_all(&place).unwrap();
        fs::write(place.with_file_name("other"), "text").unwrap();
        let words = Shield::default().around(&home, &place, &[], &BTreeMap::new());
        let words = words.unwrap();
        let within = |script: &str| {
            let mut command = Command::new(&words[0]);
            command.args(&words[1..]).args(["/bin/sh", "-c", script]);
            let output = command.current_dir(&place).output().unwrap();
            output.status.success()
        };
        assert!(within("/usr/bin/stat .. && echo a > note"));
        assert!(!within("ls .."));
        assert!(!within("cat ../other"));
        assert!(!runs("echo b > .private_keys/a.p8"));
        assert!(!runs("echo b > .zshrc"));
        assert!(!runs("/usr/bin/security list-keychains"));
        let open = Shield {
            off: true,
            ..Default::default()
        };
        assert!(
            open.around(&home, &home, &[], &BTreeMap::new())
                .unwrap()
                .is_empty()
        );
    }
}
