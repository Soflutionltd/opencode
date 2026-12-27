//! What Git says of a project. Reads only, apart from the throwaway index of `Git::batch` and what
//! `blocks` asks.
use super::patch::Patch;
use crate::{Failure, unavailable};
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    sync::LazyLock,
};
use tokio::{io::AsyncReadExt, process::Command};

/// The user's own settings decide of line endings and links, or every file of some checkouts would
/// read as changed.
const SETTINGS: [&str; 7] = [
    "--no-optional-locks",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.longpaths=true",
    "-c",
    "core.quotepath=false",
];

/// Where to look for Git and for the filters it starts, such as `git-lfs`. The app may have been
/// opened without the user's own list.
static PLACES: LazyLock<OsString> = LazyLock::new(|| {
    const USUAL: [&str; 6] = [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ];
    let own = env::var_os("PATH").unwrap_or_default();
    let mut places = env::split_paths(&own)
        .filter(|place| place.is_absolute())
        .collect::<Vec<_>>();
    for place in USUAL.map(PathBuf::from) {
        if !places.contains(&place) {
            places.push(place);
        }
    }
    env::join_paths(places).unwrap_or(own)
});

static PROGRAM: LazyLock<PathBuf> = LazyLock::new(|| {
    /// Starts the real one through a slow search, or offers to install it in a window.
    const SHIM: &str = "/usr/bin/git";
    let mut found = env::split_paths(&*PLACES).map(|place| place.join("git"));
    let found = found.find(|file| file.is_file());
    let found = found.unwrap_or_else(|| SHIM.into());
    if !cfg!(target_os = "macos") || found != Path::new(SHIM) {
        return found;
    }
    let chosen = env::var_os("DEVELOPER_DIR").filter(|folder| !folder.is_empty());
    let folders = match chosen {
        Some(folder) => vec![PathBuf::from(folder)],
        None => Path::new("/var/db/xcode_select_link")
            .canonicalize()
            .into_iter()
            .chain([
                "/Applications/Xcode.app/Contents/Developer".into(),
                "/Library/Developer/CommandLineTools".into(),
            ])
            .collect(),
    };
    let mut real = folders.iter().map(|folder| folder.join("usr/bin/git"));
    real.find(|file| file.is_file()).unwrap_or(found)
});

pub fn command(directory: &Path) -> Command {
    prepared(Command::new(&*PROGRAM), directory)
}

/// Another one of the user's programs.
pub fn tool(name: &str, directory: &Path) -> Command {
    let mut found = env::split_paths(&*PLACES).map(|place| place.join(name));
    let found = found.find(|file| file.is_file());
    prepared(
        Command::new(found.unwrap_or_else(|| name.into())),
        directory,
    )
}

fn prepared(mut command: Command, directory: &Path) -> Command {
    command
        .current_dir(directory)
        .env("PATH", &*PLACES)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    command
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    Added,
    Deleted,
    Modified,
}

impl Status {
    fn of(code: &str) -> Self {
        let (added, deleted) = (code.contains('A'), code.contains('D'));
        if code == "??" {
            return Self::Added;
        }
        if code.contains('U') || added == deleted {
            return Self::Modified;
        }
        if added { Self::Added } else { Self::Deleted }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Deleted => "deleted",
            Self::Modified => "modified",
        }
    }
}

#[derive(Clone)]
pub struct Item {
    pub file: String,
    pub untracked: bool,
    pub status: Status,
}

/// Lines added and deleted.
pub type Counts = (u64, u64);

pub struct Branch {
    pub name: String,
    pub full: String,
}

struct Done {
    ok: bool,
    text: String,
    truncated: bool,
}

#[derive(Clone, Copy)]
pub struct Span<'a> {
    pub from: &'a str,
    /// The files on disk when there is none.
    pub to: Option<&'a str>,
}

impl<'a> Span<'a> {
    fn ends(self) -> impl Iterator<Item = &'a str> {
        [self.from].into_iter().chain(self.to)
    }
}

pub struct Git {
    /// Where the request is made, which bounds what is listed.
    pub directory: PathBuf,
    /// What listed names start from.
    pub root: PathBuf,
    /// Used in place of the project's own.
    pub index: Option<PathBuf>,
}

