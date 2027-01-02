//! Only the native file chooser supplies the path. Archive members never touch the filesystem.
use super::Reply;
use base64::{Engine, prelude::BASE64_STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{Cursor, Read},
    path::PathBuf,
    time::Duration,
};
use zip::ZipArchive;

const LIMIT: usize = 256 << 20;
const FILE: usize = 16 << 20;
#[derive(Deserialize)]
pub struct Request {
    path: PathBuf,
    server: String,
    authorization: String,
    selection: Option<HashSet<String>>,
    fingerprint: Option<String>,
}

fn digest(text: &[u8]) -> String {
    format!("{:x}", Sha256::digest(text))
}

fn date(value: &Value) -> Option<i64> {
    if let Some(seconds) = value.as_f64() {
        return Some((seconds * 1000.0) as i64);
    }
    chrono::DateTime::parse_from_rfc3339(value.as_str()?)
        .ok()
        .map(|at| at.timestamp_millis())
}

struct Export<'a> {
    zip: Option<ZipArchive<Cursor<&'a [u8]>>>,
    files: HashMap<String, Option<usize>>,
    budget: usize,
}

impl<'a> Export<'a> {
    fn read(bytes: &'a [u8]) -> Reply<(Self, Vec<Value>)> {
        let mut files = HashMap::new();
        let mut budget = LIMIT;
        let mut chats = Vec::new();
        let zip = if bytes.starts_with(b"PK") {
            let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| "archive")?;
            for index in 0..archive.len() {
                let mut entry = archive.by_index(index).map_err(|_| "archive")?;
                if !entry.is_file() {
                    continue;
                }
                let path = entry.enclosed_name().ok_or("archive")?;
                let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if name == "conversations.json"
                    || name
                        .strip_prefix("conversations-")
                        .and_then(|s| s.strip_suffix(".json"))
                        .is_some_and(|s| s.parse::<usize>().is_ok())
                {
                    let mut raw = Vec::new();
                    entry
                        .by_ref()
                        .take(budget as u64 + 1)
                        .read_to_end(&mut raw)
                        .map_err(|_| "archive")?;
                    budget = budget.checked_sub(raw.len()).ok_or("large")?;
                    chats
                        .extend(serde_json::from_slice::<Vec<Value>>(&raw).map_err(|_| "archive")?);
                } else {
                    for alias in [
                        Some(name),
                        name.strip_prefix("file-")
                            .and_then(|tail| tail.split_once('-'))
                            .map(|(key, _)| &name[..5 + key.len()]),
                        name.rsplit_once('.').map(|(stem, _)| stem),
                        name.split_once('-')
                            .and_then(|_| name.split_once("-file-").map(|(id, _)| id)),
                        name.split_once('-')
                            .and_then(|_| name.split_once('_').map(|(id, _)| id)),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        files
                            .entry(alias.to_owned())
                            .and_modify(|slot| {
                                if *slot != Some(index) {
                                    *slot = None;
                                }
                            })
                            .or_insert(Some(index));
                    }
                }
            }
            Some(archive)
        } else {
            chats = serde_json::from_slice(bytes).map_err(|_| "archive")?;
            None
        };
        if chats.is_empty() {
            return Err("archive");
        }
        Ok((Self { zip, files, budget }, chats))
    }

    fn attachment(&mut self, part: &Value) -> Option<(usize, Value)> {
        let id = part["id"]
            .as_str()
            .or_else(|| part["file_uuid"].as_str())
            .or_else(|| part["asset_pointer"].as_str()?.rsplit("//").next());
        let name = part["name"].as_str().or_else(|| part["file_name"].as_str());
        let index = id
            .into_iter()
            .chain(name)
            .find_map(|s| self.files.get(s).copied().flatten())?;
        let file = self.zip.as_mut()?.by_index(index).ok()?;
        let filename = file.enclosed_name()?.file_name()?.to_str()?.to_owned();
        let filename = name
            .and_then(|s| std::path::Path::new(s).file_name()?.to_str())
            .unwrap_or(&filename);
        let mime = mime_guess::from_path(filename).first_raw()?;
        if !matches!(
            mime,
            "image/jpeg"
                | "image/png"
                | "image/webp"
                | "image/gif"
                | "application/pdf"
                | "text/plain"
                | "text/markdown"
                | "text/csv"
        ) {
            return None;
        }
        let mut raw = Vec::new();
        file.take(FILE as u64 + 1).read_to_end(&mut raw).ok()?;
        if raw.is_empty() || raw.len() > FILE {
            return None;
        }
        self.budget = self.budget.checked_sub(raw.len())?;
        Some((
            index,
            json!({"name":filename,"source":{"type":"file"},"mime":mime,"data":BASE64_STANDARD.encode(raw)}),
        ))
    }
}

