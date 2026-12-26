//! The files of a project at each step, to show what the model changed and to take it back. Behaves
//! as `packages/core/src/snapshot.ts`: trees in a Git store of their own, beside the database, which
//! reads the objects of the project's repository and never writes to it.
use super::{
    files,
    vcs::{git, patch},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Mutex, OnceCell},
};

/// Larger files Git does not know yet are left out.
const LARGE: u64 = 2 * 1024 * 1024;
/// Loose objects, and packs, that are worth combining.
const LOOSE: usize = 2048;
const PACKS: usize = 16;
const PACK_EVERY: Duration = Duration::from_secs(10 * 60);
/// Names given to one command.
const NAMES: usize = 500;
/// What patches may take together.
const MOST: usize = 10_000_000;
/// The project's own settings must not change what is kept.
const CONFIG: &str = "\n[core]
\tautocrlf = false
\tlongpaths = true
\tsymlinks = true
\tfsmonitor = false
\tuntrackedCache = true
\tsplitIndex = false
[feature]
\tmanyFiles = true
[index]
\tversion = 4
\tthreads = true
";

type Outcome<T> = Result<T, String>;

pub struct Snapshots {
    enabled: bool,
    data: PathBuf,
    /// Holds a store for each repository the project was in.
    folder: PathBuf,
    /// Whether the folder is too much to copy.
    broad: OnceCell<bool>,
    /// One at a time writes to the store.
    state: Mutex<State>,
}

impl Default for Snapshots {
    fn default() -> Self {
        Self::new(false, PathBuf::new(), "")
    }
}

#[derive(Default)]
struct State {
    /// The tree of the index as it is.
    tree: Option<String>,
    /// Files left out for their size, with what they looked like then.
    large: BTreeMap<String, String>,
    packed: Option<Instant>,
    /// Why the last attempt failed, to say it once.
    failed: Option<String>,
}

struct Repository {
    /// Where the store is.
    store: PathBuf,
    root: PathBuf,
    /// The project's own, for what it ignores.
    own: PathBuf,
    /// What its worktrees share.
    common: PathBuf,
}

fn names(bytes: &[u8]) -> Vec<String> {
    let names = bytes
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty());
    names
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect()
}

fn list<'a>(names: impl IntoIterator<Item = &'a String>) -> Vec<u8> {
    let names = names.into_iter().flat_map(|name| [name.as_str(), "\0"]);
    names.collect::<String>().into_bytes()
}

fn literal(name: &str) -> String {
    format!(":(literal){name}")
}

/// Runs Git, and fails with what it says of the error. More than `most` bytes are left unread.
async fn run(
    store: &Path,
    root: &Path,
    arguments: &[&str],
    input: Option<Vec<u8>>,
    accepted: &[i32],
    most: u64,
) -> Outcome<Vec<u8>> {
    let work = async {
        let mut command = git::command(root);
        command
            .arg("--no-optional-locks")
            .arg("--git-dir")
            .arg(store)
            .arg("--work-tree")
            .arg(root)
            .args(arguments)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let feed = child.stdin.take();
        let give = async {
            if let (Some(mut feed), Some(input)) = (feed, input) {
                // Git may stop reading early, and then says why.
                let _ = feed.write_all(&input).await;
            }
        };
        let (output, error) = (child.stdout.take(), child.stderr.take());
        let (output, error) = output.zip(error).ok_or(io::ErrorKind::BrokenPipe)?;
        let (mut bytes, mut said) = (Vec::new(), String::new());
        let take = async {
            let mut output = output.take(most);
            let read = output.read_to_end(&mut bytes).await;
            // Nothing reads the rest, so that Git stops.
            drop(output);
            read
        };
        let mut error = error.take(4096);
        let (read, _, ()) = tokio::join!(take, error.read_to_string(&mut said), give);
        read?;
        drop(error);
        Ok((child.wait().await?, bytes, said))
    };
    let (status, bytes, said) = work.await.map_err(|error: io::Error| error.to_string())?;
    let known = status.success() || status.code().is_some_and(|code| accepted.contains(&code));
    if known || bytes.len() as u64 == most {
        return Ok(bytes);
    }
    let said = said.trim();
    let name = arguments.iter().find(|name| !name.starts_with('-'));
    Err(format!("git {}: {said}", name.unwrap_or(&"")))
}