fn counts(text: &str) -> BTreeMap<String, Counts> {
    let entries = text.split('\0').filter_map(|entry| {
        let mut fields = entry.splitn(3, '\t');
        let (added, deleted, file) = (fields.next()?, fields.next()?, fields.next()?);
        // Files that are not text have a dash.
        let count = |field: &str| field.trim().parse().unwrap_or(0);
        (!file.is_empty()).then(|| (file.to_owned(), (count(added), count(deleted))))
    });
    entries.collect()
}

impl Git {
    async fn run(&self, folder: &Path, arguments: &[&str], most: Option<u64>) -> Done {
        let work = async {
            let mut command = command(folder);
            command
                .args(SETTINGS)
                .args(arguments)
                .stdout(Stdio::piped());
            if let Some(index) = &self.index {
                command.env("GIT_INDEX_FILE", index);
            }
            let mut child = command.spawn()?;
            let output = child.stdout.take();
            let output = output.ok_or(std::io::ErrorKind::BrokenPipe)?;
            let most = most.unwrap_or(u64::MAX - 1);
            let mut bytes = Vec::new();
            output.take(most + 1).read_to_end(&mut bytes).await?;
            let truncated = bytes.len() as u64 > most;
            if truncated {
                bytes.truncate(most as usize);
                child.kill().await?;
            }
            Ok::<_, std::io::Error>(Done {
                ok: child.wait().await?.success(),
                text: String::from_utf8_lossy(&bytes).into_owned(),
                truncated,
            })
        };
        // As the main server does, no Git is no answer.
        work.await.unwrap_or(Done {
            ok: false,
            text: String::new(),
            truncated: false,
        })
    }

    async fn ask(&self, arguments: &[&str]) -> Done {
        self.run(&self.directory, arguments, None).await
    }

    /// The one line of a command that worked.
    async fn line(&self, arguments: &[&str]) -> Option<String> {
        let done = self.ask(arguments).await;
        let line = done.text.trim();
        (done.ok && !line.is_empty()).then(|| line.to_owned())
    }

    async fn lines(&self, arguments: &[&str]) -> Vec<String> {
        let text = self.ask(arguments).await.text;
        let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
        lines.map(String::from).collect()
    }

    pub async fn branch(&self) -> Option<String> {
        self.line(&["symbolic-ref", "--quiet", "--short", "HEAD"])
            .await
    }

    pub async fn has_commits(&self) -> bool {
        self.ask(&["rev-parse", "--verify", "HEAD"]).await.ok
    }

    /// Local and remote ones, the latest used first.
    pub async fn branches(&self, search: &str, limit: usize) -> Vec<String> {
        let search = search.trim().to_lowercase();
        let lines = self
            .lines(&[
                "for-each-ref",
                "--sort=refname",
                "--sort=-committerdate",
                "--format=%(refname:lstrip=2)%00%(symref)",
                "refs/heads",
                "refs/remotes",
            ])
            .await;
        // A name that only points to another one, such as `origin/HEAD`, is left out.
        let names = lines.iter().filter_map(|line| line.strip_suffix('\0'));
        names
            .filter(|name| !name.is_empty() && name.to_lowercase().contains(&search))
            .take(limit)
            .map(String::from)
            .collect()
    }

    async fn remote(&self) -> Option<String> {
        let remotes = self.lines(&["remote"]).await;
        let known = |name: &str| remotes.iter().any(|remote| remote == name);
        if known("origin") {
            return Some("origin".into());
        }
        if remotes.len() > 1 && known("upstream") {
            return Some("upstream".into());
        }
        remotes.into_iter().next()
    }

    pub async fn main_branch(&self) -> Option<Branch> {
        if let Some(remote) = self.remote().await {
            let head = format!("refs/remotes/{remote}/HEAD");
            let head = self.line(&["symbolic-ref", &head]).await;
            let full = head
                .as_deref()
                .and_then(|h| h.strip_prefix("refs/remotes/"));
            let name = full.and_then(|full| full.strip_prefix(&format!("{remote}/")));
            if let (Some(full), Some(name)) = (full, name.filter(|name| !name.is_empty())) {
                return Some(Branch {
                    name: name.into(),
                    full: full.into(),
                });
            }
        }
        let local = ["for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads"];
        let local = self.lines(&local).await;
        let configured = self.line(&["config", "init.defaultBranch"]).await;
        let mut usual = configured
            .into_iter()
            .chain(["main".into(), "master".into()]);
        let name = usual.find(|name| local.contains(name))?;
        Some(Branch {
            full: name.clone(),
            name,
        })
    }

    pub async fn named_commit(&self, name: &str) -> Option<String> {
        self.commit(name).await
    }

