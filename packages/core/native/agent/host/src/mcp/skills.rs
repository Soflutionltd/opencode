//! Skills served by MCP servers, as `packages/core/src/plugin/mcp-skill.ts` offers them. Nothing is
//! read until a skill is used, and every file is checked against the size and digest it was listed with.
use super::{Client, Server, Servers};
use crate::{commands, skills};
use base64::{Engine, prelude::BASE64_STANDARD};
use rmcp::model::{SKILL_MD, Skill, SkillResource, SkillResources};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex, PoisonError},
};

/// A skill of a server.
#[derive(Debug)]
pub struct Served {
    pub server: String,
    pub entry: Skill,
    /// By their path in the skill, with its `SKILL.md`.
    files: BTreeMap<String, SkillResource>,
    /// Changes with any of its files.
    pub version: String,
    /// Files that were read and are what the server listed.
    read: Mutex<HashMap<String, Arc<[u8]>>>,
}

impl PartialEq for Served {
    fn eq(&self, other: &Self) -> bool {
        self.version == other.version
    }
}

fn digest(bytes: impl AsRef<[u8]>) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whether a path names something inside the folder it is relative to, on any system.
fn safe(path: &str) -> bool {
    let odd = |letter| matches!(letter, '\\' | '\0' | '?' | '#');
    !path.contains(odd)
        && url::Url::parse(path).is_err()
        && path.split('/').all(|part| {
            let part = part.to_lowercase().replace("%2e", ".");
            let hidden = ["%2f", "%5c", "%00"];
            !matches!(&*part, "" | "." | "..") && !hidden.iter().any(|code| part.contains(code))
        })
}

impl Served {
    fn new(server: &str, listed: &Value) -> Result<Self, String> {
        let entry = serde_json::from_value::<Skill>(listed.clone());
        let entry = entry.map_err(|error| error.to_string())?;
        entry.validate().map_err(|error| error.to_string())?;
        if !(1..=1024).contains(&entry.frontmatter.description.chars().count()) {
            return Err("its description must be 1 to 1024 characters".into());
        }
        let SkillResources::Files(resources) = &entry.resources else {
            return Err("it lists no files to check".into());
        };
        let root = entry.uri.strip_suffix(SKILL_MD).unwrap_or_default();
        let files = resources.iter().filter_map(|file| {
            let path = file.uri.strip_prefix(root).filter(|path| safe(path))?;
            Some((path.to_owned(), file.clone()))
        });
        let files = files.collect::<BTreeMap<_, _>>();
        if !files.contains_key(SKILL_MD) {
            return Err(format!("it lists no {SKILL_MD}"));
        }
        let mut parts = resources
            .iter()
            .map(|file| format!("{} {}", file.uri, file.digest))
            .collect::<Vec<_>>();
        parts.sort();
        parts.splice(0..0, [server.to_owned(), entry.uri.clone()]);
        // The lengths the main server hashes, so that what was approved there is approved here.
        let parts = parts.iter().map(|part| {
            let length = part.encode_utf16().count();
            format!("{length}:{part}")
        });
        let version = format!("sha256:{}", digest(parts.collect::<String>()));
        Ok(Self {
            server: server.into(),
            entry,
            files,
            version,
            read: Mutex::default(),
        })
    }

    /// Its files besides `SKILL.md`.
    pub fn files(&self) -> impl Iterator<Item = &str> {
        let files = self.files.keys().map(String::as_str);
        files.filter(|file| *file != SKILL_MD)
    }

    pub fn has(&self, file: &str) -> bool {
        self.files.contains_key(file)
    }

    fn known(&self, file: &str) -> Option<Arc<[u8]>> {
        let read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
        read.get(file).cloned()
    }

    /// Its instructions, once they were read.
    pub fn body(&self) -> Option<String> {
        let bytes = self.known(SKILL_MD)?;
        let text = std::str::from_utf8(&bytes).ok()?;
        Some(skills::parts(text)?.1.to_owned())
    }