fn messages(chat: &Value) -> Reply<(&'static str, Vec<&Value>)> {
    if let Some(items) = chat["chat_messages"].as_array() {
        return Ok(("Claude", items.iter().collect()));
    }
    let tree = chat["mapping"].as_object().ok_or("archive")?;
    let mut node = chat["current_node"].as_str().ok_or("archive")?;
    let mut chain = Vec::new();
    let mut seen = HashSet::new();
    loop {
        if !seen.insert(node) {
            return Err("archive");
        }
        let item = tree.get(node).ok_or("archive")?;
        if item["message"].is_object() {
            chain.push(&item["message"]);
        }
        let Some(parent) = item["parent"].as_str() else {
            break;
        };
        node = parent;
    }
    chain.reverse();
    Ok(("ChatGPT", chain))
}

fn convert(
    chat: &Value,
    archive: &mut Export,
    selection: Option<&HashSet<String>>,
) -> Reply<Option<(Value, usize)>> {
    let (source, items) = messages(chat)?;
    let key = ["conversation_id", "uuid", "id"]
        .iter()
        .find_map(|k| chat[k].as_str())
        .filter(|s| !s.is_empty())
        .ok_or("archive")?;
    let sid = format!("ses_arc{}", digest(format!("{source}:{key}").as_bytes()));
    if selection.is_some_and(|ids| !ids.contains(&sid)) {
        return Ok(None);
    }
    let title = chat["title"]
        .as_str()
        .or_else(|| chat["name"].as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(source);
    let mut missing = 0;
    let mut output = Vec::new();
    let mut at = date(&chat["create_time"])
        .or_else(|| date(&chat["created_at"]))
        .unwrap_or_default();
    let created = at;
    for (index, item) in items.iter().enumerate() {
        let role = item["sender"]
            .as_str()
            .or_else(|| item["author"]["role"].as_str());
        let user = match role {
            Some("human" | "user") => true,
            Some("assistant") => false,
            _ => continue,
        };
        if item["metadata"]["is_visually_hidden_from_conversation"] == true
            || item["recipient"].as_str().is_some_and(|r| r != "all")
        {
            continue;
        }
        let content = &item["content"];
        let parts = content
            .as_array()
            .or_else(|| content["parts"].as_array())
            .into_iter()
            .flatten();
        let mut text = parts
            .clone()
            .filter_map(|p| {
                p.as_str()
                    .or_else(|| (p["type"] == "text").then(|| p["text"].as_str()).flatten())
            })
            .collect::<Vec<_>>()
            .join("\n");
        if text.is_empty() {
            text = item["text"]
                .as_str()
                .or_else(|| content["text"].as_str())
                .unwrap_or_default()
                .into();
        }
        let mut files = Vec::new();
        let mut seen = HashSet::new();
        let attachments = [
            &item["metadata"]["attachments"],
            &item["attachments"],
            &item["files"],
        ]
        .into_iter()
        .filter_map(Value::as_array)
        .flatten();
        // A picture of a message is both an attachment and a pointer to it.
        let named = attachments.clone().filter_map(|part| part["id"].as_str());
        let named = named.collect::<HashSet<_>>();
        let pointers = parts.filter(|part| {
            let pointer = part["asset_pointer"].as_str();
            pointer.is_some_and(|own| !own.rsplit("//").next().is_some_and(|id| named.contains(id)))
        });
        for part in attachments.chain(pointers) {
            if let Some(body) = part["extracted_content"].as_str().filter(|s| !s.is_empty()) {
                text.push('\n');
                text.push_str(body);
            }
            if user && let Some((id, file)) = archive.attachment(part) {
                if seen.insert(id) {
                    files.push(file);
                }
            } else {
                missing += 1;
            }
        }
        if text.trim().is_empty() && files.is_empty() {
            continue;
        }
        at = date(&item["create_time"])
            .or_else(|| date(&item["created_at"]))
            .unwrap_or(at);
        let id = format!("msg_{}", digest(format!("{sid}:{index}").as_bytes()));
        output.push(if user {json!({"id":id,"type":"user","time":{"created":at},"text":text,"files":files})}else{json!({"id":id,"type":"assistant","time":{"created":at,"completed":at},"agent":"build","model":{"providerID":source,"id":item["metadata"]["model_slug"].as_str().unwrap_or(source)},"finish":"stop","content":[{"type":"text","text":text}]})});
    }
    if output.is_empty() {
        return Ok(None);
    }
    let created = if created == 0 {
        output[0]["time"]["created"].as_i64().unwrap_or_default()
    } else {
        created
    };
    at = date(&chat["update_time"])
        .or_else(|| date(&chat["updated_at"]))
        .unwrap_or(at)
        .max(at);
    Ok(Some((
        json!({"info":{"id":sid,"title":title,"metadata":{"arcImport":source},"time":{"created":created,"idle":at,"viewed":at}},"messages":output}),
        missing,
    )))
}

pub async fn run(request: Request) -> Reply<Value> {
    let url = url::Url::parse(&request.server).map_err(|_| "offline")?;
    if url.scheme() != "http"
        || !matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
        || request.authorization.is_empty()
    {
        return Err("offline");
    }
    let mut raw = Vec::new();
    let file = File::open(request.path).map_err(|_| "archive")?;
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= LIMIT as u64)
    {
        return Err("large");
    }
    file.take(LIMIT as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|_| "archive")?;
    if raw.len() > LIMIT {
        return Err("large");
    }
    let fingerprint = digest(&raw);
    if request.selection.is_some() && request.fingerprint.as_ref() != Some(&fingerprint) {
        return Err("changed");
    }
    let (mut archive, chats) = Export::read(&raw)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|_| "offline")?;
    let call = |method, path: &str| {
        client
            .request(
                method,
                format!("{}/api/{path}", request.server.trim_end_matches('/')),
            )
            .header("Authorization", &request.authorization)
    };
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let mut skipped = 0;
    let mut count = 0;
    for chat in chats {
        let Some((mut payload, missing)) = convert(&chat, &mut archive, request.selection.as_ref())
            .ok()
            .flatten()
        else {
            skipped += 1;
            continue;
        };
        let info = &payload["info"];
        let id = info["id"].as_str().ok_or("archive")?;
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let response = call(reqwest::Method::GET, &format!("session/{id}"))
            .send()
            .await
            .map_err(|_| "offline")?;
        let known = match response.status().as_u16() {
            200 => true,
            404 => false,
            _ => return Err("offline"),
        };
        if request.selection.is_none() {
            rows.push(json!({"id":id,"title":info["title"],"source":info["metadata"]["arcImport"],"date":info["time"]["created"],"known":known,"missing":missing}));
            continue;
        }
        if known {
            continue;
        }
        let location = call(reqwest::Method::POST, "experimental/location/scratch")
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|_| "offline")?
            .bytes()
            .await
            .map_err(|_| "offline")?;
        let location: Value = serde_json::from_slice(&location).map_err(|_| "offline")?;
        let directory = location["directory"].as_str().ok_or("offline")?;
        payload["location"] = json!({"directory":directory});
        let result = call(reqwest::Method::POST, "experimental/session/import")
            .header("Content-Type", "application/json")
            .body(payload.to_string())
            .send()
            .await
            .map_err(|_| "offline")?;
        if !result.status().is_success() {
            return Err("partial");
        }
        count += 1;
    }
    if request.selection.is_none() && rows.is_empty() {
        return Err("archive");
    }
    Ok(json!({"rows":rows,"fingerprint":fingerprint,"skipped":skipped,"count":count}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_picture_that_is_kept_is_not_missing() {
        let picture = |id: &str| json!({"content_type":"image_asset_pointer","asset_pointer":format!("sediment://{id}")});
        let chat = json!({"id":"a","title":"Photo","create_time":1.0,"current_node":"n","mapping":{"n":{"message":{
            "author":{"role":"user"},"metadata":{"attachments":[{"id":"file_1","name":"photo.png"}]},
            "content":{"parts":[picture("file_1"),picture("file_2"),"Look"]}}}}});
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let plain = zip::write::SimpleFileOptions::default();
        zip.start_file("conversations.json", plain).unwrap();
        zip.write_all(json!([chat]).to_string().as_bytes()).unwrap();
        zip.start_file("file_1.dat", plain).unwrap();
        zip.write_all(b"png").unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let (mut archive, chats) = Export::read(&bytes).unwrap();
        let (kept, missing) = convert(&chats[0], &mut archive, None).unwrap().unwrap();
        assert_eq!(kept["messages"][0]["files"][0]["name"], "photo.png");
        assert_eq!(missing, 1);
    }
}