/// What a file looks like, when it is too large.
fn stamp(path: &Path) -> Option<String> {
    let info = fs::symlink_metadata(path).ok()?;
    let at = info.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    (info.is_file() && info.len() > LARGE).then(|| format!("{}:{}", info.len(), at.as_nanos()))
}

impl Repository {
    async fn find(folder: &Path, directory: &Path) -> Outcome<Self> {
        let root = files::repository(directory).ok_or("The project is not a Git repository")?;
        let root = root.canonicalize().map_err(|error| error.to_string())?;
        let mut command = git::command(&root);
        let asked = ["rev-parse", "--git-dir", "--git-common-dir"];
        let done = command.args(asked).stdout(Stdio::piped()).output().await;
        let done = done.map_err(|error| error.to_string())?;
        let text = String::from_utf8_lossy(&done.stdout).into_owned();
        let mut lines = text.lines().map(|line| root.join(line));
        let (own, common) = lines.next().zip(lines.next()).ok_or("git rev-parse")?;
        // Two folders of one repository are kept apart: each writes on its own.
        let name = Sha256::digest(directory.as_os_str().as_encoded_bytes());
        let name = name.iter().take(10).map(|byte| format!("{byte:02x}"));
        Ok(Self {
            store: folder.join(name.collect::<String>()),
            root,
            own,
            common,
        })
    }

    async fn git(&self, arguments: &[&str], input: Option<Vec<u8>>) -> Outcome<Vec<u8>> {
        run(&self.store, &self.root, arguments, input, &[], u64::MAX).await
    }

    /// Makes the store beside its place, so that half of one is never used.
    async fn prepare(&self) -> Outcome<()> {
        if self.store.join("HEAD").exists() {
            // Nobody else writes here: this one was left by a command that was cut off.
            let _ = fs::remove_file(self.store.join("index.lock"));
            return Ok(());
        }
        let part = self.store.with_extension("part");
        let _ = fs::remove_dir_all(&part);
        let failed = |error: io::Error| error.to_string();
        fs::create_dir_all(&part).map_err(failed)?;
        run(&part, &self.root, &["init", "--quiet"], None, &[], u64::MAX).await?;
        let config = part.join("config");
        let text = fs::read_to_string(&config).map_err(failed)? + CONFIG;
        fs::write(config, text).map_err(failed)?;
        let info = part.join("objects/info");
        fs::create_dir_all(&info).map_err(failed)?;
        let objects = self.common.join("objects");
        let objects = [objects.as_os_str().as_encoded_bytes(), b"\n"].concat();
        fs::write(info.join("alternates"), objects).map_err(failed)?;
        // What Git knows of the files on disk saves reading them all.
        if self.seed(&part.join("index")).is_err() {
            let _ = fs::remove_file(part.join("index"));
        }
        fs::rename(&part, &self.store).map_err(failed)
    }

    fn seed(&self, target: &Path) -> io::Result<()> {
        let shared = fs::read_dir(&self.own)?.flatten().any(|entry| {
            let name = entry.file_name();
            name.to_string_lossy().starts_with("sharedindex.")
        });
        // Half of a split index says nothing.
        if shared {
            return Ok(());
        }
        let source = self.own.join("index");
        let at = fs::metadata(&source)?.modified()?;
        fs::copy(source, target)?;
        // Git compares the files with this time to know which may have changed since.
        fs::File::options()
            .write(true)
            .open(target)?
            .set_modified(at)
    }

    /// Those the project's own rules leave out.
    async fn ignored(&self, names: &[String]) -> Outcome<BTreeSet<String>> {
        if names.is_empty() {
            return Ok(BTreeSet::new());
        }
        let asked = ["check-ignore", "--no-index", "--stdin", "-z"];
        let input = Some(list(names));
        let found = run(&self.own, &self.root, &asked, input, &[1], u64::MAX).await?;
        Ok(self::names(&found).into_iter().collect())
    }

