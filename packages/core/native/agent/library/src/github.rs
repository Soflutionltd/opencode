//! What GitHub says of many repositories at once.
use crate::Reply;
use arccode_library::Repository;
use futures_util::{StreamExt, TryStreamExt, stream};
use reqwest::{Client, StatusCode, header::HeaderMap};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const API: &str = "https://api.github.com";
/// How many are asked about in one request.
const BATCH: usize = 60;
const AT_ONCE: usize = 6;
const TRIES: u32 = 5;

pub struct GitHub {
    web: Client,
    token: String,
}

#[derive(Deserialize)]
pub struct Entry {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub sha: String,
    #[serde(default)]
    pub size: u32,
}

#[derive(Deserialize)]
struct Tree {
    tree: Vec<Entry>,
}

impl GitHub {
    pub fn new(web: Client, token: String) -> Self {
        Self { web, token }
    }

    /// Nothing when it does not exist, and patient when GitHub asks to wait.
    async fn ask(&self, path: &str, body: Option<&Value>) -> Reply<Option<Value>> {
        let mut pause = Duration::from_secs(5);
        for _ in 0..TRIES {
            let address = format!("{API}/{path}");
            let request = match body {
                Some(body) => self.web.post(address).json(body),
                None => self.web.get(address),
            };
            let reply = match request.bearer_auth(&self.token).send().await {
                Ok(reply) => reply,
                Err(_) => {
                    tokio::time::sleep(pause).await;
                    pause *= 3;
                    continue;
                }
            };
            if let Some(wait) = spent(reply.headers()).filter(|_| !reply.status().is_success()) {
                println!("GitHub asks to wait for {} minutes", wait.as_secs() / 60);
                tokio::time::sleep(wait).await;
                continue;
            }
            match reply.status() {
                StatusCode::UNAUTHORIZED => return Err("GitHub refused the token".into()),
                StatusCode::NOT_FOUND
                | StatusCode::CONFLICT
                | StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS => return Ok(None),
                status if status.is_success() => {
                    let wait = spent(reply.headers());
                    match reply.json::<Value>().await {
                        // A query says so in its answer.
                        Ok(found) if found["errors"][0]["type"] == "RATE_LIMITED" => {
                            pause = wait.unwrap_or(pause);
                        }
                        Ok(found) => return Ok(Some(found)),
                        // An answer cut on the way is asked again.
                        Err(_) => {}
                    }
                }
                _ => {
                    let wait = reply.headers().get("retry-after");
                    let wait = wait.and_then(|own| own.to_str().ok()?.parse().ok());
                    pause = wait.map_or(pause, Duration::from_secs);
                }
            }
            tokio::time::sleep(pause).await;
            pause *= 3;
        }
        Err(format!("GitHub does not answer for {path}").into())
    }

    async fn query(&self, fields: String) -> Reply<Value> {
        let body = json!({"query":format!("{{{fields}}}")});
        let reply = self.ask("graphql", Some(&body)).await?;
        let reply = reply.ok_or("GitHub has no query service")?;
        if reply["data"].is_null() {
            return Err(format!("GitHub refused a query: {}", reply["errors"]).into());
        }
        Ok(reply["data"].clone())
    }

    /// The stars of many, zero for one that is gone. Far lighter than all that is said of them.
    pub async fn stars(&self, names: Vec<String>) -> Reply<Vec<(String, u32)>> {
        let batches = names.chunks(BATCH).map(|batch| async move {
            let fields = batch.iter().enumerate().filter_map(|(at, name)| {
                let (owner, name) = name.split_once('/').filter(|_| valid(name))?;
                Some(format!(
                    "r{at}:repository(owner:{},name:{}){{stargazerCount}}",
                    json!(owner),
                    json!(name)
                ))
            });
            let found = self.query(fields.collect()).await?;
            let found = batch.iter().enumerate().map(|(at, name)| {
                let stars = found[format!("r{at}")]["stargazerCount"].as_u64();
                (
                    name.clone(),
                    stars.map_or(0, |own| own.try_into().unwrap_or(u32::MAX)),
                )
            });
            Reply::Ok(found.collect::<Vec<_>>())
        });
        let found = stream::iter(batches).buffer_unordered(AT_ONCE);
        let found = found.try_collect::<Vec<_>>().await?;
        Ok(found.into_iter().flatten().collect())
    }

