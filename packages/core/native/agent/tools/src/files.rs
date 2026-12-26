//! Reads and writes of whole text files. Writes are compared with what the change was computed from.
use crate::{Failure, Output, text};
use std::{
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

/// Larger files are refused instead of held in memory several times over.
const LIMIT: u64 = 64 * 1024 * 1024;

/// One writer at a time, so the comparison and the write cannot interleave with another call's.
static WRITER: Mutex<()> = Mutex::new(());

pub struct Source {
    pub bytes: Vec<u8>,
    pub text: String,
    pub bom: bool,
}

pub fn reason(error: &io::Error) -> String {
    match error.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => "file does not exist".into(),
        ErrorKind::IsADirectory => "path is a directory".into(),
        ErrorKind::PermissionDenied => "permission denied".into(),
        _ => error.to_string(),
    }
}

/// `None` when nothing is there.
fn load(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let info = match fs::metadata(path) {
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        info => info?,
    };
    if info.is_dir() {
        return Err(ErrorKind::IsADirectory.into());
    }
    if !info.is_file() {
        return Err(io::Error::other("path is not a regular file"));
    }
    if info.len() > LIMIT {
        return Err(io::Error::other("file is larger than 64 MB"));
    }
    fs::read(path).map(Some)
}

/// Text that will be rewritten. Decoding would replace invalid bytes, so such files are refused.
pub fn editable(path: &Path) -> Result<Source, String> {
    let bytes = load(path)
        .and_then(|bytes| bytes.ok_or_else(|| ErrorKind::NotFound.into()))
        .map_err(|error| reason(&error))?;
    let Ok(decoded) = std::str::from_utf8(&bytes) else {
        return Err("file is not valid UTF-8. It was left unchanged because rewriting it as text would replace every byte that is not UTF-8 with U+FFFD; change it with a tool that preserves its bytes, or convert it to UTF-8 first".into());
    };
    let (bom, body) = text::split_bom(decoded);
    Ok(Source {
        bom,
        text: body.to_owned(),
        bytes,
    })
}

/// What a file holds before it is replaced or removed, whatever its encoding.
pub fn current(path: &Path) -> Result<Option<Source>, String> {
    let bytes = load(path).map_err(|error| reason(&error))?;
    Ok(bytes.map(|bytes| {
        let decoded = String::from_utf8_lossy(&bytes);
        let (bom, body) = text::split_bom(&decoded);
        Source {
            bom,
            text: body.to_owned(),
            bytes,
        }
    }))
}

pub enum Step {
    Write {
        path: PathBuf,
        content: String,
    },
    Remove {
        path: PathBuf,
    },
    /// A new name for the same file, as when only its case changes.
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
}

/// Steps applied in order. A failure names what was already done.
#[derive(Default)]
pub struct Batch {
    /// What each file held when the change was computed.
    pub seen: Vec<(PathBuf, Option<Vec<u8>>)>,
    pub steps: Vec<(Step, String)>,
    pub output: Option<Output>,
}

impl Batch {
    pub fn commit(self) -> Result<Output, Failure> {
        let _writer = WRITER.lock().unwrap_or_else(PoisonError::into_inner);
        for (path, bytes) in &self.seen {
            if !load(path).is_ok_and(|now| now == *bytes) {
                return Err(format!(
                    "{} changed since it was read, so nothing was written. Read it again, then retry.",
                    path.display()
                ));
            }
        }
        let mut done: Vec<String> = Vec::new();
        for (step, name) in self.steps {
            let (action, result) = match step {
                Step::Write { path, content } => ("write", store(&path, &content)),
                Step::Remove { path } => ("delete", fs::remove_file(path)),
                Step::Rename { from, to } => ("rename", fs::rename(from, to)),
            };
            if let Err(error) = result {
                let before = if done.is_empty() {
                    String::new()
                } else {
                    format!(". Completed before failure: {}", done.join(", "))
                };
                return Err(format!(
                    "Failed to {action} {name}: {}{before}",
                    reason(&error)
                ));
            }
            if !done.contains(&name) {
                done.push(name);
            }
        }
        self.output.ok_or_else(|| "Nothing to write".into())
    }
}

/// Writes in place, which keeps the permissions of the file and the symlink that leads to it.
fn store(path: &Path, content: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)
}
