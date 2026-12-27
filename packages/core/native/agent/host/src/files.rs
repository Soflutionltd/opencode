//! The folder of a project and its files, as clients show them. Behaves as
//! `packages/core/src/filesystem.ts`.
mod search;

use super::{
    Failure, Reply, Shared, blobs, failure, invalid,
    terminal::{Scope, reply},
    unavailable,
};
use arccode_server::transfer::{Plan, Request};
use axum::{
    Json,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderName, Method, StatusCode, header},
    response::Response,
};
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
pub use search::Index;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fmt::Write,
    io::ErrorKind,
    num::NonZeroUsize,
    os::unix::fs::PermissionsExt,
    path::{Component, Path as Folder, PathBuf},
    time::UNIX_EPOCH,
};
use tokio::io::AsyncWriteExt;

/// The folder whose version control the directory is under, when it is Git.
pub fn repository(directory: &Folder) -> Option<&Folder> {
    let marked = |folder: &&Folder| {
        [".git", ".hg"]
            .iter()
            .any(|name| folder.join(name).exists())
    };
    let root = directory.ancestors().find(marked);
    root.filter(|root| root.join(".git").exists())
}

/// Sorts names as people do: punctuation, digits, letters, with case and accents only for a tie.
pub fn order(name: &str) -> (Vec<(usize, char)>, Vec<bool>, String) {
    const MARKS: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    let letters = arccode_tools::letters(name);
    let keys = letters.flat_map(char::to_lowercase).map(|letter| {
        let place = MARKS.find(letter);
        (place.unwrap_or(MARKS.len()), letter)
    });
    let capitals = name.chars().map(char::is_uppercase);
    (keys.collect(), capitals.collect(), name.to_owned())
}

/// The absolute path, with `.` and `..` worked out without looking at the disk.
fn resolve(host: &Shared, typed: &str) -> PathBuf {
    clean(&host.feed.directory.join(typed))
}

pub fn clean(path: &Folder) -> PathBuf {
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            part => clean.push(part),
        }
    }
    clean
}

pub fn relative(from: &Folder, to: &Folder) -> PathBuf {
    let shared = from.components().zip(to.components());
    let shared = shared.take_while(|(a, b)| a == b).count();
    let up = from.components().skip(shared).map(|_| Component::ParentDir);
    up.chain(to.components().skip(shared)).collect()
}

fn missing(kind: &str, path: &str) -> Failure {
    Failure(
        StatusCode::NOT_FOUND,
        json!({"_tag":"FileNotFoundError","path":path,"message":format!("{kind} not found: {path}")}),
    )
}

fn failed(error: std::io::Error) -> Failure {
    let mut failure = failure(
        StatusCode::SERVICE_UNAVAILABLE,
        "ServiceUnavailableError",
        &error.to_string(),
    );
    failure.1["service"] = "filesystem".into();
    failure
}

fn absent(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::InvalidInput
    )
}

pub async fn location(State(host): State<Shared>, Query(scope): Query<Scope>) -> Reply {
    let host = scope.select(&host).await?;
    Ok(Json(host.location()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listing {
    #[serde(rename = "location[directory]")]
    directory: Option<PathBuf>,
    path: Option<String>,
}

pub async fn list(State(host): State<Shared>, Query(query): Query<Listing>) -> Reply {
    let host = host.at(query.directory.as_deref()).await?;
    let shown = query.path.unwrap_or_else(|| ".".into());
    let folder = resolve(&host, &shown);
    let from = host.feed.directory.clone();
    let work = tokio::task::spawn_blocking(move || {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if !kind.is_dir() && !kind.is_file() {
                continue;
            }
            let path = relative(&from, &folder.join(entry.file_name()));
            let path = match path.to_string_lossy() {
                own if own.is_empty() => ".".into(),
                path => path,
            };
            let slash = if kind.is_dir() { "/" } else { "" };
            found.push((kind.is_file(), format!("{path}{slash}")));
        }
        found.sort_by_cached_key(|(file, path)| (*file, order(path)));
        Ok(found)
    });
    let found = work.await.map_err(|_| unavailable())?;
    let found = found.map_err(|error| match error {
        error if absent(&error) => missing("Directory", &shown),
        error => failed(error),
    })?;
    let entries = found.into_iter().map(|(file, path)| entry(&path, file));
    reply(&host, entries.collect())
}

fn entry(path: &str, file: bool) -> Value {
    json!({"path":path,"type":if file { "file" } else { "directory" }})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    #[serde(rename = "location[directory]")]
    directory: Option<PathBuf>,
    query: String,
    #[serde(rename = "type")]
    kind: Option<search::Kind>,
    limit: Option<NonZeroUsize>,
}

pub async fn find(State(host): State<Shared>, Query(wanted): Query<Wanted>) -> Reply {
    let host = host.at(wanted.directory.as_deref()).await?;
    let limit = wanted.limit.map_or(50, NonZeroUsize::get);
    let found = search::find(&host, wanted.query, wanted.kind, limit).await?;
    let entries = found.iter().map(|path| entry(path, !path.ends_with('/')));
    reply(&host, entries.collect())
}

/// Always a download, never a page of this address.
fn attachment(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    let plain = name.chars().map(|letter| match letter {
        '"' | '\\' | '%' => '_',
        ' '..='~' => letter,
        _ => '_',
    });
    let mut value = format!("attachment; filename=\"{}\"", plain.collect::<String>());
    value.push_str("; filename*=UTF-8''");
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~".contains(&byte) {
            value.push(byte.into());
        } else {
            // Writing to a string cannot fail.
            let _ = write!(value, "%{byte:02X}");
        }
    }
    value
}

