//! One change of a file: a run of lines Git gives as removed, added or both. It is undone in the
//! file, or kept, which puts it in the next commit.
use super::{
    git::Git,
    patch::{self, Patch},
    repository,
};
use crate::{Failure, Reply, Shared, failure, invalid, terminal::reply, unavailable};
use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use base64::{Engine, prelude::BASE64_STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io,
    path::{Component, Path},
};

/// The first line on a side, and how many: with none, the line they would come before.
type Lines = (u64, u64);

#[derive(Clone, PartialEq, Debug)]
struct Block {
    old: Lines,
    new: Lines,
    /// The lines with their marks, as Git gives them.
    body: Vec<u8>,
}

fn lines(range: &str) -> Option<Lines> {
    let (start, count) = range.split_once(',').unwrap_or((range, "1"));
    let (start, count) = (start.parse::<u64>().ok()?, count.parse().ok()?);
    // Git names the line before when there is none.
    Some((if count == 0 { start + 1 } else { start }, count))
}

impl Block {
    fn opened(line: &[u8]) -> Option<Self> {
        let line = std::str::from_utf8(
            line.strip_prefix(b"@@ -")?
                .split(|own| *own == b'@')
                .next()?,
        );
        let (old, new) = line.ok()?.trim().split_once(" +")?;
        Some(Self {
            old: lines(old)?,
            new: lines(new)?,
            body: vec![],
        })
    }

    fn same(&self, asked: [u64; 4]) -> bool {
        let [old, removed, new, added] = asked;
        self.old == (old, removed) && self.new == (new, added)
    }

    fn numbers(&self) -> [u64; 4] {
        [self.old.0, self.old.1, self.new.0, self.new.1]
    }

    /// A patch of this change alone.
    fn patch(&self, head: &[u8]) -> Vec<u8> {
        let range = |(first, count): Lines| match count {
            0 => format!("{},0", first.saturating_sub(1)),
            _ => format!("{first},{count}"),
        };
        let line = format!("@@ -{} +{} @@\n", range(self.old), range(self.new));
        [head, line.as_bytes(), &self.body].concat()
    }
}

/// What a patch of one file says before its first change, and its changes.
fn read(patch: &[u8]) -> (Vec<u8>, Vec<Block>) {
    let (mut head, mut blocks) = (vec![], Vec::<Block>::new());
    for line in patch.split_inclusive(|own| *own == b'\n') {
        if let Some(block) = Block::opened(line) {
            blocks.push(block);
        } else if let Some(block) = blocks.last_mut() {
            block.body.extend_from_slice(line);
        } else if !line.starts_with(b"old mode ") && !line.starts_with(b"new mode ") {
            // Rights are of the whole file, not of this change.
            head.extend_from_slice(line);
        }
    }
    (head, blocks)
}

/// The changes of the files that have some in the next commit, among those the disk has.
pub async fn kept(git: &Git) -> BTreeMap<String, Vec<[u64; 4]>> {
    let most = super::MOST as u64;
    let staged = git.print(&git.directory, 0, most, &["--cached", "--", "."]);
    let staged = patch::by_file(&staged.await);
    let mut found = BTreeMap::new();
    for (file, patch) in staged {
        let (_, staged) = read(patch.as_bytes());
        let Patch { text, .. } = disk(git, &file).await;
        let (_, mut blocks) = read(text.as_bytes());
        blocks.retain(|own| {
            let same = |other: &Block| other.old == own.old && other.body == own.body;
            staged.iter().any(same)
        });
        if !blocks.is_empty() {
            found.insert(file, blocks.iter().map(Block::numbers).collect());
        }
    }
    found
}