    /// Whether a copy of the repository is kept elsewhere.
    pub async fn hosted(&self) -> bool {
        self.remote().await.is_some()
    }

    async fn commit(&self, name: &str) -> Option<String> {
        let name = format!("{name}^{{commit}}");
        self.line(&["rev-parse", "--verify", "--end-of-options", &name])
            .await
    }

    /// The branch a name stands for, and nothing for a commit or an expression.
    pub async fn named(&self, name: &str) -> Option<Branch> {
        let expression = |letter: char| "~^:@{}".contains(letter) || letter.is_whitespace();
        if name == "HEAD" || name.ends_with("/HEAD") || name.contains(expression) {
            return None;
        }
        let asked = ["rev-parse", "--symbolic-full-name", "--verify"];
        let asked = [&asked[..], &["--end-of-options", name]].concat();
        let full = self.line(&asked).await?;
        let short = full.strip_prefix("refs/heads/").or_else(|| {
            let remote = full.strip_prefix("refs/remotes/")?;
            remote.split_once('/').map(|(_, name)| name)
        });
        let name = short.filter(|name| !name.is_empty())?.to_owned();
        if full.ends_with("/HEAD") || self.commit(&full).await.is_none() {
            return None;
        }
        Some(Branch { name, full })
    }

    /// The commit a branch was made from and the name given then, unless it was renamed since.
    pub async fn origin(&self, branch: &str) -> Option<(String, String)> {
        let branch = format!("refs/heads/{branch}");
        let log = ["reflog", "show", "--max-count=256", "--format=%H%x00%gs"];
        let log = self.lines(&[&log[..], &[&branch]].concat()).await;
        let entries = log.iter().filter_map(|line| line.split_once('\0'));
        let entries = entries.collect::<Vec<_>>();
        if entries
            .iter()
            .any(|(_, message)| message.starts_with("Branch: renamed "))
        {
            return None;
        }
        entries.iter().find_map(|(commit, message)| {
            let from = message.strip_prefix("branch: Created from ")?;
            Some(((*commit).to_owned(), from.to_owned()))
        })
    }

    pub async fn contains(&self, name: &str, commit: &str) -> bool {
        let asked = ["merge-base", "--is-ancestor", commit, name];
        self.ask(&asked).await.ok
    }

    pub async fn fork_point(&self, base: &str) -> Option<String> {
        let base = self.commit(base).await?;
        self.line(&["merge-base", &base, "HEAD"]).await
    }

    /// What is not committed. New folders are one entry each unless `all`.
    pub async fn status(&self, all: bool, names: Option<&[String]>) -> Vec<Item> {
        let untracked = if all { "all" } else { "normal" };
        let untracked = format!("--untracked-files={untracked}");
        let within = match names {
            Some(names) => names
                .iter()
                .map(|name| format!(":(literal){name}"))
                .collect(),
            None => vec![".".to_owned()],
        };
        let asked = ["status", "--porcelain=v1", &untracked, "--no-renames"];
        let mut asked = [&asked[..], &["-z", "--"]].concat();
        asked.extend(within.iter().map(String::as_str));
        let text = self.ask(&asked).await.text;
        let entries = text.split('\0').filter_map(|entry| {
            let (code, file) = (entry.get(..2)?, entry.get(3..)?);
            (!file.is_empty()).then(|| Item {
                file: file.into(),
                untracked: code == "??",
                status: Status::of(code),
            })
        });
        entries.collect()
    }

    async fn compare(&self, form: &str, span: Span<'_>) -> Done {
        let asked = ["diff", "--no-ext-diff", "--no-renames", form, "-z"];
        let asked = asked.into_iter().chain(span.ends()).chain(["--", "."]);
        self.ask(&asked.collect::<Vec<_>>()).await
    }

    /// Nothing when Git cannot compare them.
    pub async fn changed(&self, span: Span<'_>) -> Option<Vec<Item>> {
        let done = self.compare("--name-status", span).await;
        let mut fields = done.text.split('\0').filter(|field| !field.is_empty());
        let mut items = Vec::new();
        while let (Some(code), Some(file)) = (fields.next(), fields.next()) {
            items.push(Item {
                file: file.into(),
                untracked: false,
                status: Status::of(code),
            });
        }
        done.ok.then_some(items)
    }

    pub async fn counts(&self, span: Span<'_>) -> BTreeMap<String, Counts> {
        counts(&self.compare("--numstat", span).await.text)
    }

