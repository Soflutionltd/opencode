//! The files that git follows.
use crate::scan;
use std::{
    fs,
    io::{ErrorKind, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::OnceLock,
};

pub type Failed = String;

/// A Rust source of the apps, crates or features.
pub struct Source {
    pub path: String,
    pub text: String,
    code: OnceLock<String>,
    clean: OnceLock<String>,
}

impl Source {
    pub fn new(path: &str, text: &str) -> Self {
        Self {
            path: path.into(),
            text: text.into(),
            code: OnceLock::new(),
            clean: OnceLock::new(),
        }
    }

    /// The text without comments.
    pub fn code(&self) -> &str {
        self.code
            .get_or_init(|| scan::strip_rust(&self.text, false))
    }

    /// The text without comments or what strings hold.
    pub fn clean(&self) -> &str {
        self.clean
            .get_or_init(|| scan::strip_rust(&self.text, true))
    }

    /// A line of the file, from 1, or nothing.
    pub fn line(&self, number: usize) -> &str {
        let line = number.checked_sub(1).and_then(|n| self.text.lines().nth(n));
        line.unwrap_or_default()
    }

    /// Whether a line, or the one above it, holds a mark that lets it be.
    pub fn marked(&self, number: usize, mark: &str) -> bool {
        self.line(number).contains(mark) || self.line(number.saturating_sub(1)).contains(mark)
    }
}

pub struct Repo {
    pub root: PathBuf,
    /// Followed files, relative to the root.
    pub files: Vec<String>,
    pub sources: Vec<Source>,
}

impl Repo {
    pub fn open(root: PathBuf) -> Result<Self, Failed> {
        let mut repo = Self {
            root,
            files: vec![],
            sources: vec![],
        };
        repo.files = repo.list(&[])?;
        let ours = |path: &&String| {
            path.ends_with(".rs")
                && ["apps/", "crates/", "features/"]
                    .iter()
                    .any(|dir| path.starts_with(dir))
        };
        for path in repo.files.iter().filter(ours) {
            if let Some(text) = repo.find(path)? {
                repo.sources.push(Source::new(path, &text));
            }
        }
        Ok(repo)
    }

    pub fn source(&self, path: &str) -> Option<&Source> {
        self.sources.iter().find(|own| own.path == path)
    }

    pub fn under<'a>(&'a self, dir: &'a str) -> impl Iterator<Item = &'a Source> {
        self.sources
            .iter()
            .filter(move |own| own.path.starts_with(dir))
    }

    pub fn exists(&self, path: &str) -> bool {
        self.root.join(path).exists()
    }

    /// The text of a file, or nothing when it is gone.
    pub fn find(&self, path: &str) -> Result<Option<String>, Failed> {
        match fs::read(self.root.join(path)) {
            Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("{path}: {error}")),
        }
    }

    pub fn read(&self, path: &str) -> Result<String, Failed> {
        self.find(path)?.ok_or_else(|| format!("{path}: not found"))
    }

    pub fn write(&self, path: &str, text: &str) -> Result<(), Failed> {
        fs::write(self.root.join(path), text).map_err(|error| format!("{path}: {error}"))
    }

    pub fn json(&self, path: &str) -> Result<serde_json::Value, Failed> {
        let text = self.read(path)?;
        serde_json::from_str(&text).map_err(|error| format!("{path}: invalid JSON ({error})"))
    }

    /// What `git ls-files` finds.
    pub fn list(&self, args: &[&str]) -> Result<Vec<String>, Failed> {
        let out = self.git(&[&["ls-files", "-z"], args].concat(), None)?;
        let names = out.split('\0').filter(|name| !name.is_empty());
        Ok(names.map(str::to_owned).collect())
    }

    fn git(&self, args: &[&str], input: Option<&str>) -> Result<String, Failed> {
        let failed = |error: &dyn std::fmt::Display| format!("git {}: {error}", args.join(" "));
        let mut child = Command::new("git")
            .args(args)
            .current_dir(&self.root)
            // A hook that Git runs has these, and they would make this folder the top of the tree.
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_PREFIX")
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| failed(&error))?;
        // Git answers each line it reads, so both sides have to move at once.
        let feed = child.stdin.take().zip(input.map(str::to_owned));
        let feed = feed
            .map(|(mut pipe, text)| std::thread::spawn(move || pipe.write_all(text.as_bytes())));
        let out = child.wait_with_output().map_err(|error| failed(&error))?;
        if !out.status.success() {
            return Err(failed(&String::from_utf8_lossy(&out.stderr).trim()));
        }
        if let Some(Ok(Err(error))) = feed.map(std::thread::JoinHandle::join) {
            return Err(failed(&error));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Followed files in these places that are still there, with the hash of their content.
    pub fn hashes(&self, places: &[String]) -> Result<Vec<(String, String)>, Failed> {
        let args = ["--"].into_iter().chain(places.iter().map(String::as_str));
        let mut files = self.list(&args.collect::<Vec<_>>())?;
        files.retain(|path| self.exists(path));
        files.sort();
        files.dedup();
        // Paths are read from the top of the work tree.
        let prefix = self.git(&["rev-parse", "--show-prefix"], None)?;
        let names = files
            .iter()
            .map(|path| format!("{}{path}\n", prefix.trim()));
        let out = self.git(
            &["hash-object", "--stdin-paths"],
            Some(&names.collect::<String>()),
        )?;
        let blobs = out.lines().map(str::to_owned).collect::<Vec<_>>();
        if blobs.len() != files.len() {
            return Err(format!(
                "git hashed {} of {} files",
                blobs.len(),
                files.len()
            ));
        }
        Ok(files.into_iter().zip(blobs).collect())
    }
}