    /// By their names in lowercase, those that moved included.
    pub async fn repositories(
        &self,
        names: BTreeSet<String>,
    ) -> Reply<BTreeMap<String, Repository>> {
        let names = names
            .into_iter()
            .filter(|name| valid(name))
            .collect::<Vec<_>>();
        let batches = names.chunks(BATCH).map(|batch| async move {
            let fields = batch.iter().enumerate().filter_map(|(at, name)| {
                let (owner, name) = name.split_once('/')?;
                Some(format!("r{at}:repository(owner:{},name:{}){{nameWithOwner stargazerCount pushedAt isPrivate licenseInfo{{spdxId}} owner{{avatarUrl(size:128)}} defaultBranchRef{{target{{oid}}}}}}", json!(owner), json!(name)))
            });
            let found = self.query(fields.collect()).await?;
            let found = batch.iter().enumerate().filter_map(|(at, name)| {
                Some((name.clone(), repository(&found[format!("r{at}")])?))
            });
            Reply::Ok(found.collect::<Vec<_>>())
        });
        let found = stream::iter(batches).buffer_unordered(AT_ONCE);
        let found = found.try_collect::<Vec<_>>().await?;
        Ok(found.into_iter().flatten().collect())
    }

    pub async fn tree(&self, repository: &Repository) -> Reply<Vec<Entry>> {
        let path = format!(
            "repos/{}/git/trees/{}?recursive=1",
            repository.name, repository.commit
        );
        let Some(found) = self.ask(&path, None).await? else {
            return Ok(Vec::new());
        };
        Ok(serde_json::from_value::<Tree>(found)?.tree)
    }

    /// The text of small files, by their content identifiers.
    pub async fn texts(&self, repository: &str, files: &[String]) -> Reply<Vec<(String, String)>> {
        let (owner, name) = repository.split_once('/').ok_or("not a repository")?;
        let mut texts = Vec::new();
        for batch in files.chunks(BATCH) {
            let fields = batch.iter().enumerate().map(|(at, sha)| {
                format!("f{at}:object(oid:{}){{... on Blob{{text}}}}", json!(sha))
            });
            let fields = fields.collect::<String>();
            let found = self
                .query(format!(
                    "r:repository(owner:{},name:{}){{{fields}}}",
                    json!(owner),
                    json!(name)
                ))
                .await?;
            texts.extend(batch.iter().enumerate().map(|(at, sha)| {
                let text = found["r"][format!("f{at}")]["text"].as_str();
                (sha.clone(), text.unwrap_or_default().to_owned())
            }));
        }
        Ok(texts)
    }
}

/// How long until more can be asked, when all that an hour allows was.
fn spent(headers: &HeaderMap) -> Option<Duration> {
    let own = |name: &str| headers.get(name)?.to_str().ok()?.parse::<u64>().ok();
    let reset = own("x-ratelimit-reset").filter(|_| own("x-ratelimit-remaining") == Some(0))?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let wait = Duration::from_secs(reset.saturating_sub(now.as_secs()) + 5);
    Some(wait.min(Duration::from_secs(3_900)))
}

fn valid(name: &str) -> bool {
    let right = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|own| own.is_ascii_alphanumeric() || b"-_.".contains(&own))
    };
    name.split_once('/')
        .is_some_and(|(owner, name)| right(owner) && right(name))
}

fn repository(found: &Value) -> Option<Repository> {
    if found["isPrivate"] != false {
        return None;
    }
    let license = found["licenseInfo"]["spdxId"].as_str();
    Some(Repository {
        name: found["nameWithOwner"].as_str()?.to_owned(),
        stars: found["stargazerCount"].as_u64()?.try_into().ok()?,
        pushed: found["pushedAt"].as_str()?.get(..10)?.to_owned(),
        license: license
            .filter(|own| *own != "NOASSERTION")
            .map(str::to_owned),
        icon: found["owner"]["avatarUrl"].as_str()?.to_owned(),
        commit: found["defaultBranchRef"]["target"]["oid"]
            .as_str()?
            .to_owned(),
    })
}

/// The repository an address names.
pub fn named(address: &str) -> Option<String> {
    let rest = address
        .split_once("github.com")?
        .1
        .trim_start_matches([':', '/']);
    let mut parts = rest.split(['/', '#', '?']);
    let (owner, name) = (parts.next()?, parts.next()?);
    let name = name.strip_suffix(".git").unwrap_or(name);
    let whole = format!("{owner}/{name}");
    valid(&whole).then_some(whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spent_hour_is_waited_for() {
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-reset", 1.into());
        headers.insert("x-ratelimit-remaining", 3.into());
        assert_eq!(spent(&headers), None);
        headers.insert("x-ratelimit-remaining", 0.into());
        assert_eq!(spent(&headers), Some(Duration::from_secs(5)));
    }
}
