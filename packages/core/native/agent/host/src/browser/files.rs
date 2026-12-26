//! Files that go to the pages and come from them. Only this side reads or writes on this computer.
use super::{
    super::{
        access::Wanted,
        builtin::{Halt, approve},
        connect, files,
    },
    FILES, File,
    tools::Ask,
};
use arccode_tools::path::{Kind, Root, Target, external, show};
use base64::{Engine, prelude::BASE64_STANDARD};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::LazyLock,
};
use url::Url;

/// Where a link into a file points in it.
static LINES: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:#L\d+(?:C\d+)?(?:-L?\d+(?:C\d+)?)?|:\d+(?::\d+)?(?:-\d+(?::\d+)?)?:?)$")
        .ok()
});

/// A conversation has a folder of its own, whatever its name.
pub fn exports(folder: &Path, sid: &str) -> PathBuf {
    folder.join(format!("{:x}", Sha256::digest(sid)))
}

/// Asks for the same approvals as the tools that read and change files.
pub async fn authorize(ask: &Ask<'_>, action: &str, targets: &[Target]) -> Result<(), Halt> {
    let paths = targets.iter().map(|own| show(&own.absolute));
    let about = json!({"input":{"paths":paths.collect::<Vec<_>>()}});
    let outside = external(&targets.iter().collect::<Vec<_>>());
    if let Some(outside) = &outside {
        let wanted = Wanted {
            action: outside.action,
            resources: &outside.resources,
            save: &[],
            metadata: &about,
        };
        approve(ask.host, ask.sid, ask.mid, ask.call, &wanted).await?;
    }
    let resources = targets.iter().map(|own| own.resource.clone());
    let resources = resources.collect::<Vec<_>>();
    let exact = outside.is_none() && !resources.iter().any(|own| own.contains(['*', '?']));
    let wanted = Wanted {
        action,
        resources: &resources,
        save: if exact { &resources } else { &[] },
        metadata: &about,
    };
    approve(ask.host, ask.sid, ask.mid, ask.call, &wanted).await
}

fn resolve(root: &Root, path: &Path) -> Target {
    root.resolve(&path.to_string_lossy(), Kind::File)
}

fn unread(error: impl std::fmt::Display) -> Halt {
    Halt::Refused(format!(
        "Cannot read browser files on the server. Upload paths are on the server, not the desktop. Check that each path exists, is a file, and is readable on the server; correct paths or select smaller files before retrying. Details: {error}"
    ))
}

fn unsaved(error: impl std::fmt::Display) -> Halt {
    Halt::Refused(format!(
        "Cannot save browser files on the server. The browser may have completed the capture, but no server-local export is confirmed. Check free space and write access on the server. Use browser.files.list({{tabID}}) and browser.files.get({{tabID,fileID}}) to retrieve an existing completed capture instead of repeating its browser action. Details: {error}"
    ))
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, Halt> {
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|_| super::super::unavailable().into())
}

fn mime(name: &str) -> &'static str {
    let end = Path::new(name).extension().and_then(|own| own.to_str());
    match end.unwrap_or_default().to_lowercase().as_str() {
        "txt" => "text/plain",
        "csv" => "text/csv",
        "json" => "application/json",
        "html" => "text/html",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        _ => "application/octet-stream",
    }
}

/// The files to give to a page, as the app reads them.
pub async fn uploads(ask: &Ask<'_>, root: &Root, paths: &[&str]) -> Result<Vec<Value>, Halt> {
    let targets = paths.iter().map(|path| root.resolve(path, Kind::File));
    let targets = targets.collect::<Vec<_>>();
    authorize(ask, "read", &targets).await?;
    let typed = targets.iter().map(|own| own.absolute.clone());
    let typed = typed.collect::<Vec<_>>();
    let known = typed.clone();
    let real = blocking(move || {
        known
            .iter()
            .map(fs::canonicalize)
            .collect::<io::Result<Vec<_>>>()
    });
    let real = real.await?.map_err(unread)?;
    // What a link leads to needs an approval of its own.
    let pairs = real.iter().zip(&typed);
    let changed = pairs.filter(|(real, typed)| real != typed);
    let changed = changed
        .map(|(real, _)| resolve(root, real))
        .collect::<Vec<_>>();
    if !changed.is_empty() {
        authorize(ask, "read", &changed).await?;
    }
    let names = typed.iter().map(|path| {
        let name = path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    });
    let names = names.collect::<Vec<_>>();
    blocking(move || {
        let mut left = FILES as u64;
        let own = real.iter().zip(names);
        own.map(|(path, name)| {
            let info = fs::metadata(path).map_err(unread)?;
            if !info.is_file() {
                return Err(unread("Upload paths must name regular files."));
            }
            let much = || unread("The selected upload files exceed 5 MiB in total.");
            if info.len() > left {
                return Err(much());
            }
            let bytes = fs::read(path).map_err(unread)?;
            left = left.checked_sub(bytes.len() as u64).ok_or_else(much)?;
            let id = connect::uuid().map_err(Halt::from)?;
            Ok(json!({"id":format!("file_{id}"),"name":name,"mime":mime(&name),"data":BASE64_STANDARD.encode(bytes)}))
        })
        .collect()
    })
    .await?
}