    fn check(&self, file: &str, listed: &SkillResource, bytes: &[u8]) -> Result<(), String> {
        let uri = &listed.uri;
        if bytes.len() as u64 != listed.size {
            let (size, wanted) = (bytes.len(), listed.size);
            return Err(format!(
                "{uri} is {size} bytes; the skill entry lists {wanted}"
            ));
        }
        let found = format!("sha256:{}", digest(bytes));
        if found != listed.digest {
            let wanted = &listed.digest;
            return Err(format!(
                "{uri} has digest {found}; the skill entry lists {wanted}"
            ));
        }
        if file != SKILL_MD {
            return Ok(());
        }
        let text = std::str::from_utf8(bytes).map_err(|_| format!("{uri} is not valid UTF-8"))?;
        // What the model was told of the skill is what its file says.
        let own = skills::parts(text).and_then(|(fields, _)| serde_json::to_value(fields).ok());
        if own.is_none() || own != serde_json::to_value(&self.entry.frontmatter).ok() {
            return Err(format!(
                "the frontmatter of {uri} differs from the skill entry"
            ));
        }
        Ok(())
    }
}

/// Every valid skill of a list. All copies of one that is there twice are left out.
fn accept(server: &str, listed: &[Value], before: &[Arc<Served>]) -> Vec<Arc<Served>> {
    let mut found = Vec::<Arc<Served>>::with_capacity(listed.len());
    let (mut seen, mut twice) = (BTreeSet::new(), BTreeSet::new());
    for item in listed {
        let uri = item["uri"].as_str().unwrap_or_default();
        if !seen.insert(uri) {
            twice.insert(uri);
        }
        match Served::new(server, item) {
            // The files that were read stay read.
            Ok(served) => found.push(match before.iter().find(|old| ***old == served) {
                Some(old) => old.clone(),
                None => Arc::new(served),
            }),
            Err(reason) => {
                eprintln!("ArcCode ignored a skill of MCP server {server}: {uri}: {reason}")
            }
        }
    }
    found.retain(|served| !twice.contains(served.entry.uri.as_str()));
    found
}

/// A server's name as the first part of an ID, which cannot hold a path separator.
fn label(server: &str) -> String {
    server.replace('/', "%2F").replace('\\', "%5C")
}

fn path(uri: &str) -> Vec<&str> {
    let path = uri.split_once("://").map_or(uri, |(_, path)| path);
    let path = path.strip_suffix(SKILL_MD).unwrap_or(path);
    path.trim_end_matches('/').split('/').collect()
}

/// `<server>:<name>` for each skill. Those of one name are told apart by the last parts of their
/// paths, `docs:billing.refunds` and `docs:support.refunds`.
fn names(listed: &[Arc<Served>]) -> Vec<(String, Arc<Served>)> {
    let mut named = Vec::with_capacity(listed.len());
    for served in listed {
        let own = served.entry.name();
        let group = listed.iter().filter(|other| other.entry.name() == own);
        let group = group.map(|other| path(&other.entry.uri));
        let group = group.collect::<Vec<_>>();
        let whole = path(&served.entry.uri);
        let tail =
            |parts: &[&str], count: usize| parts[parts.len().saturating_sub(count)..].join(".");
        let longest = group.iter().map(Vec::len).max().unwrap_or_default();
        let count = (2..=longest).find(|count| {
            let tails = group.iter().map(|parts| tail(parts, *count));
            tails.collect::<BTreeSet<_>>().len() == group.len()
        });
        let name = match count {
            _ if group.len() == 1 => own.to_owned(),
            Some(count) => tail(&whole, count),
            None => format!("{}.{}", whole.join("."), &digest(&served.entry.uri)[..8]),
        };
        named.push((format!("{}:{name}", label(&served.server)), served.clone()));
    }
    named
}

