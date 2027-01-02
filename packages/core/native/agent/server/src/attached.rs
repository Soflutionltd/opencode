//! Files that go with a message: how the model is told about them, and those it is shown.
use super::{
    Store,
    conversation::{id, now},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use rusqlite::{Connection, Error, OptionalExtension, Result, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
};

/// The most media one request carries, as base64. Providers take 20 to 50 MB with everything else.
const LIMIT: usize = 20 * 1024 * 1024;
const COUNT: usize = 50;

/// Types the model may be shown. Whether it can is known once the model is.
pub fn shown(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "application/pdf"
    ) || mime.starts_with("audio/")
        || mime.starts_with("video/")
}

/// What stands for a file whose content is not repeated.
pub fn named(file: &Value) -> String {
    let name = file["name"].as_str().or(file["source"]["uri"].as_str());
    let mime = file["mime"].as_str().unwrap_or_default();
    format!("[Attached {mime}: {}]", name.unwrap_or("inline attachment"))
}

fn file_path(file: &Value) -> Option<String> {
    let uri = file["source"]["uri"].as_str()?;
    let path = url::Url::parse(uri).ok()?;
    let path = path.scheme().eq("file").then(|| path.to_file_path().ok())?;
    Some(path?.to_string_lossy().into_owned())
}

/// The text of a user message with its skills and text files, and the media to show with it.
pub fn user(message: &Value) -> (String, Vec<Value>) {
    let own = message["skills"].as_array().into_iter().flatten();
    let own = own.filter_map(|skill| skill["text"].as_str());
    let own = own.chain(message["text"].as_str().filter(|text| !text.is_empty()));
    let mut text = own.collect::<Vec<_>>().join("\n\n");
    let mut media = Vec::new();
    for file in message["files"].as_array().into_iter().flatten() {
        let mime = file["mime"].as_str().unwrap_or_default();
        let name = file["name"].as_str();
        let path = file_path(file);
        let data = file["data"].as_str().unwrap_or_default();
        if shown(mime) {
            let mention = file["mention"]["text"].as_str();
            let label = match (&path, name, mention) {
                (Some(path), ..) => Some(format!("Attached file: {path}")),
                (None, Some(name), Some(mention)) if mention.strip_prefix('@') != Some(name) => {
                    Some(format!("Attached file ({mention}): {name}"))
                }
                (None, Some(name), _) => Some(format!("Attached file: {name}")),
                (None, None, Some(mention)) => Some(format!("Attached file: {mention}")),
                (None, None, None) => None,
            };
            media
                .push(json!({"mime":mime,"uri":file["uri"],"data":data,"name":name,"label":label}));
            continue;
        }
        let uri = file["source"]["uri"].as_str();
        let head = match mime {
            "text/plain" => {
                let name = name.or(uri).unwrap_or("inline attachment");
                format!("Attached file: {name}")
            }
            "application/x-directory" => {
                let name = path.as_deref().or(name).or(uri).unwrap_or("directory");
                format!("Attached directory: {name}")
            }
            // Its tools can open it when it is a file here.
            _ => {
                let name = path.as_deref().or(name).unwrap_or("inline attachment");
                text += &format!("\n\nAttached file, not shown: {name} ({mime})");
                continue;
            }
        };
        text += &format!("\n\n{head}");
        if let Some(about) = file["description"].as_str() {
            text += &format!("\nDescription: {about}");
        }
        let content = decode(data);
        if mime == "text/plain" || !content.is_empty() {
            text += &format!("\n\n{content}");
        }
    }
    (text, media)
}

/// The media a tool returned.
pub(super) fn returned(part: &Value) -> Vec<Value> {
    let content = part["state"]["content"].as_array().into_iter().flatten();
    let media = content.filter(|item| item["type"] == "file");
    let media =
        media.map(|item| json!({"mime":item["mime"],"uri":item["uri"],"name":item["name"]}));
    media.collect()
}

/// A file taken out of a message, to be recorded with it.
pub(super) struct Kept {
    hash: String,
    mime: String,
    bytes: usize,
    name: Option<String>,
}

fn hash_of(file: &Value) -> Option<&str> {
    file["uri"].as_str()?.strip_prefix("media:")
}

