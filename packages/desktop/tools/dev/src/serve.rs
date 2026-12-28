//! Serves a folder on 127.0.0.1: the browser build as a static host does, and the packages of the
//! engines to a development build of the app.
use crate::repo::Failed;
use std::{
    fs::File,
    io::{Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};
use tiny_http::{Header, Method, Request, Response, Server};

const THREADS: usize = 8;

/// Runs an answer for each request, several at once.
fn listen(port: &str, answer: impl Fn(Request) + Sync) -> Result<(), Failed> {
    let port = port
        .parse::<u16>()
        .map_err(|error| format!("port {port}: {error}"))?;
    let server = Server::http(("127.0.0.1", port)).map_err(|error| error.to_string())?;
    println!("http://127.0.0.1:{port}/");
    std::thread::scope(|scope| {
        for _ in 0..THREADS {
            scope.spawn(|| server.incoming_requests().for_each(&answer));
        }
    });
    Ok(())
}

fn header<'a>(request: &'a Request, name: &'static str) -> &'a str {
    let own = request.headers().iter().find(|own| own.field.equiv(name));
    own.map_or("", |own| own.value.as_str())
}

/// Sends what there is, and gives its status.
fn send(request: Request, status: u16, headers: &[(&str, &str)], file: Option<(File, u64)>) -> u16 {
    let headers = headers
        .iter()
        .filter_map(|(name, value)| Header::from_bytes(*name, *value).ok());
    let headers = headers.collect();
    let sent = match file {
        Some((file, size)) => {
            let size = usize::try_from(size).ok();
            let own = Response::new(status.into(), headers, file, size, None);
            request.respond(own.with_chunked_threshold(usize::MAX))
        }
        None => {
            let why = match status {
                400 => "bad request",
                403 => "forbidden",
                404 => "not found",
                500 => "unreadable",
                _ => "",
            };
            let (text, size) = (why.as_bytes(), Some(why.len()));
            request.respond(Response::new(status.into(), headers, text, size, None))
        }
    };
    if let Err(error) = sent {
        eprintln!("a request ended early: {error}");
    }
    status
}

/// The bytes a `%xx` text stands for, or nothing if it is malformed.
fn decode(text: &str) -> Option<String> {
    let (bytes, mut out, mut at) = (text.as_bytes(), Vec::new(), 0);
    while let Some(byte) = bytes.get(at) {
        if *byte == b'%' {
            let digits = text.get(at + 1..at + 3)?;
            out.push(
                u8::from_str_radix(digits, 16)
                    .ok()
                    .filter(|_| !digits.starts_with('+'))?,
            );
            at += 3;
        } else {
            out.push(*byte);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The path of a file under the root, or the status that refuses it.
fn within(root: &Path, path: &str) -> Result<PathBuf, u16> {
    let path = decode(path).ok_or(400_u16)?;
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop().ok_or(403_u16)?),
            // Another way to leave the folder on Windows: `\`, a drive or a stream.
            _ if part.contains(['\\', ':', '\0']) => return Err(403),
            _ => parts.push(part),
        }
    }
    Ok(root.join(parts.join("/")))
}

fn open(path: &Path) -> Option<(File, u64, u128)> {
    let file = File::open(path).ok()?;
    let about = file.metadata().ok().filter(std::fs::Metadata::is_file)?;
    let changed = about
        .modified()
        .ok()
        .and_then(|own| own.duration_since(UNIX_EPOCH).ok());
    Some((file, about.len(), changed.unwrap_or_default().as_millis()))
}

fn kind(path: &Path) -> &'static str {
    let end = path
        .extension()
        .map(|own| own.to_string_lossy().to_lowercase());
    match end.unwrap_or_default().as_str() {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "wasm" => "application/wasm",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff2" => "font/woff2",
        "wav" => "audio/wav",
        "json" => "application/json; charset=utf-8",
        "webmanifest" => "application/manifest+json; charset=utf-8",
        "png" => "image/png",
        "dic" | "aff" => "text/plain; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        "body" => "image/svg+xml; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn accepts_brotli(accepted: &str) -> bool {
    let weight = |wanted: &str| {
        accepted.to_lowercase().split(',').find_map(|own| {
            let (name, about) = own.split_once(';').unwrap_or((own, ""));
            let weight = about
                .split(';')
                .find_map(|own| own.trim().strip_prefix("q="));
            let weight = weight.map_or(1.0, |own| own.trim().parse::<f64>().unwrap_or(0.0));
            (name.trim() == wanted).then_some(weight)
        })
    };
    weight("br")
        .or_else(|| weight("*"))
        .is_some_and(|weight| weight > 0.0)
}

fn known(tags: &str, own: &str) -> bool {
    let tags = tags.trim();
    tags == "*"
        || tags
            .split(',')
            .any(|tag| tag.trim().trim_start_matches("W/") == own)
}

/// A time as `2026-01-31T10:20:30.123Z`.
fn iso(time: Duration) -> String {
    let seconds = time.as_secs();
    let (hour, minute, second) = (seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
    // Years of 400 start in March, so that a leap day is their last (Howard Hinnant's `civil_from_days`).
    let days = seconds / 86_400 + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 {
        (month + 3, 0)
    } else {
        (month - 9, 1)
    };
    let (year, thousandth) = (year + era * 400 + next, time.subsec_millis());
    format!("{year:04}-{month:02}-{date:02}T{hour:02}:{minute:02}:{second:02}.{thousandth:03}Z")
}

/// The browser build: each file has a tag that the browser checks on every use, so that a visit
/// takes the module from its cache, compiled code included, until a build changes it; and the
/// compressed copy of a release where there is one. With a log, each request is a line of JSON with
/// the names of its query and never a value, since an address can carry a password.
pub fn page(root: &Path, port: &str, log: Option<&Path>) -> Result<(), Failed> {
    let root = std::path::absolute(root).map_err(|error| error.to_string())?;
    listen(port, |request| {
        let url = request.url().to_owned();
        let (path, query) = url.split_once('?').unwrap_or((&url, ""));
        let entry = log.map(|log| {
            let mut keys = Vec::new();
            for own in query.split('&').filter(|own| !own.is_empty()) {
                let key = own.split('=').next().unwrap_or_default().replace('+', " ");
                let key = decode(&key).unwrap_or(key);
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            // The address of the device, as a proxy in front reports it.
            let from = header(&request, "x-forwarded-for").to_owned();
            let agent = header(&request, "user-agent").to_owned();
            (log, request.method().to_string(), keys, from, agent)
        });
        let status = answer(&root, request, path, query);
        if let Some((log, method, keys, from, agent)) = entry {
            let now = UNIX_EPOCH.elapsed().unwrap_or_default();
            let line = serde_json::json!({
                "t": iso(now), "method": method, "path": path, "keys": keys,
                "status": status, "from": from, "ua": agent,
            });
            let file = File::options().create(true).append(true).open(log);
            if let Err(error) =
                file.and_then(|mut file| file.write_all(format!("{line}\n").as_bytes()))
            {
                eprintln!("{}: {error}", log.display());
            }
        }
    })
}

fn answer(root: &Path, request: Request, path: &str, query: &str) -> u16 {
    let mut target = match within(root, path) {
        Ok(target) => target,
        Err(status) => return send(request, status, &[], None),
    };
    if path.ends_with('/') {
        target.push("index.html");
    } else if target.is_dir() {
        // The files a page names are beside it only when its address ends with a slash.
        let query = if query.is_empty() {
            String::new()
        } else {
            format!("?{query}")
        };
        let place = format!("/{}/{query}", path.trim_start_matches('/'));
        return send(request, 308, &[("location", &place)], None);
    }
    let Some(own) = open(&target) else {
        return send(request, 404, &[], None);
    };
    let mut packed = target.clone().into_os_string();
    packed.push(".br");
    let packed = accepts_brotli(header(&request, "accept-encoding")).then(|| open(packed.as_ref()));
    let packed = packed.flatten();
    let mark = if packed.is_some() { "-br" } else { "" };
    let (file, size, changed) = packed.unwrap_or(own);
    let tag = format!("\"{size:x}-{changed:x}{mark}\"");
    let mut headers = vec![
        ("content-type", kind(&target)),
        ("cache-control", "no-cache"),
        ("etag", &tag),
        ("vary", "Accept-Encoding"),
    ];
    if !mark.is_empty() {
        headers.push(("content-encoding", "br"));
    }
    if known(header(&request, "if-none-match"), &tag) {
        return send(request, 304, &headers, None);
    }
    send(request, 200, &headers, Some((file, size)))
}

/// What a script of an engine packed, with the rest of a file when a download was cut.
pub fn packages(root: &Path, port: &str) -> Result<(), Failed> {
    let root = std::path::absolute(root).map_err(|error| error.to_string())?;
    println!("serving {}", root.display());
    listen(port, |request| {
        package(&root, request);
    })
}

fn package(root: &Path, request: Request) -> u16 {
    let url = request.url().to_owned();
    let target = match within(root, url.split('?').next().unwrap_or_default()) {
        Ok(target) => target,
        Err(status) => return send(request, status, &[], None),
    };
    let Some((mut file, size, _)) = open(&target) else {
        return send(request, 404, &[], None);
    };
    let mut headers = vec![
        ("content-type", kind(&target)),
        ("accept-ranges", "bytes"),
        ("cache-control", "no-store"),
    ];
    let range = header(&request, "range").strip_prefix("bytes=");
    let range = range.and_then(|own| own.strip_suffix('-')?.parse::<u64>().ok());
    let Some(from) = range.filter(|_| *request.method() == Method::Get) else {
        return send(request, 200, &headers, Some((file, size)));
    };
    if from >= size {
        let whole = format!("bytes */{size}");
        return send(request, 416, &[("content-range", &whole)], None);
    }
    if file.seek(SeekFrom::Start(from)).is_err() {
        return send(request, 500, &[], None);
    }
    let part = format!("bytes {from}-{}/{size}", size - 1);
    headers.push(("content-range", &part));
    send(request, 206, &headers, Some((file, size - from)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_stays_in_the_folder() {
        let find = |path| within("/web".as_ref(), path);
        assert_eq!(find("/a/./b%20c.js"), Ok("/web/a/b c.js".into()));
        assert_eq!(find("/a/../b"), Ok("/web/b".into()));
        for wrong in [
            "/..",
            "/a/..%2f..%2fb",
            "/%2e%2e/b",
            "/..%5cb",
            "/c:/b",
            "/a%00",
        ] {
            assert_eq!(find(wrong), Err(403), "{wrong}");
        }
        for wrong in ["/%", "/%zz", "/%ff", "/%+1"] {
            assert_eq!(find(wrong), Err(400), "{wrong}");
        }
    }

    #[test]
    fn what_a_browser_says_is_read() {
        for (accepted, brotli) in [
            ("gzip, br", true),
            ("br;q=0, *", false),
            ("*;q=0.5", true),
            ("gzip", false),
            ("", false),
        ] {
            assert_eq!(accepts_brotli(accepted), brotli, "{accepted}");
        }
        assert!(known("\"a\", W/\"b\"", "\"b\"") && known("*", "\"b\"") && !known("", "\"b\""));
        assert_eq!(
            iso(Duration::from_millis(951_782_400_123)),
            "2000-02-29T00:00:00.123Z"
        );
        assert_eq!(
            iso(Duration::from_secs(1_767_225_599)),
            "2025-12-31T23:59:59.000Z"
        );
    }
}