/// The server and the `SKILL.md` that `docs:skill://acme/refunds/SKILL.md` names.
fn address(id: &str) -> Option<(&str, &str)> {
    let (server, uri) = id.split_once(':')?;
    let (scheme, _) = uri.split_once(':')?;
    let named = |letter: char| letter.is_ascii_alphanumeric() || "+.-".contains(letter);
    let whole = scheme.starts_with(|letter: char| letter.is_ascii_alphabetic())
        && scheme.chars().all(named)
        && uri.ends_with("/SKILL.md");
    (whole && !server.is_empty()).then_some((server, uri))
}

impl Servers {
    /// The skills of every server with the ID each goes by.
    pub fn skills(&self) -> Vec<(String, Arc<Served>)> {
        let mut found = Vec::new();
        for server in self.all() {
            let state = server.state.borrow();
            found.extend(names(state.skills.as_deref().unwrap_or_default()));
            // Named by their whole path, so they never take the ID of a listed one.
            found.extend(state.confirmed.iter().map(|served| {
                let path = path(&served.entry.uri).join(".");
                (format!("{}:{path}", label(&server.name)), served.clone())
            }));
        }
        found
    }

    /// Reads the list again. The one that began last is the one kept.
    pub(super) async fn learn(&self, server: &Server, client: &Arc<Client>) {
        let _turn = server.listing.lock().await;
        let listed = client.skills(self.limits(server).catalog()).await;
        if !server.holds(client) {
            return;
        }
        let mut changed = false;
        server.state.send_modify(|state| {
            let before = state.skills.take();
            let found = match listed {
                Ok(listed) => accept(&server.name, &listed, before.as_deref().unwrap_or_default()),
                Err(error) => {
                    let name = &server.name;
                    eprintln!("ArcCode could not list the skills of MCP server {name}: {error}");
                    // The last list stands.
                    state.skills = Some(before.unwrap_or_default());
                    return;
                }
            };
            // A server that lists none can still have changed one it only confirmed.
            changed = before.is_none_or(|before| before != found) || found.is_empty();
            if changed {
                state.confirmed.clear();
            }
            state.skills = Some(found);
        });
        if changed {
            self.told().await;
        }
    }

    /// Lets clients know when the skills or commands are no longer the ones they were given.
    pub(super) async fn told(&self) {
        if let Some(host) = self.host.get().and_then(std::sync::Weak::upgrade) {
            let _ = skills::all(&host).await;
            let _ = commands::all(&host).await;
        }
    }

    /// The ID of a skill named by its address, which its server confirms if it did not list it.
    /// Nothing when this is no such address.
    pub async fn resolve(self: &Arc<Self>, id: &str) -> Result<Option<String>, String> {
        let Some((name, uri)) = address(id) else {
            return Ok(None);
        };
        let known = || {
            let own = |served: &Served| served.server == name && served.entry.uri == uri;
            let found = self.skills().into_iter().find(|(_, served)| own(served));
            found.map(|(id, _)| id)
        };
        if let Some(id) = known() {
            return Ok(Some(id));
        }
        let refused =
            |error: String| format!("MCP server \"{name}\" did not confirm {uri}: {error}");
        let (server, client, _hold) = self.ready(name).await.map_err(refused)?;
        let limit = self.limits(&server).execution();
        let entry = client.skill(uri, limit).await.map_err(refused)?;
        let served = Served::new(name, &entry).map_err(refused)?;
        if served.entry.uri != uri {
            return Err(refused(format!("it answered with {}", served.entry.uri)));
        }
        server.state.send_modify(|state| {
            state.confirmed.retain(|other| other.entry.uri != uri);
            state.confirmed.push(Arc::new(served));
        });
        Ok(known())
    }