    async fn capture(&self, scope: &str, state: &mut State) -> Outcome<String> {
        let scope = literal(scope);
        let exclude = self.common.join("info/exclude");
        let exclude = exclude
            .is_file()
            .then(|| format!("--exclude-from={}", exclude.display()));
        let mut others = vec!["ls-files", "--others"];
        others.extend(exclude.as_deref());
        others.extend(["--exclude-standard", "-z", "--", &scope]);
        let known = ["diff-files", "--name-only", "-z", "--", &scope];
        let (known, others) = tokio::join!(self.git(&known, None), self.git(&others, None));
        // Another repository inside is listed as a folder, and kept as a link to its commit.
        let bare = |bytes: Vec<u8>| {
            let names = names(&bytes).into_iter();
            names.map(|name| name.trim_end_matches('/').to_owned())
        };
        let known = bare(known?).collect::<Vec<_>>();
        let mut large = BTreeMap::new();
        let mut fresh = Vec::new();
        for name in bare(others?) {
            let seen = stamp(&self.root.join(&name));
            match state.large.get(&name) {
                Some(last) if seen.as_ref() == Some(last) => {
                    large.insert(name, last.clone());
                }
                _ => fresh.push((name, seen)),
            }
        }
        let mut asked = known.clone();
        asked.extend(fresh.iter().map(|(name, _)| name.clone()));
        let ignored = self.ignored(&asked).await?;
        let mut added = Vec::new();
        for (name, seen) in fresh {
            if ignored.contains(&name) {
                continue;
            }
            match seen {
                Some(seen) => {
                    large.insert(name, seen);
                }
                None => added.push(name),
            }
        }
        state.large = large;
        let (removed, kept) = known
            .into_iter()
            .partition::<Vec<_>, _>(|name| ignored.contains(name));
        // A file that became a repository is dropped by its first line and linked by the second.
        let inner = kept
            .iter()
            .filter(|name| self.root.join(name).join(".git").exists());
        added.extend(kept.iter().chain(inner).cloned());
        if let Some(tree) = &state.tree
            && added.is_empty()
            && removed.is_empty()
        {
            return Ok(tree.clone());
        }
        state.tree = None;
        if !removed.is_empty() {
            let asked = ["update-index", "--force-remove", "-z", "--stdin"];
            self.git(&asked, Some(list(&removed))).await?;
        }
        if !added.is_empty() {
            let asked = ["update-index", "--add", "--remove", "--replace", "-z"];
            let asked = [&asked[..], &["--stdin"]].concat();
            self.git(&asked, Some(list(&added))).await?;
        }
        let tree = self.git(&["write-tree"], None).await?;
        let tree = String::from_utf8_lossy(&tree).trim().to_owned();
        if !matches!(tree.len(), 40 | 64) {
            return Err(format!("Invalid tree: {tree}"));
        }
        state.tree = Some(tree.clone());
        Ok(tree)
    }

    async fn changed(&self, from: &str, to: &str) -> Outcome<Vec<String>> {
        let asked = ["diff", "--name-only", "--no-renames", "-z", from, to];
        let mut found = names(&self.git(&asked, None).await?);
        let ignored = self.ignored(&found).await?;
        found.retain(|name| !ignored.contains(name));
        Ok(found)
    }