/// A name that is only that, on any computer.
fn plain(name: &str) -> String {
    let letter = |own: char| {
        if own.is_ascii_alphanumeric() || matches!(own, '.' | '_' | '-') {
            own
        } else {
            '_'
        }
    };
    let clean = name.chars().map(letter).collect::<String>();
    let clean = &clean[clean.len().saturating_sub(160)..];
    let stem = clean.split('.').next().unwrap_or_default().to_lowercase();
    let device = matches!(&*stem, "con" | "prn" | "aux" | "nul")
        || ["com", "lpt"].iter().any(|own| {
            let rest = stem.strip_prefix(own);
            rest.is_some_and(|rest| matches!(rest.as_bytes(), [b'1'..=b'9']))
        });
    if matches!(clean, "" | "." | "..") || device {
        return "capture".into();
    }
    clean.into()
}

/// Saves what a page gave and tells where.
pub async fn save(ask: &Ask<'_>, root: &Root, files: Vec<File>) -> Result<Vec<Value>, Halt> {
    let id = connect::uuid().map_err(Halt::from)?;
    let folder = exports(&ask.host.browsers.folder, ask.sid).join(id);
    let paths = files.iter().enumerate();
    let paths = paths.map(|(at, file)| folder.join(at.to_string()).join(plain(&file.name)));
    let paths = paths.collect::<Vec<_>>();
    let targets = paths.iter().map(|path| resolve(root, path));
    authorize(ask, "edit", &targets.collect::<Vec<_>>()).await?;
    if files.iter().map(|file| file.bytes.len()).sum::<usize>() > FILES {
        return Err(unsaved(
            "Capture files exceed the 5 MiB total transfer limit. Use a smaller screenshot, a shorter trace/profile, or a smaller page for heap capture; do not retry the identical capture.",
        ));
    }
    blocking(move || {
        let own = files.into_iter().zip(paths);
        own.map(|(file, path)| {
            let mut made = fs::DirBuilder::new();
            made.recursive(true).mode(0o700);
            made.create(path.parent().unwrap_or(&folder))
                .map_err(unsaved)?;
            let mut options = fs::OpenOptions::new();
            let opened = options.write(true).create_new(true).mode(0o600).open(&path);
            let mut output = opened.map_err(unsaved)?;
            io::Write::write_all(&mut output, &file.bytes).map_err(unsaved)?;
            Ok(json!({"id":file.id,"name":file.name,"mime":file.mime,"bytes":file.bytes.len(),"path":path}))
        })
        .collect()
    })
    .await?
}

/// Whether a path is an address, such as `https:` or `file:`. A drive letter is none.
pub fn address(path: &str) -> bool {
    let scheme = path.trim().split_once(':').map(|(scheme, _)| scheme);
    scheme.is_some_and(|own| {
        own.len() > 1
            && own.starts_with(|c: char| c.is_ascii_alphabetic())
            && own
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(&c))
    })
}

pub fn scheme(path: &str, wanted: &str) -> bool {
    let start = path.get(..wanted.len());
    start.is_some_and(|start| start.eq_ignore_ascii_case(wanted))
}

/// Whether every part names an entry, on its own.
fn portable(path: &str) -> bool {
    let drive = matches!(path.as_bytes(), [letter, b':', b'/', ..] if letter.is_ascii_alphabetic());
    !drive
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..") && !part.contains(|c| c == '\\' || c <= '\u{1f}')
        })
}

/// The path in the address this conversation shows a file at.
fn shown(address: &str, sid: &str) -> Option<String> {
    let start = format!("workspace://{}/", sid.to_lowercase());
    if !scheme(address, &start) {
        return None;
    }
    let path = address[start.len()..].split(['?', '#']).next()?;
    let lower = path.to_lowercase();
    if path.is_empty() || lower.contains("%2f") || lower.contains("%5c") {
        return None;
    }
    let path = decoded(path)?;
    portable(&path).then_some(path)
}