fn mime(path: &Folder) -> String {
    // Which the general table takes for a kind of video.
    if path.extension().is_some_and(|kind| kind == "ts") {
        return "text/plain; charset=utf-8".into();
    }
    let guess = mime_guess::from_path(path).first_or_octet_stream();
    blobs::download_type(guess.essence_str()).to_owned()
}

fn stamp(value: Option<&str>) -> Option<i64> {
    let at = DateTime::parse_from_rfc2822(value?).ok()?;
    Some(at.timestamp_millis())
}

/// The file itself. A link may not lead out of the project. Only a plain file is opened: a pipe would
/// wait.
fn confined(root: &Folder, file: &Folder) -> std::io::Result<PathBuf> {
    let target = file.canonicalize()?;
    if !target.starts_with(root.canonicalize()?) || !target.is_file() {
        return Err(ErrorKind::NotFound.into());
    }
    Ok(target)
}

pub async fn read(
    State(host): State<Shared>,
    Path(path): Path<String>,
    Query(scope): Query<Scope>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, Failure> {
    let host = scope.select(&host).await?;
    let absolute = resolve(&host, &path);
    if path.contains('\0') || !absolute.starts_with(&host.feed.directory) {
        return Err(missing("File", &path));
    }
    let root = host.feed.directory.clone();
    let work = tokio::task::spawn_blocking(move || {
        let target = confined(&root, &absolute)?;
        let file = std::fs::File::open(&target)?;
        let info = file.metadata()?;
        Ok((target, file, info))
    });
    let opened = work.await.map_err(|_| unavailable())?;
    let (target, file, info) = opened.map_err(|error| match error {
        error if absent(&error) => missing("File", &path),
        error => failed(error),
    })?;
    let modified = info.modified().ok();
    let modified = modified.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
    let modified = modified.map_or(0, |age| age.as_millis() as i64);
    let etag = format!("W/\"{:x}-{modified:x}\"", info.len());
    let modified = DateTime::<Utc>::from_timestamp(modified / 1000, 0).filter(|_| modified > 0);
    let value = |name: HeaderName| headers.get(name).and_then(|value| value.to_str().ok());
    let request = Request::file(
        info.len(),
        etag.clone(),
        modified.map(|at| at.timestamp_millis()),
        value(header::IF_NONE_MATCH).map(String::from),
        stamp(value(header::IF_MODIFIED_SINCE)),
    );
    let request = if method == Method::GET {
        let range = value(header::RANGE).map(String::from);
        let only = value(header::IF_RANGE);
        request.ranged(range, only.map(String::from), stamp(only))
    } else {
        request
    };
    let mut builder = Response::builder()
        .header(header::CACHE_CONTROL, "private, no-cache, no-transform")
        .header(header::ETAG, etag)
        .header(header::CONTENT_TYPE, mime(&target))
        .header(header::CONTENT_DISPOSITION, attachment(&path))
        .header(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; img-src 'self'; media-src 'self'; sandbox",
        );
    if let Some(at) = modified {
        let at = at.format("%a, %d %b %Y %H:%M:%S GMT").to_string();
        builder = builder.header(header::LAST_MODIFIED, at);
    }
    let response = match request.plan() {
        Plan::Unchanged { status } => builder.status(status).body(Body::empty()),
        Plan::Rejected {
            status,
            content_range,
        } => Response::builder()
            .status(status)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CACHE_CONTROL, "private, no-store")
            .header(header::CONTENT_RANGE, content_range)
            .body(Body::empty()),
        Plan::Body {
            status,
            offset,
            length,
            content_range,
        } => {
            builder = builder
                .status(status)
                .header(header::ACCEPT_RANGES, "bytes")
                .header(header::CONTENT_LENGTH, length);
            if let Some(range) = content_range {
                builder = builder.header(header::CONTENT_RANGE, range);
            }
            builder.body(blobs::part(file, offset, length).await?)
        }
    };
    response.map_err(|_| unavailable())
}