/// Writes the content of media beside the database and leaves its hash in their place. Text and
/// folder listings stay, since they are read with the message.
pub(super) fn keep<'a>(
    folder: Option<&Path>,
    files: impl Iterator<Item = &'a mut Value>,
) -> Result<Vec<Kept>> {
    let mut kept = Vec::new();
    for file in files {
        let mime = file["mime"].as_str().unwrap_or_default().to_owned();
        let inline = matches!(mime.as_str(), "text/plain" | "application/x-directory");
        if inline || hash_of(file).is_some() {
            continue;
        }
        let data = match file["data"].as_str() {
            Some(data) => data,
            None => {
                let uri = file["uri"].as_str().unwrap_or_default();
                uri.split_once(";base64,").ok_or(Error::InvalidQuery)?.1
            }
        };
        let bytes = BASE64_STANDARD
            .decode(data)
            .map_err(|_| Error::InvalidQuery)?;
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let folder = folder.ok_or_else(|| Error::InvalidPath("blobs".into()))?;
        write(folder, &hash, &bytes).map_err(|_| Error::InvalidPath(folder.into()))?;
        if let Some(fields) = file.as_object_mut() {
            fields.remove("data");
            fields.insert("uri".into(), format!("media:{hash}").into());
        }
        kept.push(Kept {
            hash,
            mime,
            bytes: bytes.len(),
            name: file["name"].as_str().map(String::from),
        });
    }
    Ok(kept)
}

/// Files are named by their content, so one already there is the same.
fn write(folder: &Path, hash: &str, bytes: &[u8]) -> std::io::Result<()> {
    let file = folder.join(hash);
    if file.symlink_metadata().is_ok() {
        return Ok(());
    }
    let mut builder = fs::DirBuilder::new();
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o400);
    }
    builder.recursive(true).create(folder)?;
    let name = id("blob").map_err(std::io::Error::other)?;
    let part = folder.join(format!("{name}.part"));
    let saved = options
        .write(true)
        .create_new(true)
        .open(&part)
        .and_then(|mut own| own.write_all(bytes).and_then(|()| own.sync_all()))
        .and_then(|()| fs::rename(&part, &file));
    if saved.is_err() {
        // What is left behind is only a part, which nothing names.
        let _ = fs::remove_file(&part);
    }
    saved
}

/// Records which message uses which files.
pub(super) fn link(db: &Connection, sid: &str, mid: &str, seq: i64, kept: &[Kept]) -> Result<()> {
    for own in kept {
        let known = db
            .prepare_cached("SELECT id FROM blob_v2 WHERE session_id=? AND hash=?")?
            .query_row([sid, &own.hash], |row| row.get::<_, String>(0))
            .optional()?;
        let blob = match known {
            Some(known) => known,
            None => {
                let blob = id("blob")?;
                let at = now();
                db.execute(
                    "INSERT INTO blob_v2(id,session_id,hash,mime,bytes,name,time_created,time_updated) VALUES(?1,?2,?3,?4,?5,?6,?7,?7)",
                    params![blob, sid, own.hash, own.mime, own.bytes as i64, own.name, at],
                )?;
                blob
            }
        };
        db.execute(
            "INSERT INTO blob_ref_v2(session_id,message_id,blob_id,seq) VALUES(?,?,?,?) ON CONFLICT DO NOTHING",
            params![sid, mid, blob, seq],
        )?;
    }
    Ok(())
}

/// Forgets which files the messages found by `chosen` use. Gives the names of the files nothing uses
/// any more, to delete once this is recorded.
pub(super) fn release(
    db: &Connection,
    chosen: &str,
    args: impl rusqlite::Params,
) -> Result<Vec<String>> {
    let query = format!("DELETE FROM blob_ref_v2 WHERE {chosen} RETURNING blob_id");
    let blobs = db
        .prepare_cached(&query)?
        .query_map(args, |row| row.get::<_, String>(0))?
        .collect::<Result<BTreeSet<_>>>()?;
    let mut unused = Vec::new();
    for blob in blobs {
        let hash = db
            .prepare_cached("DELETE FROM blob_v2 WHERE id=?1 AND NOT EXISTS(SELECT 1 FROM blob_ref_v2 WHERE blob_id=?1) RETURNING hash")?
            .query_row([&blob], |row| row.get::<_, String>(0))
            .optional()?;
        let Some(hash) = hash else { continue };
        let shared = db
            .prepare_cached("SELECT 1 FROM blob_v2 WHERE hash=?")?
            .exists([&hash])?;
        if !shared {
            unused.push(hash);
        }
    }
    Ok(unused)
}

/// Deletes files nothing uses. One that stays is found again when the service starts.
pub(super) fn discard(folder: Option<&Path>, unused: &[String]) {
    for hash in unused {
        if let Some(folder) = folder {
            let _ = fs::remove_file(folder.join(hash));
        }
    }
}

/// Deletes what a service that was cut off left in the folder of the files.
pub(super) fn sweep(db: &Connection, folder: &Path) -> Result<()> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Ok(());
    };
    let mut unused = Vec::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let part = name.starts_with("blob_") && name.ends_with(".part");
        let hash = name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit());
        let known = || {
            db.prepare_cached("SELECT 1 FROM blob_v2 WHERE hash=?")?
                .exists([&name])
        };
        if part || hash && !known()? {
            unused.push(name);
        }
    }
    discard(Some(folder), &unused);
    Ok(())
}