    async fn compare(
        &self,
        ends: [&str; 2],
        lines: u32,
        within: &[String],
        left: &mut usize,
    ) -> Outcome<Vec<Value>> {
        let literal = "--literal-pathspecs";
        let common = ["--no-ext-diff", "--no-renames", ends[0], ends[1], "--"];
        let common = common.into_iter().chain(within.iter().map(String::as_str));
        let common = common.collect::<Vec<_>>();
        let ask = |form: &[&'static str]| [&[literal, "diff"][..], form, &common].concat();
        let (status, counts) = (ask(&["--name-status", "-z"]), ask(&["--numstat", "-z"]));
        let lines = format!("--unified={lines}");
        let quote = [literal, "-c", "core.quotepath=false", "diff", &lines];
        let text = [&quote[..], &common].concat();
        let (status, counts, text) = tokio::join!(
            self.git(&status, None),
            self.git(&counts, None),
            run(&self.store, &self.root, &text, None, &[], MOST as u64)
        );
        let counts = names(&counts?);
        let counts = counts.iter().filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            let (added, deleted) = (fields.next()?, fields.next()?);
            Some((fields.next()?, (added.parse().ok(), deleted.parse().ok())))
        });
        let counts = counts.collect::<BTreeMap<_, (Option<u64>, Option<u64>)>>();
        let text = text?;
        let mut patches = patch::by_file(&patch::Patch {
            text: String::from_utf8_lossy(&text).into_owned(),
            truncated: text.len() == MOST,
        });
        let status = names(&status?);
        let mut rows = Vec::new();
        for [code, file] in status.as_chunks::<2>().0 {
            let (added, deleted) = counts.get(file.as_str()).copied().unwrap_or_default();
            let shown = match (added, patches.remove(file)) {
                // Not text.
                (None, _) => String::new(),
                (_, Some(text)) if text.len() <= *left => {
                    *left -= text.len();
                    text
                }
                _ => patch::empty(file),
            };
            let status = match code.as_bytes().first() {
                Some(b'A') => "added",
                Some(b'D') => "deleted",
                _ => "modified",
            };
            rows.push(
                json!({"file":file,"patch":shown,"additions":added.unwrap_or(0),
                "deletions":deleted.unwrap_or(0),"status":status}),
            );
        }
        Ok(rows)
    }

    /// Puts files back that do not depend on each other.
    async fn put_back(&self, files: &[(&String, &String)]) -> Outcome<()> {
        let mut groups = BTreeMap::<&String, Vec<&String>>::new();
        for (file, tree) in files {
            groups.entry(tree).or_default().push(file);
        }
        let mut absent = Vec::new();
        let mut present = Vec::new();
        for (tree, files) in groups {
            let mut known = BTreeSet::new();
            for some in files.chunks(NAMES) {
                let asked = some.iter().map(|file| literal(file)).collect::<Vec<_>>();
                let asked = asked.iter().map(String::as_str);
                let asked = ["ls-tree", "--name-only", "--full-tree", "-z", tree, "--"]
                    .into_iter()
                    .chain(asked);
                let found = self.git(&asked.collect::<Vec<_>>(), None).await?;
                known.extend(names(&found));
            }
            let (kept, gone) = files
                .into_iter()
                .partition::<Vec<_>, _>(|file| known.contains(*file));
            absent.extend(gone);
            if !kept.is_empty() {
                present.push((tree, kept));
            }
        }
        // First, so that a file that cannot be removed does not stop the others.
        for (tree, files) in present {
            let files = files.into_iter().map(|file| literal(file));
            let files = list(&files.collect::<Vec<_>>());
            let asked = ["checkout", tree, "--pathspec-from-file=-"];
            let asked = [&asked[..], &["--pathspec-file-nul"]].concat();
            self.git(&asked, Some(files)).await?;
        }
        for file in absent {
            let path = self.root.join(file);
            let done = match fs::symlink_metadata(&path) {
                Ok(info) if info.is_dir() => fs::remove_dir_all(&path),
                Ok(_) => fs::remove_file(&path),
                Err(_) => Ok(()),
            };
            done.map_err(|error| format!("Failed to remove {file}: {error}"))?;
        }
        Ok(())
    }

    /// Combines loose objects and small packs. No name points to a tree, so that Git's own cleaning
    /// would delete them all: only what is found again in the new pack goes.
    async fn pack(&self) -> Outcome<()> {
        let failed = |error: io::Error| error.to_string();
        let objects = self.store.join("objects");
        let hexadecimal = |name: &str| name.bytes().all(|byte| byte.is_ascii_hexdigit());
        let mut loose = BTreeMap::new();
        for folder in fs::read_dir(&objects).map_err(failed)?.flatten() {
            let first = folder.file_name().to_string_lossy().into_owned();
            if first.len() != 2 || !hexadecimal(&first) {
                continue;
            }
            for entry in fs::read_dir(folder.path()).map_err(failed)?.flatten() {
                let rest = entry.file_name().to_string_lossy().into_owned();
                if matches!(rest.len(), 38 | 62) && hexadecimal(&rest) {
                    loose.insert(format!("{first}{rest}"), entry.path());
                }
            }
        }
        let folder = objects.join("pack");
        let packs = fs::read_dir(&folder).into_iter().flatten().flatten();
        let packs = packs.map(|entry| entry.path());
        let packs = packs.filter(|path| path.extension().is_some_and(|kind| kind == "idx"));
        let mut packs = packs.collect::<Vec<_>>();
        if packs.len() < PACKS {
            packs.clear();
        }
        if loose.len() < LOOSE && packs.is_empty() {
            return Ok(());
        }
        let mut wanted = loose.keys().cloned().collect::<BTreeSet<_>>();
        for pack in &packs {
            wanted.extend(self.packed(pack).await?);
        }
        let place = folder.join("pack").to_string_lossy().into_owned();
        let asked = ["-c", "pack.threads=2", "-c", "pack.windowMemory=64m"];
        let asked = [&asked[..], &["pack-objects", "-q", "--non-empty", &place]].concat();
        let ids = wanted.iter().flat_map(|id| [id.as_str(), "\n"]);
        let made = self
            .git(&asked, Some(ids.collect::<String>().into_bytes()))
            .await?;
        let mut new = BTreeSet::new();
        for name in String::from_utf8_lossy(&made).split_whitespace() {
            let index = folder.join(format!("pack-{name}.idx"));
            for id in self.packed(&index).await? {
                wanted.remove(&id);
            }
            new.insert(index);
        }
        if !wanted.is_empty() {
            return Err(format!(
                "{} objects missing from the new pack",
                wanted.len()
            ));
        }
        for path in loose.values() {
            let _ = fs::remove_file(path);
        }
        for index in packs.iter().filter(|index| !new.contains(*index)) {
            // The index first: one without its pack would be an error.
            for kind in ["idx", "pack", "rev", "bitmap", "mtimes"] {
                let _ = fs::remove_file(index.with_extension(kind));
            }
        }
        Ok(())
    }

    /// The objects of a pack.
    async fn packed(&self, index: &Path) -> Outcome<Vec<String>> {
        let bytes = fs::read(index).map_err(|error| error.to_string())?;
        let listed = self.git(&["show-index"], Some(bytes)).await?;
        let listed = String::from_utf8_lossy(&listed).into_owned();
        let ids = listed.lines().filter_map(|line| line.split(' ').nth(1));
        Ok(ids.map(String::from).collect())
    }
}