/// Takes the file in full before it replaces the former one, so that a lost connection leaves
/// nothing half written.
async fn save(target: PathBuf, body: Body) -> std::io::Result<()> {
    // A link stays one: the file it leads to is what changes.
    let target = target.canonicalize().unwrap_or(target);
    let folder = target.parent().ok_or(ErrorKind::InvalidInput)?;
    tokio::fs::create_dir_all(folder).await?;
    let former = tokio::fs::metadata(&target).await.ok();
    let mode = former.as_ref().map(|info| info.permissions());
    let draft = tempfile::Builder::new()
        .prefix(".arccode-")
        .permissions(std::fs::Permissions::from_mode(0o666))
        .tempfile_in(folder)?;
    let mut file = tokio::fs::File::from_std(draft.reopen()?);
    let mut parts = body.into_data_stream();
    while let Some(part) = parts.next().await {
        file.write_all(&part.map_err(std::io::Error::other)?)
            .await?;
    }
    file.flush().await?;
    if let Some(mode) = mode {
        file.set_permissions(mode).await?;
    }
    draft.persist(target).map_err(|error| error.error)?;
    Ok(())
}

pub async fn write(State(host): State<Shared>, Query(query): Query<Listing>, body: Body) -> Reply {
    let host = host.at(query.directory.as_deref()).await?;
    let path = query.path.filter(|path| !path.contains('\0'));
    let target = resolve(&host, &path.ok_or_else(invalid)?);
    save(target.clone(), body).await.map_err(failed)?;
    reply(&host, json!({"path":target}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Watched {
    path: String,
}

/// Tells clients when a file changes, for a day.
pub async fn watch(
    State(host): State<Shared>,
    Query(scope): Query<Scope>,
    Json(input): Json<Watched>,
) -> Result<StatusCode, Failure> {
    let own = scope.select(&host).await?;
    let file = resolve(&own, &input.path);
    if input.path.contains('\0') || !file.starts_with(&own.feed.directory) {
        return Err(missing("File", &input.path));
    }
    let work = tokio::task::spawn_blocking(move || {
        confined(&own.feed.directory, &file)?;
        host.places.watches.add(&own.feed, file);
        Ok(())
    });
    let done = work.await.map_err(|_| unavailable())?;
    done.map_err(|error| match error {
        error if absent(&error) => missing("File", &input.path),
        error => failed(error),
    })?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn unwatch(
    State(host): State<Shared>,
    Query(scope): Query<Scope>,
    Json(input): Json<Watched>,
) -> Result<StatusCode, Failure> {
    let own = scope.select(&host).await?;
    let file = resolve(&own, &input.path);
    host.places.watches.remove(&own.feed, file);
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_sort_as_people_expect() {
        let mut names = ["b", "Zoé", "a10", "zoe", "B", "é", "_x", "e", "a-b", "f"];
        names.sort_by_cached_key(|name| order(name));
        assert_eq!(
            names,
            ["_x", "a-b", "a10", "b", "B", "e", "é", "f", "zoe", "Zoé"]
        );
    }

    #[test]
    fn a_path_is_told_from_the_project_and_a_name_fits_a_header() {
        let path = |from: &str, to: &str| relative(Folder::new(from), Folder::new(to));
        assert_eq!(path("/a/b", "/a/b/c"), Folder::new("c"));
        assert_eq!(path("/a/b", "/a/x/y"), Folder::new("../x/y"));
        assert_eq!(path("/a/b", "/a/b"), Folder::new(""));
        assert_eq!(
            attachment("x/é \"(1).txt"),
            "attachment; filename=\"_ _(1).txt\"; filename*=UTF-8''%C3%A9%20%22%281%29.txt"
        );
    }
}