/// The first of `sizes` to send. Going over the limit drops the older half at once, so that the start
/// of the next requests stays the same and cached. The newest message is always sent whole.
fn first(sizes: &[(usize, usize)]) -> usize {
    let (mut first, mut total) = (0, 0);
    for (index, (message, size)) in sizes.iter().enumerate() {
        total += size;
        if total <= LIMIT && index - first < COUNT {
            continue;
        }
        while (total > LIMIT / 2 || index - first >= COUNT / 2) && sizes[first].0 != *message {
            total -= sizes[first].1;
            first += 1;
        }
    }
    first
}

impl Store {
    fn bytes(&self, item: &Value) -> Result<usize> {
        let bytes = self
            .0
            .prepare_cached("SELECT bytes FROM blob_v2 WHERE hash=? LIMIT 1")?
            .query_row([hash_of(item)], |row| row.get::<_, i64>(0))
            .optional()?;
        Ok(usize::try_from(bytes.unwrap_or_default()).unwrap_or_default())
    }

    /// Writes the size of each file of the messages they are numbered by, and which are left out.
    pub(super) fn weigh(&self, found: Vec<(usize, &mut Value)>) -> Result<()> {
        let mut sizes = Vec::with_capacity(found.len());
        for (index, item) in &found {
            sizes.push((*index, self.bytes(item)?));
        }
        let encoded = sizes
            .iter()
            .map(|(index, bytes)| (*index, bytes.div_ceil(3) * 4));
        let first = first(&encoded.collect::<Vec<_>>());
        for (index, (_, item)) in found.into_iter().enumerate() {
            item["bytes"] = json!(sizes[index].1);
            item["left"] = json!(index < first);
        }
        Ok(())
    }

    /// Reads the media the model is given, or says in their place why it is not.
    pub(super) fn load(&self, messages: &mut [Value]) -> Result<()> {
        let mut found = Vec::new();
        for (index, message) in messages.iter_mut().enumerate() {
            let media = message.get_mut("media").and_then(Value::as_array_mut);
            let media = media.into_iter().flatten();
            found.extend(media.map(|item| (index, item)));
        }
        let sizes = found.iter().map(|(index, item)| {
            let bytes = self.bytes(item)?;
            Ok((*index, bytes.div_ceil(3) * 4))
        });
        let first = first(&sizes.collect::<Result<Vec<_>>>()?);
        for (index, (_, item)) in found.into_iter().enumerate() {
            let named = named(item);
            if index < first {
                item["text"] = format!("{named} was left out to make room for newer files").into();
                continue;
            }
            let media = match hash_of(item) {
                Some(hash) => self.media(hash)?,
                None => None,
            };
            match media {
                Some(media) => item["data"] = BASE64_STANDARD.encode(media.bytes).into(),
                None => item["text"] = format!("{named} is no longer stored").into(),
            }
        }
        Ok(())
    }
}

fn decode(data: &str) -> String {
    let bytes = BASE64_STANDARD.decode(data).unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_files_are_written_out_and_media_kept_apart() {
        let message = json!({"text":"look","files":[
            {"data":"b25l","mime":"text/plain","source":{"type":"uri","uri":"file:///p/a.txt"},"name":"a.txt"},
            {"data":"c3Jj","mime":"application/x-directory","source":{"type":"uri","uri":"file:///p/lib"},"name":"lib"},
            {"data":"AA==","mime":"image/png","source":{"type":"inline"},"name":"shot.png","mention":{"start":0,"end":9,"text":"[Image 1]"}},
            {"data":"AA==","mime":"application/zip","source":{"type":"uri","uri":"file:///p/a%20b.zip"},"name":"a b.zip"}]});
        let (text, media) = user(&message);
        assert_eq!(
            text,
            "look\n\nAttached file: a.txt\n\none\n\nAttached directory: /p/lib\n\nsrc\n\nAttached file, not shown: /p/a b.zip (application/zip)"
        );
        assert_eq!(media.len(), 1);
        assert_eq!(media[0]["label"], "Attached file ([Image 1]): shot.png");
    }

    #[test]
    fn the_older_half_makes_room_at_once() {
        let each = |count: usize, size: usize| (0..count).map(|at| (at, size)).collect::<Vec<_>>();
        assert_eq!(first(&each(COUNT, 1)), 0);
        assert_eq!(first(&each(COUNT + 1, 1)), COUNT / 2 + 1);
        // The next ones do not move it.
        assert_eq!(first(&each(COUNT + 9, 1)), COUNT / 2 + 1);
        assert_eq!(first(&each(3, LIMIT / 2)), 2);
        assert_eq!(first(&[(0, 1), (1, LIMIT), (1, LIMIT)]), 1);
    }
}