fn decoded(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        rest = after;
        if *first != b'%' {
            bytes.push(*first);
            continue;
        }
        let [high, low, after @ ..] = after else {
            return None;
        };
        let digit = |own: u8| char::from(own).to_digit(16);
        bytes.push((digit(*high)? << 4 | digit(*low)?) as u8);
        rest = after;
    }
    String::from_utf8(bytes).ok()
}

/// The file of the project a call wants to show, by its path in the project.
pub async fn page(ask: &Ask<'_>, root: &Root, typed: &str, call: &str) -> Result<String, Halt> {
    let refuse = |text: String| Err(Halt::Refused(text));
    let outside = || {
        refuse(format!(
            "{call} cannot show a file outside this session's workspace. Choose a file inside the workspace."
        ))
    };
    let lost = || "This path does not resolve to a file inside the workspace.".to_owned();
    let mut typed = typed.trim().to_owned();
    if scheme(&typed, "workspace:") {
        match shown(&typed, ask.sid) {
            Some(path) => typed = path,
            None => return outside(),
        }
    }
    if scheme(&typed, "file:") {
        let Some(url) = Url::parse(&typed).ok() else {
            return refuse(lost());
        };
        if url.host_str().is_some_and(|host| !host.is_empty()) {
            return outside();
        }
        match url.to_file_path() {
            Ok(path) => typed = path.to_string_lossy().into_owned(),
            Err(()) => return refuse(lost()),
        }
    } else if address(&typed) {
        return outside();
    }
    let typed = typed.replace('\\', "/");
    let typed = match &*LINES {
        Some(lines) => lines.replace(&typed, "").into_owned(),
        None => typed,
    };
    let directory = &root.directory;
    let wanted = files::clean(&directory.join(typed));
    let Ok(name) = wanted.strip_prefix(directory) else {
        return outside();
    };
    let name = show(name);
    if !name.is_empty() && !portable(&name) {
        return refuse("This path is not a valid workspace filename on the server.".into());
    }
    authorize(ask, "read", &[resolve(root, &wanted)]).await?;
    let (own, base) = (wanted.clone(), directory.clone());
    let real = blocking(move || Ok::<_, io::Error>((fs::canonicalize(own)?, base.canonicalize()?)));
    let (real, base) = match real.await? {
        Ok(real) => real,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return refuse(format!(
                "{call} found no file at {}. Paths are on the server, relative to the workspace ({}) or absolute. Check the path, for example with glob, then call {call} again.",
                wanted.display(),
                directory.display()
            ));
        }
        Err(_) => return refuse(lost()),
    };
    let Ok(inside) = real.strip_prefix(&base) else {
        return outside();
    };
    // The file itself, named as the conversation names its folder.
    let physical = directory.join(inside);
    if physical != wanted {
        authorize(ask, "read", &[resolve(root, &physical)]).await?;
    }
    let inside = show(inside);
    let info = blocking(move || fs::metadata(real)).await?;
    let info = info.map_err(|_| Halt::Refused(lost()))?;
    if info.is_dir() {
        return refuse(format!(
            "{} is a folder. {call} shows one file: pass the path of a file in it.",
            physical.display()
        ));
    }
    if !info.is_file() {
        return refuse(lost());
    }
    Ok(inside)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_names_cannot_leave_their_folder() {
        for (name, clean) in [
            ("page.png", "page.png"),
            ("../../a b.png", ".._.._a_b.png"),
            ("..", "capture"),
            ("CON.txt", "capture"),
            ("com1", "capture"),
            ("com10", "com10"),
            ("é", "_"),
            ("", "capture"),
        ] {
            assert_eq!(plain(name), clean, "{name}");
        }
        assert_eq!(plain(&"a".repeat(300)).len(), 160);
    }

    #[test]
    fn addresses_name_only_files_of_their_own_conversation() {
        let own = |path: &str| shown(path, "ses_Ab");
        assert_eq!(
            own("workspace://ses_ab/a%20b/c.html?x#y").unwrap(),
            "a b/c.html"
        );
        assert_eq!(own("WORKSPACE://SES_AB/c.html").unwrap(), "c.html");
        for wrong in [
            "workspace://ses_other/c.html",
            "workspace://ses_ab/",
            "workspace://ses_ab/a/../c.html",
            "workspace://ses_ab/a%2fc.html",
            "workspace://ses_ab/%zz",
        ] {
            assert_eq!(own(wrong), None, "{wrong}");
        }
        assert!(address("skill://a") && address("file:x") && !address("C:/x") && !address("a/b:1"));
    }
}