    /// One file of a skill, once it is what the server listed.
    pub async fn file(
        self: &Arc<Self>,
        id: &str,
        served: &Served,
        file: &str,
    ) -> Result<Arc<[u8]>, String> {
        if let Some(bytes) = served.known(file) {
            return Ok(bytes);
        }
        let failed = |error: String| format!("Failed to load {file} of skill {id}: {error}");
        let listed = served.files.get(file);
        let listed = listed.ok_or_else(|| failed("no such file".into()))?;
        let (server, client, _hold) = self.ready(&served.server).await.map_err(failed)?;
        let limit = self.limits(&server).execution();
        let reply = client.read(&listed.uri, limit).await.map_err(failed)?;
        let parts = reply["contents"].as_array().map(Vec::as_slice);
        let mut parts = parts.unwrap_or_default().iter();
        let part = parts.find(|part| part["uri"] == *listed.uri);
        let part = part.ok_or_else(|| failed(format!("no contents for {}", listed.uri)))?;
        let bytes = match (part["text"].as_str(), part["blob"].as_str()) {
            (Some(text), _) => text.as_bytes().to_vec(),
            (None, Some(data)) => BASE64_STANDARD
                .decode(data)
                .map_err(|_| failed(format!("invalid base64 for {}", listed.uri)))?,
            _ => return Err(failed(format!("no contents for {}", listed.uri))),
        };
        served.check(file, listed, &bytes).map_err(failed)?;
        let bytes = Arc::<[u8]>::from(bytes);
        let mut read = served.read.lock().unwrap_or_else(PoisonError::into_inner);
        read.insert(file.into(), bytes.clone());
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn listed(uri: &str, files: &[&str]) -> Value {
        let name = path(uri).last().unwrap().to_string();
        let root = uri.strip_suffix(SKILL_MD).unwrap();
        let files = files.iter().chain([&SKILL_MD]).map(|file| {
            json!({"uri":format!("{root}{file}"),"size":1,"digest":format!("sha256:{}", digest(file))})
        });
        json!({"uri":uri,"frontmatter":{"name":name,"description":"About"},"resources":files.collect::<Vec<_>>()})
    }

    #[test]
    fn skills_of_one_name_are_told_apart() {
        let uris = [
            "skill://acme/billing/refunds/SKILL.md",
            "skill://acme/support/refunds/SKILL.md",
            "skill://acme/tidy/SKILL.md",
            "a://x/same/SKILL.md",
            "b://x/same/SKILL.md",
        ];
        let list = uris.map(|uri| listed(uri, &[])).to_vec();
        let found = names(&accept("up/docs", &list, &[]));
        let found = found.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>();
        assert_eq!(
            found[..3],
            [
                "up%2Fdocs:billing.refunds",
                "up%2Fdocs:support.refunds",
                "up%2Fdocs:tidy"
            ]
        );
        assert!(found[3].starts_with("up%2Fdocs:x.same.") && found[3] != found[4]);
    }

    #[test]
    fn entries_that_cannot_be_checked_are_left_out() {
        let good = listed("skill://a/SKILL.md", &["refs/x.md", "a%2Fb"]);
        let mut dynamic = listed("skill://b/SKILL.md", &[]);
        dynamic["resources"] = json!("dynamic");
        let twice = listed("skill://c/SKILL.md", &[]);
        let mut wrong = listed("skill://d/SKILL.md", &[]);
        wrong["frontmatter"]["name"] = json!("other");
        let list = [good.clone(), dynamic, twice.clone(), twice, wrong, json!(1)];
        let found = accept("s", &list, &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].files().collect::<Vec<_>>(), ["refs/x.md"]);
        assert!(Arc::ptr_eq(&accept("s", &[good], &found)[0], &found[0]));
        for path in ["../a", "/a", "a//b", "c:/a", "a\\b", "http://a", "", "a?b"] {
            assert!(!safe(path), "{path}");
        }
    }

    #[test]
    fn addresses_name_a_server_and_a_file() {
        let whole = "docs:skill://acme/refunds/SKILL.md";
        assert_eq!(
            address(whole),
            Some(("docs", "skill://acme/refunds/SKILL.md"))
        );
        for id in [
            "tidy",
            "docs:tidy",
            ":a://b/SKILL.md",
            "docs:a://b/other.md",
        ] {
            assert_eq!(address(id), None, "{id}");
        }
    }
}
