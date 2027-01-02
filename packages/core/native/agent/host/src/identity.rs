//! Which project a folder belongs to. Behaves as `resolve` in `packages/core/src/project.ts`, so that
//! both servers give a project the same name.
use super::{passing::FOLDER, vcs::git};
use arccode_server::places::{Found, PASSING, folder_id, hashed};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

struct Said {
    code: Option<i32>,
    text: String,
}

impl Said {
    fn lines(&self) -> impl Iterator<Item = &str> {
        let lines = self.text.lines().map(str::trim);
        lines.filter(|line| !line.is_empty())
    }
}

async fn ask(directory: &Path, arguments: &[&str]) -> Said {
    let mut command = git::command(directory);
    let done = command.args(arguments).stdout(Stdio::piped()).output();
    done.await.map_or(
        Said {
            code: None,
            text: String::new(),
        },
        |done| Said {
            code: done.status.code(),
            text: String::from_utf8_lossy(&done.stdout).into_owned(),
        },
    )
}

/// The name an earlier version left in the repository.
fn left(folder: &Path) -> Option<String> {
    let name = std::fs::read_to_string(folder.join("opencode")).ok()?;
    let name = name.trim();
    (!name.is_empty() && !name.contains(char::is_control)).then(|| name.to_owned())
}

/// The same for every way to write the address of a repository.
fn address(remote: &str) -> Option<String> {
    let remote = remote.trim();
    let (host, name) = match url::Url::parse(remote) {
        Ok(url) if url.scheme() == "file" => return None,
        Ok(url) => (url.host_str()?.to_owned(), url.path().to_owned()),
        Err(_) => {
            let (host, name) = remote.split_once(':')?;
            let host = host.split_once('@').map_or(host, |(_, host)| host);
            if host.contains(['/', '@']) {
                return None;
            }
            (host.to_owned(), name.to_owned())
        }
    };
    let name = name.trim_start_matches('/');
    let plain = name.strip_suffix('/').unwrap_or(name);
    let name = plain.strip_suffix(".git").unwrap_or(name);
    let name = name.trim_end_matches('/');
    (!host.is_empty() && !name.is_empty()).then(|| format!("{}/{name}", host.to_lowercase()))
}

async fn git(marker: &Path) -> Option<Found> {
    let asked = ["--git-dir", "--git-common-dir", "--show-toplevel"];
    let said = ask(marker, &[&["rev-parse"][..], &asked].concat()).await;
    let mut lines = said.lines().map(|line| marker.join(line));
    let (own, common) = (lines.next()?, lines.next()?);
    let directory = lines.next().unwrap_or_else(|| marker.to_owned());
    let previous = left(&common);
    let remote = ask(&directory, &["remote", "get-url", "origin"]).await;
    let remote = remote.lines().next().and_then(address);
    let mut id = remote.map(|address| hashed(&format!("git-remote:{address}")));
    id = id.or_else(|| previous.clone());
    if id.is_none() {
        let roots = ask(&directory, &["rev-list", "--max-parents=0", "HEAD"]).await;
        let first = roots.lines().min().map(String::from);
        id = first.filter(|_| roots.code == Some(0));
    }
    let canonical = if own == common {
        directory.clone()
    } else {
        let listed = ask(&directory, &["worktree", "list", "--porcelain"]).await;
        let main = listed
            .lines()
            .find_map(|line| line.strip_prefix("worktree "));
        main.map_or_else(|| directory.clone(), |main| directory.join(main))
    };
    let real = canonical.canonicalize().unwrap_or(canonical.clone());
    Some(Found {
        id: id.unwrap_or_else(|| folder_id(&real)),
        previous,
        directory,
        canonical,
        vcs: Some("git"),
    })
}

async fn mercurial(top: PathBuf) -> Found {
    let previous = left(&top.join(".hg"));
    let mut id = previous.clone();
    if id.is_none() {
        let mut command = git::tool("hg", &top);
        let asked = ["log", "-r", "roots(all())", "-T", "{node}\n"];
        let command = command.args(asked).env("HGPLAIN", "1");
        let done = command.stdout(Stdio::piped()).output().await;
        let done = done.ok().filter(|done| done.status.success());
        let text = done.map(|done| String::from_utf8_lossy(&done.stdout).into_owned());
        let roots = text.iter().flat_map(|text| text.lines());
        let first = roots.filter(|line| !line.is_empty()).min();
        id = first.map(String::from);
    }
    Found {
        id: id.unwrap_or_else(|| folder_id(&top)),
        previous,
        directory: top.clone(),
        canonical: top,
        vcs: Some("hg"),
    }
}

/// `folders` holds those of conversations without a project.
pub async fn find(directory: &Path, folders: &Path) -> Found {
    let real = directory.canonicalize();
    let directory = real.unwrap_or_else(|_| directory.to_owned());
    let plain = |id| Found {
        id,
        previous: None,
        directory: directory.clone(),
        canonical: directory.clone(),
        vcs: None,
    };
    if let Some(id) = scratch_id(&directory, folders) {
        return plain(id);
    }
    if directory.parent() == Some(&folders.join(FOLDER))
        && let Some(name) = directory.file_name().and_then(|name| name.to_str())
        && uuid(name)
    {
        return plain(format!("{PASSING}{name}"));
    }
    let marked = |folder: &&Path| {
        [".git", ".hg"]
            .iter()
            .any(|name| folder.join(name).exists())
    };
    if let Some(top) = directory.ancestors().find(marked) {
        if !top.join(".git").exists() {
            return mercurial(top.to_owned()).await;
        }
        if let Some(found) = git(top).await {
            return found;
        }
    }
    plain(folder_id(&directory))
}

pub(super) fn scratch_id(directory: &Path, folders: &Path) -> Option<String> {
    let group = ["scratch", "scratch-code"]
        .into_iter()
        .find(|group| directory.parent() == Some(&folders.join(group)))?;
    let name = directory.file_name()?.to_str()?;
    uuid(name).then(|| format!("{group}-{name}"))
}

pub(super) fn uuid(name: &str) -> bool {
    name.len() == 36
        && name.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_has_one_form() {
        for (remote, same) in [
            ("https://GitHub.com/a/b.git", Some("github.com/a/b")),
            (
                "https://user:key@github.com:443/a/b/",
                Some("github.com/a/b"),
            ),
            ("ssh://git@github.com/a/b.git/", Some("github.com/a/b")),
            ("git@github.com:a/b.git", Some("github.com/a/b")),
            // Reads as an unknown kind of address, there too.
            ("github.com:a/b", None),
            ("file:///srv/b.git", None),
            ("/srv/b.git", None),
            ("../b", None),
            ("", None),
        ] {
            assert_eq!(address(remote).as_deref(), same, "{remote}");
        }
    }
}