/// Whether files can be put back together: none inside another, and no name that a disk may take
/// for another one.
fn apart(files: &BTreeMap<String, String>) -> bool {
    let usual = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| matches!(byte, b' '..=b'~') && !b"\\:".contains(&byte))
            && !part.ends_with(['.', ' '])
    };
    let folded = files.keys().map(|file| file.to_lowercase());
    let folded = folded.collect::<BTreeSet<_>>();
    folded.len() == files.len()
        && files.keys().all(|file| file.split('/').all(usual))
        && folded.iter().all(|file| {
            let above = file.match_indices('/').map(|(at, _)| &file[..at]);
            !above.into_iter().any(|above| folded.contains(above))
        })
}

impl Snapshots {
    pub fn new(enabled: bool, data: PathBuf, project: &str) -> Self {
        Self {
            enabled,
            folder: data.join("snapshot").join(project),
            data,
            broad: OnceCell::new(),
            state: Mutex::default(),
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// A home folder under Git would be copied at every step, with this very store.
    async fn broad(&self, directory: &Path) -> bool {
        let look = || async {
            let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
            let home = env::home_dir().map(|home| real(&home));
            let place = real(directory);
            let broad = place.parent().is_none()
                || home.as_ref() == Some(&place)
                || real(&self.data).starts_with(&place);
            if broad {
                eprintln!("ArcCode does not keep the changes of {}.", place.display());
            }
            broad
        };
        *self.broad.get_or_init(look).await
    }

    /// The tree of the project as it is now, when it is in a Git repository.
    pub async fn capture(&self, directory: &Path) -> Option<String> {
        if !self.enabled || files::repository(directory).is_none() || self.broad(directory).await {
            return None;
        }
        let mut state = self.state.lock().await;
        let work = async {
            let repository = Repository::find(&self.folder, directory).await?;
            repository.prepare().await?;
            let place = directory
                .canonicalize()
                .map_err(|error| error.to_string())?;
            let scope = place.strip_prefix(&repository.root);
            let scope = scope.map_err(|_| "The folder is outside its repository")?;
            let scope = scope.to_string_lossy();
            let scope = if scope.is_empty() { "." } else { &scope };
            let tree = repository.capture(scope, &mut state).await?;
            if state.packed.is_none_or(|last| last.elapsed() > PACK_EVERY) {
                state.packed = Some(Instant::now());
                if let Err(reason) = repository.pack().await {
                    eprintln!("ArcCode could not pack the changes it keeps: {reason}");
                }
            }
            Ok::<_, String>(tree)
        };
        match work.await {
            Ok(tree) => {
                state.failed = None;
                Some(tree)
            }
            Err(reason) => {
                if state.failed.as_ref() != Some(&reason) {
                    eprintln!("ArcCode could not keep the state of the project: {reason}");
                }
                state.failed = Some(reason);
                None
            }
        }
    }

    /// The files that differ between two trees, except those the project ignores.
    pub async fn files(&self, directory: &Path, from: &str, to: &str) -> Outcome<Vec<String>> {
        if from == to {
            return Ok(vec![]);
        }
        let repository = Repository::find(&self.folder, directory).await?;
        repository.changed(from, to).await
    }

    /// What differs between two trees, in the files of `within` or in all of them.
    pub async fn diff(
        &self,
        directory: &Path,
        ends: [&str; 2],
        lines: u32,
        within: Option<&[String]>,
    ) -> Outcome<Vec<Value>> {
        if ends[0] == ends[1] || within.is_some_and(<[_]>::is_empty) {
            return Ok(vec![]);
        }
        let repository = Repository::find(&self.folder, directory).await?;
        let mut left = MOST;
        let mut rows = Vec::new();
        for some in within.map_or(vec![&[][..]], |within| within.chunks(NAMES).collect()) {
            rows.extend(repository.compare(ends, lines, some, &mut left).await?);
        }
        let named = |row: &Value| row["file"].as_str().unwrap_or_default().to_owned();
        let ignored = rows.iter().map(named).collect::<Vec<_>>();
        let ignored = repository.ignored(&ignored).await?;
        rows.retain(|row| !ignored.contains(&named(row)));
        Ok(rows)
    }

    /// Gives files the content they have in a tree, each its own, and removes those that are not in it.
    pub async fn restore(&self, directory: &Path, files: &BTreeMap<String, String>) -> Outcome<()> {
        if files.is_empty() {
            return Ok(());
        }
        if !self.enabled {
            return Err("The changes of this project are not kept".into());
        }
        let inside = |file: &String| {
            let mut parts = Path::new(file).components();
            !file.is_empty() && parts.all(|part| matches!(part, Component::Normal(_)))
        };
        if let Some(file) = files.keys().find(|file| !inside(file)) {
            return Err(format!("Path escapes the project: {file}"));
        }
        let mut state = self.state.lock().await;
        // Checking out writes to the index too.
        state.tree = None;
        let repository = Repository::find(&self.folder, directory).await?;
        repository.prepare().await?;
        let files_and_trees = files.iter().collect::<Vec<_>>();
        if apart(files) {
            return repository.put_back(&files_and_trees).await;
        }
        for one in files_and_trees.chunks(1) {
            repository.put_back(one).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_a_disk_confuses_are_put_back_one_at_a_time() {
        let of = |names: &[&str]| {
            let names = names.iter().map(|name| ((*name).to_owned(), String::new()));
            apart(&names.collect())
        };
        assert!(of(&["a/b", "a/c", "ab"]));
        for confused in [&["a", "a/b"][..], &["A", "a"], &["é"], &["a. "], &["a//b"]] {
            assert!(!of(confused), "{confused:?}");
        }
    }

    #[tokio::test]
    async fn a_store_is_packed_without_losing_anything() {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let project = project.path().canonicalize().unwrap();
        let init = git::command(&project).args(["init", "-q"]).status().await;
        assert!(init.unwrap().success());
        for number in 0..LOOSE {
            fs::write(project.join(format!("{number}")), format!("{number}")).unwrap();
        }
        let kept = Snapshots::new(true, data.path().to_owned(), "global");
        let first = kept.capture(&project).await.unwrap();
        let repository = Repository::find(&kept.folder, &project).await.unwrap();
        let packs = fs::read_dir(repository.store.join("objects/pack")).unwrap();
        assert!(packs.count() >= 2);
        assert!(
            !repository
                .store
                .join("objects/00")
                .read_dir()
                .is_ok_and(|mut left| left.next().is_some())
        );
        fs::write(project.join("7"), "changed").unwrap();
        let second = kept.capture(&project).await.unwrap();
        assert_eq!(kept.files(&project, &first, &second).await.unwrap(), ["7"]);
        let back = BTreeMap::from([("7".to_owned(), first)]);
        kept.restore(&project, &back).await.unwrap();
        assert_eq!(fs::read_to_string(project.join("7")).unwrap(), "7");
    }
}
