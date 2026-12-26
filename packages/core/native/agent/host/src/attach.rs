//! Turns what a client attaches to a prompt into files the conversation keeps, content included.
//! Behaves as `packages/core/src/session/prompt.ts` does.
use super::{Failure, Shared, media, unavailable};
use arccode_tools::media::{BINARY, LIMIT, Media, TEXT, detect, fit, is_text};
use axum::http::StatusCode;
use base64::{Engine, prelude::BASE64_STANDARD};
use futures_util::future::try_join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, path::Path};
use url::Url;

const COUNT: usize = 100;
/// The largest prompt with its files.
pub const BODY: usize = 128 * 1024 * 1024;
const FOLDER: &str = "application/x-directory";
/// What models that hear or see accept. Other recordings stay files.
const RECORDINGS: [&str; 15] = [
    "audio/wav",
    "audio/mpeg",
    "audio/aiff",
    "audio/aac",
    "audio/ogg",
    "audio/flac",
    "audio/mp4",
    "video/mp4",
    "video/mpeg",
    "video/quicktime",
    "video/x-msvideo",
    "video/x-flv",
    "video/webm",
    "video/x-ms-wmv",
    "video/3gpp",
];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Mention {
    start: f64,
    end: f64,
    text: String,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Source {
    Inline,
    Uri { uri: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    uri: String,
    source: Option<Source>,
    name: Option<String>,
    description: Option<String>,
    mention: Option<Mention>,
    /// What the client takes it for. The content decides when it is known.
    mime: Option<String>,
}

/// An agent the text names. Only the text reaches the model.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Named {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    mention: Option<Mention>,
}

/// A file as a tool result holds it.
pub fn shown(media: &Media) -> Value {
    let data = BASE64_STANDARD.encode(&media.bytes);
    json!({"type":"file","uri":format!("data:{};base64,{data}", media.mime),"mime":media.mime,"name":media.name})
}

struct Content {
    bytes: Vec<u8>,
    mime: String,
    name: Option<String>,
    source: Source,
}

impl File {
    /// How failures name it. A data address is the whole file.
    fn label(&self) -> String {
        let inline = self.uri.starts_with("data:");
        let own = if inline {
            "inline attachment"
        } else {
            &self.uri
        };
        self.name.clone().unwrap_or_else(|| own.to_owned())
    }

    fn keep(self, content: Content) -> Value {
        let mut kept = json!({"data":BASE64_STANDARD.encode(content.bytes),"mime":content.mime,"source":content.source});
        let texts = [
            ("name", self.name.or(content.name)),
            ("description", self.description),
        ];
        for (field, text) in texts {
            if let Some(text) = text {
                kept[field] = json!(text);
            }
        }
        if let Some(mention) = self.mention {
            kept["mention"] = json!(mention);
        }
        kept
    }
}

fn refused(message: String) -> Failure {
    Failure(
        StatusCode::BAD_REQUEST,
        json!({"_tag":"InvalidRequestError","message":message,"field":"files"}),
    )
}

/// The files as the message keeps them, in the same order.
pub async fn prepare(host: &Shared, files: Vec<File>) -> Result<Vec<Value>, Failure> {
    if files.len() > COUNT {
        return Err(refused(format!("More than {COUNT} files are attached")));
    }
    let kept = try_join_all(files.into_iter().map(|file| one(host, file))).await?;
    let size = |file: &Value| file["data"].as_str().map_or(0, str::len);
    if kept.iter().map(size).sum::<usize>() > BODY {
        return Err(refused("The attached files are too large together".into()));
    }
    Ok(kept)
}

async fn one(host: &Shared, file: File) -> Result<Value, Failure> {
    if let Some(hash) = file.uri.strip_prefix("media:") {
        let hash = hash.to_owned();
        let found = host.read(move |db| media::load(db, &hash)).await?;
        let gone = || refused(format!("Attachment is no longer stored: {}", file.uri));
        let found = found.ok_or_else(gone)?;
        let content = Content {
            bytes: found.bytes,
            mime: found.mime,
            name: None,
            source: file.source.clone().unwrap_or(Source::Inline),
        };
        return Ok(file.keep(content));
    }
    let work = tokio::task::spawn_blocking(move || {
        let label = file.label();
        let mut content = read(&file, &label)?;
        let resizable = matches!(
            content.mime.as_str(),
            "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp"
        );
        if resizable && let Some(smaller) = fit(&content.bytes, &content.mime, &label)? {
            content.bytes = smaller.bytes;
            content.mime = smaller.mime.into();
        }
        Ok(file.keep(content))
    });
    work.await.map_err(|_| unavailable())?.map_err(refused)
}

fn read(file: &File, label: &str) -> Result<Content, String> {
    let (mut bytes, declared, name, source, lines) = if file.uri.starts_with("data:") {
        let (bytes, declared) =
            inline(&file.uri).ok_or_else(|| format!("Invalid attachment data URL: {label}"))?;
        let source = file.source.clone().unwrap_or(Source::Inline);
        (bytes, Some(declared), None, source, (None, None))
    } else {
        let uri = &file.uri;
        let mut address = Url::parse(uri).map_err(|_| format!("Invalid attachment URI: {uri}"))?;
        if address.scheme() != "file" {
            return Err(format!("Unsupported attachment URI: {uri}"));
        }
        let line = |name: &str| {
            let mut pairs = address.query_pairs();
            let (_, value) = pairs.find(|(own, _)| own == name)?;
            value.parse::<usize>().ok().filter(|line| *line > 0)
        };
        let lines = (line("start"), line("end"));
        address.set_query(None);
        address.set_fragment(None);
        let path = address
            .to_file_path()
            .map_err(|()| format!("Invalid file URI: {uri}"))?;
        let failed = |_| format!("Unable to read attachment: {uri}");
        let info = fs::metadata(&path).map_err(failed)?;
        let name = path.file_name();
        let name = name.map(|name| name.to_string_lossy().into_owned());
        let source = Source::Uri { uri: uri.clone() };
        if info.is_dir() {
            return Ok(Content {
                bytes: list(&path).map_err(failed)?.into_bytes(),
                mime: FOLDER.into(),
                name,
                source,
            });
        }
        if !info.is_file() {
            return Err(format!("Attachment is not a file: {uri}"));
        }
        if info.len() > LIMIT as u64 {
            return Err(too_large(label));
        }
        (fs::read(&path).map_err(failed)?, None, name, source, lines)
    };
    if bytes.len() > LIMIT {
        return Err(too_large(label));
    }
    let mime = match detect(&bytes) {
        Some(known) => known.to_owned(),
        None if is_text(&bytes) => TEXT.into(),
        None => declared
            .or(file.mime.clone())
            .filter(|own| trusted(own))
            .unwrap_or(BINARY.into()),
    };
    if mime == TEXT
        && let (Some(start), end) = lines
    {
        let text = String::from_utf8_lossy(&bytes);
        let count = end.map_or(usize::MAX, |end| (end + 1).saturating_sub(start));
        let kept = text.split('\n').skip(start - 1).take(count);
        bytes = kept.collect::<Vec<_>>().join("\n").into_bytes();
    }
    Ok(Content {
        bytes,
        mime,
        name,
        source,
    })
}

fn too_large(label: &str) -> String {
    format!("Attachment exceeds the {LIMIT} byte limit: {label}")
}

/// A type the client gives to bytes nothing recognizes. Images, PDF and text would have been.
fn trusted(mime: &str) -> bool {
    !mime.is_empty()
        && !["image/", "text/"].iter().any(|kind| mime.starts_with(kind))
        && !mime.ends_with("json")
        && !mime.ends_with("xml")
        && !mime.ends_with("javascript")
        && mime != "application/pdf"
        // One nothing recognized would be refused by the provider in every later request.
        && !RECORDINGS.contains(&mime)
}

fn inline(uri: &str) -> Option<(Vec<u8>, String)> {
    let (head, data) = uri.strip_prefix("data:")?.split_once(',')?;
    let mut parts = head.split(';');
    let mime = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
    if parts.any(|part| part.eq_ignore_ascii_case("base64")) {
        return Some((BASE64_STANDARD.decode(data).ok()?, mime));
    }
    // Percent signs are read as in a form, where only a plus sign means something else.
    let plain = format!("a={}", data.replace('+', "%2B").replace('&', "%26"));
    let (_, text) = url::form_urlencoded::parse(plain.as_bytes()).next()?;
    Some((text.into_owned().into_bytes(), mime))
}

/// The names in a folder, folders first.
fn list(path: &Path) -> std::io::Result<String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if kind.is_dir() {
            names.push((0, format!("{name}{}", std::path::MAIN_SEPARATOR)));
        } else if kind.is_file() {
            names.push((1, name));
        }
    }
    names.sort_by_cached_key(|(kind, name)| (*kind, name.to_lowercase(), name.clone()));
    let names = names.into_iter().map(|(_, name)| name);
    Ok(names.collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(uri: String) -> Result<Value, String> {
        let file: File = serde_json::from_value(json!({"uri":uri})).unwrap();
        let content = read(&file, &file.label())?;
        Ok(file.keep(content))
    }

    #[test]
    fn files_are_read_where_they_are() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().canonicalize().unwrap();
        fs::write(path.join("a b.txt"), "one\ntwo\nthree\nfour").unwrap();
        fs::create_dir(path.join("sub")).unwrap();
        let uri = Url::from_file_path(path.join("a b.txt")).unwrap();
        let some = kept(format!("{uri}?start=2&end=3")).unwrap();
        assert_eq!(some["data"], BASE64_STANDARD.encode("two\nthree"));
        assert_eq!(
            (&some["mime"], &some["name"]),
            (&json!(TEXT), &json!("a b.txt"))
        );
        let all = kept(Url::from_file_path(&path).unwrap().into()).unwrap();
        assert_eq!(all["mime"], FOLDER);
        assert_eq!(all["data"], BASE64_STANDARD.encode("sub/\na b.txt"));
        let error = kept("https://a.test/x".into()).unwrap_err();
        assert_eq!(error, "Unsupported attachment URI: https://a.test/x");
    }

    #[test]
    fn inline_files_are_known_by_content() {
        let kind = |uri: &str| kept(uri.into()).map(|file| file["mime"].clone());
        assert_eq!(kind("data:image/png;base64,aGk=").unwrap(), TEXT);
        assert_eq!(
            kind("data:application/zip;base64,/w==").unwrap(),
            "application/zip"
        );
        assert_eq!(kind("data:image/png;base64,/w==").unwrap(), BINARY);
        let text = kept("data:,1%20+%201".into()).unwrap();
        assert_eq!(text["data"], BASE64_STANDARD.encode("1 + 1"));
        let error = kind("data:text/plain;base64,a").unwrap_err();
        assert_eq!(error, "Invalid attachment data URL: inline attachment");
    }
}
