//! Runs a command where it can only change the project and reach no network, with the sandbox of
//! macOS. A command that needs more is run again as any other, once the user agrees.
use std::path::{Path, PathBuf};

pub const PROGRAM: &str = "/usr/bin/sandbox-exec";
/// Told with a command that failed there.
pub const NOTICE: &str = "This command ran in a protected space: it could only change files of the project, could not use the network (nor local servers), and could not read files that hold secrets. If that is why it failed, call the tool again with `outside: true`, and the user is asked. Otherwise fix the cause.";

/// Whether this computer can.
pub fn available() -> bool {
    cfg!(target_os = "macos") && Path::new(PROGRAM).is_file()
}

/// Nothing is allowed that is not named here. What comes last wins.
const BASE: &str = r#"(version 1)
(deny default)
(allow process-exec)
(allow process-fork)
(allow signal (target same-sandbox))
(allow process-info* (target same-sandbox))
(allow sysctl-read)
(allow file-read* file-test-existence)
(allow file-write-data file-ioctl
  (literal "/dev/null") (literal "/dev/zero") (literal "/dev/tty") (literal "/dev/ptmx")
  (literal "/dev/dtracehelper") (literal "/dev/random") (literal "/dev/urandom")
  (regex #"^/dev/ttys[0-9]+$") (regex #"^/dev/fd/[0-9]+$"))
(allow pseudo-tty)
(allow ipc-posix-sem)
(allow ipc-posix-shm-read* (ipc-posix-name-prefix "apple.cfprefs."))
(allow ipc-posix-shm-read-data ipc-posix-shm-read-metadata (ipc-posix-name "apple.shm.notification_center"))
(allow user-preference-read)
(allow iokit-open (iokit-registry-entry-class "RootDomainUserClient"))
(allow mach-lookup
  (global-name "com.apple.system.opendirectoryd.libinfo")
  (global-name "com.apple.system.opendirectoryd.membership")
  (global-name "com.apple.system.DirectoryService.libinfo_v1")
  (global-name "com.apple.system.logger")
  (global-name "com.apple.system.notification_center")
  (global-name "com.apple.logd")
  (global-name "com.apple.diagnosticd")
  (global-name "com.apple.FSEvents")
  (global-name "com.apple.PowerManagement.control")
  (global-name "com.apple.cfprefsd.daemon")
  (global-name "com.apple.cfprefsd.agent"))
"#;

/// Where people keep what opens their accounts, from their home folder.
pub const SECRETS: [&str; 24] = [
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".docker/config.json",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".git-credentials",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".config/gcloud",
    ".config/gh",
    ".config/op",
    ".claude.json",
    ".claude/.credentials.json",
    ".codex/auth.json",
    ".McpHub",
    "Library/Keychains",
    "Library/Cookies",
    "Library/Application Support/ArcCode",
    ".local/share/opencode",
    ".local/state/opencode",
];

/// What makes other programs run commands later, from the project. Changing it needs the user.
const HOOKS: [&str; 10] = [
    ".opencode",
    "opencode.json",
    "opencode.jsonc",
    ".mcp.json",
    ".claude/settings.json",
    ".claude/settings.local.json",
    ".cursor/mcp.json",
    ".cursor/hooks.json",
    ".vscode/tasks.json",
    ".vscode/settings.json",
];

/// A path in any case, since the disk does not tell cases apart.
fn pattern(path: &Path) -> String {
    let mut own = String::new();
    for letter in path.to_string_lossy().chars() {
        let (low, high) = (letter.to_ascii_lowercase(), letter.to_ascii_uppercase());
        match letter {
            _ if low != high => own.extend(['[', low, high, ']']),
            '.' | '+' | '*' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '^' | '$' | '|' => {
                own.extend(['\\', letter]);
            }
            _ => own.push(letter),
        }
    }
    own
}

/// Text the profile can hold. None for a path that would end it.
fn plain(path: &Path) -> Option<&str> {
    let text = path.to_str()?;
    let known = |own: char| !own.is_control() && !matches!(own, '"' | '\\');
    text.chars().all(known).then_some(text)
}

/// The folders of Git a checkout writes to: its own, and the one it shares with the main checkout.
/// They count only when they name this checkout too, so that a file cannot open another folder.
pub fn repository(project: &Path) -> Vec<PathBuf> {
    let link = project.join(".git");
    let Ok(text) = std::fs::read_to_string(&link) else {
        return vec![];
    };
    let known = || {
        let own = project.join(text.strip_prefix("gitdir:")?.trim());
        let own = own.canonicalize().ok()?;
        let back = std::fs::read_to_string(own.join("gitdir")).ok()?;
        let back = Path::new(back.trim()).canonicalize().ok()?;
        let common = std::fs::read_to_string(own.join("commondir")).ok()?;
        let common = own.join(common.trim()).canonicalize().ok()?;
        let whole = common.join("HEAD").is_file() && common.join("objects").is_dir();
        let inside = own.starts_with(common.join("worktrees"));
        (whole && inside && back == link.canonicalize().ok()?).then_some(common)
    };
    known().into_iter().collect()
}

/// What to run instead of a command, before its own name. None when it cannot be held back here.
/// `temporary` is for the files it makes beside the project, `outputs` holds what other commands printed.
pub fn around(
    project: &Path,
    home: Option<&Path>,
    temporary: &Path,
    outputs: Option<&Path>,
) -> Option<Vec<String>> {
    if !available() {
        return None;
    }
    let project = project.canonicalize().ok()?;
    let temporary = temporary.canonicalize().ok()?;
    let home = home?.canonicalize().ok()?;
    // A project that holds the home folder would leave nothing out.
    if home.starts_with(&project) {
        return None;
    }
    let shared = repository(&project);
    let mut profile = BASE.to_owned();
    let mut rule = |kind: &str, what: &str, paths: &mut dyn Iterator<Item = String>| {
        let paths = paths.collect::<Vec<_>>();
        if !paths.is_empty() {
            profile += &format!("({kind} {what} {})\n", paths.join(" "));
        }
    };
    let subpath = |path: &Path| Some(format!("(subpath \"{}\")", plain(path)?));
    let guarded = |path: PathBuf| {
        plain(&path)?;
        Some(format!("(regex #\"^{}($|/)\")", pattern(&path)))
    };
    let writable = std::iter::once(&project).chain(&shared);
    let writable = writable
        .map(|own| subpath(own))
        .collect::<Option<Vec<_>>>()?;
    rule("allow", "file-write*", &mut writable.into_iter());
    let git = project.join(".git");
    let mut fixed = HOOKS.map(|own| project.join(own)).to_vec();
    for own in std::iter::once(&git).chain(&shared) {
        for name in [
            "hooks",
            "config",
            "config.worktree",
            "info/attributes",
            "modules",
        ] {
            fixed.push(own.join(name));
        }
    }
    let fixed = fixed.into_iter().map(guarded).collect::<Option<Vec<_>>>()?;
    rule("deny", "file-write*", &mut fixed.into_iter());
    // Neither can be put away to make place for another one.
    let own = [Some(&project), Some(&git)].into_iter().flatten();
    let own = own.chain(&shared).filter_map(|own| plain(own));
    let own = own.map(|own| format!("(literal \"{own}\")"));
    rule(
        "deny",
        "file-write-unlink",
        &mut own.collect::<Vec<_>>().into_iter(),
    );
    if git.is_file() {
        rule("deny", "file-write*", &mut subpath(&git).into_iter());
    }
    let secrets = SECRETS
        .map(|own| home.join(own))
        .into_iter()
        .filter_map(guarded);
    let secrets = secrets.collect::<Vec<_>>();
    rule("deny", "file-read* file-write*", &mut secrets.into_iter());
    // These may be among the files of ArcCode, which are closed.
    let printed = outputs.and_then(|own| subpath(&own.canonicalize().ok()?));
    rule("allow", "file-read*", &mut printed.into_iter());
    rule(
        "allow",
        "file-read* file-write*",
        &mut std::iter::once(subpath(&temporary)?),
    );
    Some(vec![PROGRAM.into(), "-p".into(), profile])
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::process::Command;

    struct Place {
        _folder: tempfile::TempDir,
        root: PathBuf,
    }

    impl Place {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let root = folder.path().canonicalize().unwrap();
            for own in ["home/.ssh", "home/project", "home/tmp"] {
                std::fs::create_dir_all(root.join(own)).unwrap();
            }
            std::fs::write(root.join("home/.ssh/id"), "secret").unwrap();
            std::fs::write(root.join("home/note"), "note").unwrap();
            Self {
                _folder: folder,
                root,
            }
        }

        fn at(&self, project: &str, script: &str) -> (bool, String) {
            let home = self.root.join("home");
            let around = around(&home.join(project), Some(&home), &home.join("tmp"), None).unwrap();
            let done = Command::new(&around[0])
                .args(&around[1..])
                .args(["/bin/bash", "-c", script])
                .current_dir(home.join(project))
                .env("HOME", &home)
                .env("TMPDIR", home.join("tmp"))
                .output()
                .unwrap();
            let text = [done.stdout, done.stderr].concat();
            (done.status.success(), String::from_utf8_lossy(&text).into())
        }

        fn run(&self, script: &str) -> (bool, String) {
            self.at("project", script)
        }
    }

    #[test]
    fn a_command_changes_the_project_only() {
        let place = Place::new();
        for script in [
            "mkdir -p a/b && echo one > a/b/c && cat a/b/c && rm -r a",
            "echo two > $TMPDIR/x && cat $TMPDIR/x",
            "cat <<< text > here && cat ../note",
            "echo a > /dev/null; (sleep 5 & kill $!)",
        ] {
            let (done, text) = place.run(script);
            assert!(done, "{script}: {text}");
        }
        for script in [
            "echo x > ../other",
            "rm ../note",
            "mv ../note .",
            "ln ../note link && echo x > link",
            "ln -s .. up && echo x > up/other",
            "echo x > /tmp/arccode-cage-test",
            "cat ../.ssh/id",
            "cat ../.SSH/id",
            "ls ../.ssh",
            "mv ../project ../moved",
        ] {
            let (done, text) = place.run(script);
            assert!(!done, "{script}: {text}");
        }
        let kept = std::fs::read_to_string(place.root.join("home/note"));
        assert_eq!(kept.unwrap(), "note");
    }

    #[test]
    fn a_command_reaches_no_network_and_no_other_program() {
        let place = Place::new();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let own = format!("exec 3<>/dev/tcp/127.0.0.1/{port}");
        let other = format!("kill -0 {}", std::process::id());
        for script in [
            &*own,
            &other,
            "open -g .",
            "launchctl submit -l arccode.cage.test -- /usr/bin/true",
        ] {
            let (done, text) = place.run(script);
            assert!(!done, "{script}: {text}");
        }
    }

    #[test]
    fn git_works_but_cannot_be_made_to_run_something() {
        let place = Place::new();
        let git = |folder: &str, own: &[&str]| {
            let done = Command::new("/usr/bin/git")
                .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
                .args(own)
                .current_dir(place.root.join("home").join(folder))
                .env("HOME", place.root.join("home"))
                .output()
                .unwrap();
            assert!(
                done.status.success(),
                "{own:?}: {}",
                String::from_utf8_lossy(&done.stderr)
            );
        };
        git("project", &["init", "-q"]);
        git("project", &["commit", "-q", "--allow-empty", "-m", "one"]);
        git("project", &["worktree", "add", "-q", "../side"]);
        let commit = "echo a > a && git add a && git -c user.name=a -c user.email=a@example.com commit -qm two && git status";
        for project in ["project", "side"] {
            let (done, text) = place.at(project, commit);
            assert!(done, "{project}: {text}");
            for script in [
                "echo x > $(git rev-parse --git-common-dir)/hooks/pre-commit",
                "mkdir -p $(git rev-parse --git-common-dir)/HOOKS && echo x > $(git rev-parse --git-common-dir)/HOOKS/pre-commit",
                "git config core.pager evil",
                "mv .git .old",
                "echo '{}' > opencode.json",
                "mkdir .OpenCode",
            ] {
                let (done, text) = place.at(project, script);
                assert!(!done, "{project} {script}: {text}");
            }
        }
        // A link that leads elsewhere opens nothing.
        let home = place.root.join("home");
        std::fs::create_dir(home.join("fake")).unwrap();
        std::fs::write(home.join("fake/.git"), "gitdir: ../.ssh\n").unwrap();
        assert!(repository(&home.join("fake")).is_empty());
        assert_eq!(repository(&home.join("side")), [home.join("project/.git")]);
    }

    #[test]
    fn nothing_is_held_back_around_the_home_folder() {
        let place = Place::new();
        let home = place.root.join("home");
        assert!(around(&home, Some(&home), &home.join("tmp"), None).is_none());
        assert!(around(&place.root, Some(&home), &home.join("tmp"), None).is_none());
        std::fs::create_dir(home.join("a\"b")).unwrap();
        assert!(around(&home.join("a\"b"), Some(&home), &home.join("tmp"), None).is_none());
    }
}