    pub async fn print(&self, folder: &Path, lines: u32, most: u64, asked: &[&str]) -> Patch {
        let lines = format!("--unified={lines}");
        let form = [
            "--literal-pathspecs",
            "diff",
            "--patch",
            "--no-ext-diff",
            "--no-renames",
            &lines,
        ];
        let done = self.run(folder, &[&form, asked].concat(), Some(most)).await;
        Patch {
            text: done.text,
            truncated: done.truncated,
        }
    }

    /// A patch without lines around its changes, that can be applied to the last byte.
    pub async fn exact(&self, asked: &[&str]) -> Result<Vec<u8>, Failure> {
        let folder = tempfile::tempdir().map_err(|_| unavailable())?;
        let file = folder.path().join("patch");
        let output = format!("--output={}", file.display());
        let form = [
            "--literal-pathspecs",
            "diff",
            "--patch",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--inter-hunk-context=0",
            "--unified=0",
            &output,
        ];
        self.run(&self.root, &[&form, asked].concat(), None).await;
        // Without a commit there is nothing to compare with, and no file.
        Ok(std::fs::read(&file).unwrap_or_default())
    }

    /// What a command that worked says, at the root of the project.
    pub async fn told(&self, asked: &[&str]) -> Option<String> {
        let done = self.run(&self.root, asked, None).await;
        done.ok.then_some(done.text)
    }

    /// Runs a command at the root of the project. Whether it worked.
    pub async fn done(&self, asked: &[&str]) -> bool {
        self.run(&self.root, asked, None).await.ok
    }

    pub async fn patches(&self, span: Span<'_>, lines: u32, most: u64) -> Patch {
        let asked = span.ends().chain(["--", "."]).collect::<Vec<_>>();
        self.print(&self.directory, lines, most, &asked).await
    }

    pub async fn patch(&self, span: Span<'_>, file: &str, lines: u32, most: u64) -> Patch {
        let asked = span.ends().chain(["--", file]).collect::<Vec<_>>();
        self.print(&self.root, lines, most, &asked).await
    }

    pub async fn patch_new(&self, file: &str, lines: u32, most: u64) -> Patch {
        let asked = ["--no-index", "--", "/dev/null", file];
        self.print(&self.root, lines, most, &asked).await
    }

    pub async fn count_new(&self, file: &str) -> Option<Counts> {
        // A folder is another repository, or listed as one entry.
        if file.ends_with('/') {
            return None;
        }
        let asked = ["diff", "--no-index", "--numstat", "--", "/dev/null", file];
        let text = self.run(&self.root, &asked, Some(4096)).await.text;
        let mut fields = text.split('\t');
        let count = |field: &str| field.trim().parse().unwrap_or(0);
        Some((count(fields.next()?), count(fields.next()?)))
    }

    /// Notes new files in the index, without their content, so that one `git diff` shows them all.
    /// Their names are in a file, each ended by a zero.
    pub async fn note(&self, names: &Path) {
        let names = format!("--pathspec-from-file={}", names.display());
        // Names are taken as they are: a `*` in one matches nothing else.
        let asked = [
            "--literal-pathspecs",
            "-c",
            "core.splitIndex=false",
            "add",
            "--intent-to-add",
            "--force",
            "--sparse",
            "--ignore-errors",
            &names,
            "--pathspec-file-nul",
        ];
        self.run(&self.root, &asked, None).await;
    }

    pub async fn noted(&self) -> BTreeMap<String, Counts> {
        let asked = ["diff", "--no-ext-diff", "--no-renames", "--numstat", "-z"];
        counts(&self.run(&self.root, &asked, None).await.text)
    }

    pub async fn noted_patches(&self, lines: u32, most: u64) -> Patch {
        self.print(&self.root, lines, most, &[]).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_counts_are_read_as_git_writes_them() {
        for (code, status) in [
            ("??", Status::Added),
            ("A ", Status::Added),
            ("AM", Status::Added),
            (" D", Status::Deleted),
            ("AD", Status::Modified),
            ("UD", Status::Modified),
            ("AA", Status::Added),
            (" M", Status::Modified),
        ] {
            assert_eq!(Status::of(code), status, "{code}");
        }
        let found = counts("3\t1\ta b\0-\t-\timage.png\0");
        assert_eq!(found["a b"], (3, 1));
        assert_eq!(found["image.png"], (0, 0));
    }
}