/// What a file has that the last commit does not.
async fn disk(git: &Git, file: &str) -> Patch {
    let most = super::MOST as u64;
    let known = git.print(&git.root, 0, most, &["HEAD", "--", file]).await;
    if !known.text.is_empty() {
        return known;
    }
    git.patch_new(file, 0, most).await
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub enum Order {
    /// Puts the lines of the last commit back in the file.
    Undo {
        file: String,
        block: [u64; 4],
    },
    /// Brings back what `undo` took, while the file is as it left it.
    Restore {
        file: String,
        patch: String,
        state: String,
        kept: bool,
    },
    Keep {
        file: String,
        block: [u64; 4],
    },
    Release {
        file: String,
        block: [u64; 4],
    },
}

fn moved() -> Failure {
    let text = "This file has changed since. Look at its changes again.";
    failure(StatusCode::CONFLICT, "ConflictError", text)
}

/// Names what a file holds, or that there is none.
fn state(git: &Git, file: &str) -> Result<String, Failure> {
    match std::fs::read(git.root.join(file)) {
        Ok(bytes) => Ok(BASE64_STANDARD.encode(Sha256::digest(bytes))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok("none".into()),
        Err(_) => Err(unavailable()),
    }
}

/// Applies a patch, to the files or to the next commit.
async fn apply(git: &Git, patch: &[u8], how: &[&str]) -> Result<bool, Failure> {
    let folder = tempfile::tempdir().map_err(|_| unavailable())?;
    let file = folder.path().join("change");
    std::fs::write(&file, patch).map_err(|_| unavailable())?;
    let name = file.to_string_lossy();
    let form = ["apply", "--unidiff-zero", "--whitespace=nowarn"];
    Ok(git.done(&[&form, how, &[&name]].concat()).await)
}

struct Found {
    head: Vec<u8>,
    block: Block,
    /// The same change in the next commit.
    staged: Option<Block>,
    others: Vec<Block>,
}

async fn find(git: &Git, file: &str, asked: [u64; 4]) -> Result<Found, Failure> {
    // The bytes themselves: a file may hold another encoding.
    let mut patch = git.exact(&["HEAD", "--", file]).await?;
    if patch.is_empty() {
        patch = git.exact(&["--no-index", "--", "/dev/null", file]).await?;
    }
    let (head, blocks) = read(&patch);
    let block = blocks.into_iter().find(|own| own.same(asked));
    let block = block.ok_or_else(moved)?;
    let (_, mut others) = read(&git.exact(&["--cached", "--", file]).await?);
    let same = |own: &Block| own.old == block.old && own.body == block.body;
    let staged = others.iter().position(same).map(|at| others.remove(at));
    Ok(Found {
        head,
        block,
        staged,
        others,
    })
}

pub async fn change(
    State(host): State<Shared>,
    Query(place): Query<super::super::terminal::Scope>,
    Json(order): Json<Order>,
) -> Reply {
    host.live()?;
    let host = place.select(&host).await?;
    let git = repository(&host).ok_or_else(invalid)?;
    let (Order::Undo { file, .. }
    | Order::Restore { file, .. }
    | Order::Keep { file, .. }
    | Order::Release { file, .. }) = &order;
    let inside = |part| matches!(part, Component::Normal(_));
    if file.is_empty() || !Path::new(file).components().all(inside) {
        return Err(invalid());
    }
    let done = |fine: bool| if fine { Ok(()) } else { Err(moved()) };
    let mut told = json!({});
    match &order {
        Order::Undo { file, block } => {
            let found = find(&git, file, *block).await?;
            let patch = found.block.patch(&found.head);
            done(apply(&git, &patch, &["--reverse"]).await?)?;
            if let Some(staged) = &found.staged {
                let staged = staged.patch(&found.head);
                done(apply(&git, &staged, &["--reverse", "--cached"]).await?)?;
            }
            told = json!({"patch":BASE64_STANDARD.encode(back(&found)),"state":state(&git, file)?,
                "kept":found.staged.is_some()});
        }
        Order::Restore {
            file,
            patch,
            state: before,
            kept,
        } => {
            let patch = BASE64_STANDARD.decode(patch).map_err(|_| invalid())?;
            let (head, blocks) = read(&patch);
            let [block] = blocks.as_slice() else {
                return Err(invalid());
            };
            if state(&git, file)? != *before {
                return Err(moved());
            }
            done(apply(&git, &patch, &[]).await?)?;
            if *kept {
                let (_, now) = read(&git.exact(&["HEAD", "--", file]).await?);
                let now = now
                    .iter()
                    .find(|own| own.body == block.body && own.new == block.new);
                if let Some(now) = now {
                    stage(&git, &find(&git, file, now.numbers()).await?).await?;
                } else {
                    // A new file has nothing in the last commit to be told from.
                    done(apply(&git, &block.patch(&head), &["--cached"]).await?)?;
                }
            }
        }
        Order::Keep { file, block } => stage(&git, &find(&git, file, *block).await?).await?,
        Order::Release { file, block } => {
            let found = find(&git, file, *block).await?;
            if let Some(staged) = &found.staged {
                let patch = staged.patch(&found.head);
                done(apply(&git, &patch, &["--reverse", "--cached"]).await?)?;
            }
        }
    }
    let place = git.root.join(file);
    let event = if place.exists() { "change" } else { "unlink" };
    let changed: Value = json!({"file":place,"event":event});
    host.feed.send("filesystem.changed", &changed);
    reply(&host, told)
}

/// The patch that puts a change back where `undo` took it from: other changes stay in the file.
fn back(found: &Found) -> Vec<u8> {
    let mut block = found.block.clone();
    block.old.0 = block.new.0;
    block.patch(&found.head)
}

/// Adds a change to the next commit. Others already there move its place.
async fn stage(git: &Git, found: &Found) -> Result<(), Failure> {
    if found.staged.is_some() {
        return Ok(());
    }
    let mut block = found.block.clone();
    let (first, count) = block.old;
    let before = found
        .others
        .iter()
        .filter(|own| own.old.0 + own.old.1 <= first);
    let (mut start, mut seen) = (first, 0);
    for own in before {
        start = (start + own.new.1).saturating_sub(own.old.1);
        seen += 1;
    }
    let after = found
        .others
        .iter()
        .filter(|own| own.old.0 >= first + count.max(1));
    if seen + after.count() != found.others.len() {
        let text = "Part of these lines is already in the next commit. Change it with Git.";
        return Err(failure(StatusCode::CONFLICT, "ConflictError", text));
    }
    (block.old.0, block.new.0) = (start, start);
    match apply(git, &block.patch(&found.head), &["--cached"]).await? {
        true => Ok(()),
        false => Err(moved()),
    }
}
