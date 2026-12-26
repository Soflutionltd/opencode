//! Built-in file, search and shell tools. A file call runs in stages so the host can ask for approval between
//! them: [`open`] touches nothing but the kind of an external path, [`Call::prepare`] reads, and
//! [`Change::commit`] writes.
mod diff;
mod edit;
mod files;
pub mod media;
mod patch;
pub mod path;
mod read;
mod search;
pub mod shell;
mod text;

pub use path::Root;
pub use search::names;
pub use text::letters;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;

/// The text for the model, which can correct its next call from it.
pub type Failure = String;

/// One approval to obtain before the next stage.
#[derive(Debug, PartialEq)]
pub struct Ask {
    pub action: &'static str,
    pub resources: Vec<String>,
    /// The rules "always" saves. Empty when it cannot be offered.
    pub save: Vec<String>,
    pub metadata: Value,
}

#[derive(Debug)]
pub struct Output {
    pub text: String,
    pub metadata: Value,
    /// Shown to the model beside the text.
    pub media: Option<media::Media>,
}

pub struct Call {
    /// Every approval this call needs before it reads anything.
    pub asks: Vec<Ask>,
    work: Work,
}

enum Work {
    Read(read::Read),
    Glob(search::Glob),
    Grep(search::Grep),
    Write(edit::Write),
    Edit(edit::Edit),
    Patch(patch::Patch),
}

pub enum Prepared {
    Done(Output),
    Change(Change),
}

/// A change computed from what the files hold now.
pub struct Change {
    pub ask: Ask,
    outcome: Result<files::Batch, Failure>,
}

impl Change {
    /// Fails without writing when a file changed since it was read.
    pub fn commit(self) -> Result<Output, Failure> {
        self.outcome?.commit()
    }
}

pub const NAMES: [&str; 7] = [
    "read",
    "glob",
    "grep",
    "write",
    "edit",
    "patch",
    shell::NAME,
];

/// `None` when `name` is not a file or search tool.
pub fn open(root: &Root, name: &str, input: &Value) -> Option<Result<Call, Failure>> {
    let call = match name {
        "read" => parse(input).and_then(|input| read::Read::open(root, input)),
        "glob" => parse(input).and_then(|input| search::Glob::open(root, input)),
        "grep" => parse(input).and_then(|input| search::Grep::open(root, input)),
        "write" => parse(input).map(|input| edit::Write::open(root, input)),
        "edit" => parse(input).and_then(|input| edit::Edit::open(root, input)),
        "patch" => parse(input).and_then(|input| patch::Patch::open(root, input)),
        _ => return None,
    };
    Some(call)
}

/// Reads a file or folder that stands for the address `input` names. Asks for nothing.
pub fn view(input: &Value, path: &std::path::Path) -> Result<Output, Failure> {
    read::Read::view(parse(input)?, path)
}

fn parse<T: DeserializeOwned>(input: &Value) -> Result<T, Failure> {
    T::deserialize(input).map_err(|error| format!("Invalid tool input: {error}"))
}

impl Call {
    /// `readable` tells whether a resource may be shown without asking. Setting `stop` ends a search.
    pub fn prepare(
        self,
        readable: impl Fn(&str) -> bool,
        stop: &AtomicBool,
    ) -> Result<Prepared, Failure> {
        Ok(match self.work {
            Work::Read(read) => Prepared::Done(read.run(readable)?),
            Work::Glob(glob) => Prepared::Done(glob.run(stop)?),
            Work::Grep(grep) => Prepared::Done(grep.run(stop)?),
            Work::Write(write) => Prepared::Change(write.prepare()?),
            Work::Edit(edit) => Prepared::Change(edit.prepare(readable)?),
            Work::Patch(patch) => Prepared::Change(patch.prepare()?),
        })
    }
}

/// Function definitions, in the shape the chat completions API takes.
pub fn definitions() -> Vec<Value> {
    let text = |about: &str| json!({"type":"string","description":about});
    let whole = |about: &str| json!({"type":"integer","description":about});
    let count = |about: &str| json!({"type":"integer","minimum":1,"description":about});
    let flag = |about: &str| json!({"type":"boolean","description":about});
    let tool = |name: &str, about: &str, fields: Value, required: &[&str]| {
        json!({"type":"function","function":{"name":name,"description":about,
            "parameters":{"type":"object","properties":fields,"required":required,"additionalProperties":false}}})
    };
    vec![
        tool(
            "read",
            "Read the contents of a text file or directory. Each text line is prefixed by its 1-based line number as <line>: <content>. The prefix is for reference and is not part of the file content. Directory entries are returned one per line. Use offset and limit to read large files or directories in sections. Prefer one larger read over many small slices, and use grep to find specific content in large files.",
            json!({"path":text("File or directory to read"),
                "offset":whole("The line or directory entry to start reading from (1-based)"),
                "limit":count("The maximum number of lines or directory entries to read (defaults to and capped at 2000)")}),
            &["path"],
        ),
        tool(
            "glob",
            "Search file paths using a glob pattern (examples: \"**/*.ts\", \"src/**/*.tsx\").",
            json!({"pattern":text("Glob pattern to match files against"),
                "path":text("Directory to search. Defaults to the project directory."),
                "hidden":flag("Include hidden files and directories (default: false)."),
                "limit":count("Maximum number of matching files to return (default: 100)")}),
            &["pattern"],
        ),
        tool(
            "grep",
            "Search file contents using ripgrep's regular expression syntax or literal text matching. Use it to locate specific code, symbols, or text patterns, and narrow searches with `path` or `include`. Returns matching file paths, line numbers, and line previews.",
            json!({"pattern":{"type":"string","minLength":1,"description":"Regular expression or literal text to match in file contents."},
                "path":text("File or directory to search. Defaults to the project directory."),
                "include":text("Glob pattern to filter files (for example, \"*.js\" or \"*.{ts,tsx}\")"),
                "literal":flag("Treat `pattern` as exact text instead of a regular expression (default: false). When true, alternation (`|`) and other regex operators are matched literally; omit `literal` for regex searches."),
                "caseSensitive":flag("Use case-sensitive matching (default: true)."),
                "limit":count("Maximum number of matching lines to return (default: 100)")}),
            &["pattern"],
        ),
        tool(
            "write",
            "Writes a file to the local filesystem, overwriting if one exists.\n\nMissing parent directories are created automatically.\n\nUse this tool to create new files or overwrite existing files. For partial changes, use the edit tool instead.",
            json!({"path":text("Path to the file to write to"),"content":text("Content to write to the file")}),
            &["path", "content"],
        ),
        tool(
            "edit",
            "Edit the contents of a file by finding and replacing exact text. When editing text from Read output, preserve the exact indentation (tabs or spaces) and omit the line-number prefix, such as `1: `. Never include the prefix in oldString or newString. Write line breaks as \\n; the file's existing CRLF or LF line endings are matched and preserved. To change line endings themselves, make oldString and newString differ only in \\r; that edit applies to the exact bytes. If there is no exact match, the edit retries while ignoring typographic quote, dash, and space variants, then trailing whitespace on each line. The edit fails if oldString is not found. By default, oldString must identify a UNIQUE location. Multiple matches FAIL unless replaceAll is true. Add more surrounding context to disambiguate, or set replaceAll to true to replace every occurrence. Use replaceAll when the change should apply to every occurrence, such as renaming a variable.",
            json!({"path":text("File to edit"),
                "oldString":text("Exact text to find and replace"),
                "newString":text("Text to replace oldString with (must differ from oldString)"),
                "replaceAll":flag("Whether to replace every occurrence of oldString. When false, oldString must match exactly once. Defaults to false.")}),
            &["path", "oldString", "newString"],
        ),
        tool(
            "patch",
            include_str!("../../../../src/tool/patch.txt"),
            json!({"patchText":text("The full patch text describing add, update, and delete operations")}),
            &["patchText"],
        ),
    ]
}
