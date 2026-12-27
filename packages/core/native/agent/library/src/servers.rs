//! MCP servers of the official registry. It takes any server, so only those with a known publisher or
//! a repository that people follow are kept.
use crate::{
    Made, Reply, categorize, fetch,
    github::{GitHub, named},
    shorten, title,
};
use arccode_library::{Category, Item, Kind, Need, Repository, Server};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use url::Url;

const REGISTRY: &str = "https://registry.modelcontextprotocol.io/v0.1/servers";
const PAGES: usize = 5_000;
/// Fewer stars say little.
const STARS: u32 = 250;
/// One with fewer is looked at again after some days only: there are tens of thousands of them.
const UNKNOWN: u32 = 50;
const DAYS: u64 = 14;
/// The servers of well-known services, checked by hand: the registry misses several of them.
const KNOWN: &str = include_str!("known.json");

#[derive(Serialize, Deserialize, Default)]
pub struct Registry {
    /// The newest change that was read.
    since: Option<String>,
    servers: BTreeMap<String, Known>,
    /// The day the little known repositories were last looked at.
    #[serde(default)]
    unknown: BTreeMap<String, u64>,
}

/// What is kept of an entry.
#[derive(Serialize, Deserialize, Clone)]
struct Known {
    title: Option<String>,
    about: String,
    icon: Option<String>,
    repository: Option<String>,
    server: Server,
}

#[derive(Deserialize)]
struct Chosen {
    name: String,
    about: String,
    category: Category,
    /// Whose picture on GitHub is shown.
    owner: String,
    repository: Option<String>,
    url: Option<String>,
    /// The package it is run from, in its last version.
    npm: Option<String>,
    #[serde(default)]
    arguments: Vec<String>,
    #[serde(default)]
    needs: Vec<Need>,
    /// Whether who makes the product publishes it.
    #[serde(default = "yes")]
    official: bool,
}

fn yes() -> bool {
    true
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// What must be given before it starts.
fn needs(given: &Value) -> Vec<Need> {
    let wanted = list(given)
        .iter()
        .filter(|own| own["isRequired"] == true && own["value"].is_null());
    let wanted = wanted.map(|own| Need {
        name: text(&own["name"]),
        about: shorten(&text(&own["description"])),
        secret: own["isSecret"] == true,
        prefix: String::new(),
    });
    wanted.filter(|own| !own.name.is_empty()).collect()
}

/// A program in a version that does not move. Those with arguments to choose are left out.
fn command(package: &Value) -> Option<Vec<String>> {
    let (name, version) = (
        package["identifier"].as_str()?,
        package["version"].as_str()?,
    );
    let plain = |own: &str, more: &[u8]| {
        !own.is_empty()
            && !own.starts_with('-')
            && own
                .bytes()
                .all(|own| own.is_ascii_alphanumeric() || more.contains(&own))
    };
    if !plain(name, b"@/-_.") || !plain(version, b"-_.+") || version == "latest" {
        return None;
    }
    let choices = list(&package["packageArguments"])
        .iter()
        .chain(list(&package["runtimeArguments"]));
    let mut fixed = Vec::new();
    for own in choices {
        match own["value"].as_str() {
            Some(value) if !value.contains('{') => {
                fixed.extend(
                    own["name"]
                        .as_str()
                        .filter(|_| own["type"] == "named")
                        .map(str::to_owned),
                );
                fixed.push(value.to_owned());
            }
            _ if own["isRequired"] == true => return None,
            _ => {}
        }
    }
    let mut own = match package["registryType"].as_str()? {
        "npm" => vec![
            "npx".to_owned(),
            "-y".to_owned(),
            format!("{name}@{version}"),
        ],
        "pypi" => vec!["uvx".to_owned(), format!("{name}@{version}")],
        _ => return None,
    };
    own.extend(fixed);
    Some(own)
}

fn read(entry: &Value) -> Option<(String, Option<Known>)> {
    let own = &entry["server"];
    let name = own["name"].as_str()?.to_owned();
    let status = &entry["_meta"]["io.modelcontextprotocol.registry/official"]["status"];
    if status != "active" {
        return Some((name, None));
    }
    let remote = list(&own["remotes"]).iter().find(|own| {
        let url = own["url"].as_str().unwrap_or_default();
        own["type"] == "streamable-http" && url.starts_with("https://") && !url.contains('{')
    });
    let server = match remote {
        Some(remote) => Some(Server {
            url: remote["url"].as_str().map(str::to_owned),
            needs: needs(&remote["headers"]),
            ..Server::default()
        }),
        None => list(&own["packages"]).iter().find_map(|package| {
            if package["transport"]["type"] != "stdio" {
                return None;
            }
            Some(Server {
                command: command(package)?,
                needs: needs(&package["environmentVariables"]),
                ..Server::default()
            })
        }),
    };
    let found = server.map(|server| Known {
        title: own["title"].as_str().map(str::to_owned),
        about: shorten(&text(&own["description"])),
        icon: list(&own["icons"])
            .iter()
            .find_map(|own| own["src"].as_str())
            .filter(|own| own.starts_with("https://"))
            .map(str::to_owned),
        repository: own["repository"]["url"].as_str().and_then(named),
        server,
    });
    Some((name, found))
}

/// Everything the first time, then what changed.
pub async fn refresh(web: &Client, registry: &mut Registry) -> Reply<()> {
    let (mut cursor, mut newest) = (None::<String>, registry.since.clone());
    for _ in 0..PAGES {
        let mut address = Url::parse(REGISTRY)?;
        address
            .query_pairs_mut()
            .append_pair("limit", "100")
            .append_pair("version", "latest");
        if let Some(since) = &registry.since {
            address
                .query_pairs_mut()
                .append_pair("updated_since", since);
        }
        if let Some(cursor) = &cursor {
            address.query_pairs_mut().append_pair("cursor", cursor);
        }
        let page = fetch::<Value>(web, address.as_str()).await?;
        for entry in list(&page["servers"]) {
            let at =
                entry["_meta"]["io.modelcontextprotocol.registry/official"]["updatedAt"].as_str();
            if newest.as_deref() < at {
                newest = at.map(str::to_owned);
            }
            match read(entry) {
                // Nothing says whether people trust one without a repository.
                Some((name, Some(known))) if known.repository.is_some() => {
                    registry.servers.insert(name, known);
                }
                Some((name, _)) => {
                    registry.servers.remove(&name);
                }
                None => {}
            }
        }
        cursor = page["metadata"]["nextCursor"]
            .as_str()
            .filter(|own| !own.is_empty())
            .map(str::to_owned);
        if cursor.is_none() {
            registry.since = newest;
            println!("{} servers in the registry", registry.servers.len());
            return Ok(());
        }
    }
    Err("the registry does not end".into())
}

fn chosen() -> Reply<Vec<Chosen>> {
    Ok(serde_json::from_str(KNOWN)?)
}

/// The repositories worth more than a look, with those of the servers checked by hand.
pub async fn repositories(
    github: &GitHub,
    registry: &mut Registry,
    today: u64,
) -> Reply<Vec<String>> {
    let named = registry
        .servers
        .values()
        .filter_map(|own| own.repository.as_ref());
    let named = named
        .map(|name| name.to_lowercase())
        .collect::<BTreeSet<_>>();
    registry
        .unknown
        .retain(|name, day| named.contains(name) && *day + DAYS > today);
    let asked = named
        .into_iter()
        .filter(|name| !registry.unknown.contains_key(name));
    let found = github.stars(asked.collect()).await?;
    let unknown = found.iter().filter(|(_, stars)| *stars < UNKNOWN);
    // Not all on the same day the next time.
    let unknown = unknown
        .enumerate()
        .map(|(at, (name, _))| (name.clone(), today - at as u64 % DAYS));
    registry.unknown.extend(unknown);
    let known = found.into_iter().filter(|(_, stars)| *stars >= STARS);
    let chosen = chosen()?.into_iter().filter_map(|own| own.repository);
    Ok(known.map(|(name, _)| name).chain(chosen).collect())
}

/// The last version of a package.
async fn newest(web: &Client, name: &str) -> Reply<Value> {
    let found = fetch::<Value>(web, &format!("https://registry.npmjs.org/{name}/latest")).await?;
    let version = text(&found["version"]);
    Ok(json!({"registryType":"npm","identifier":name,"version":version}))
}

/// A name the settings and the tools can use.
fn short(name: &str) -> String {
    let own = name.to_lowercase();
    let own = own
        .split(|own: char| !own.is_ascii_alphanumeric())
        .filter(|own| !own.is_empty());
    own.collect::<Vec<_>>().join("-").chars().take(40).collect()
}

/// Whether the publisher is the one of the repository. The registry checks the first part of a name,
/// an account of GitHub or a domain, but not the repository: any could borrow the stars of another.
fn owns(id: &str, repository: &str) -> bool {
    let plain = |own: &str| {
        let own = own.chars().filter(char::is_ascii_alphanumeric);
        own.collect::<String>().to_lowercase()
    };
    let space = id.split('/').next().unwrap_or(id);
    let (owner, project) = repository.split_once('/').unwrap_or((repository, ""));
    if let Some(account) = space.strip_prefix("io.github.") {
        return account.eq_ignore_ascii_case(owner);
    }
    let (owner, project) = (plain(owner), plain(project));
    space.split('.').skip(1).map(plain).any(|own| {
        const COMMON: [&str; 6] = ["com", "mcp", "www", "app", "api", "dev"];
        own.len() > 2
            && !COMMON.contains(&&*own)
            && (owner.contains(&own) || project.contains(&own) || own.contains(&owner))
    })
}

/// `PostHog` for `PostHog MCP Server`, and the name of its domain for one that says no more than that.
fn called(id: &str, given: Option<&str>) -> String {
    let (space, last) = id.split_once('/').unwrap_or(("", id));
    let given = given.filter(|own| own.chars().count() <= 40);
    let whole = given.map_or_else(|| title(last), str::to_owned);
    let mut name = whole.trim();
    for more in [" server", " mcp", " (mcp)"] {
        let cut = name.len().saturating_sub(more.len());
        if name
            .get(cut..)
            .is_some_and(|own| own.eq_ignore_ascii_case(more))
        {
            name = name[..cut].trim_end();
        }
    }
    if matches!(&*name.to_lowercase(), "mcp" | "server" | "") {
        return title(space.rsplit('.').next().unwrap_or(last));
    }
    name.to_owned()
}

pub async fn gather(
    web: &Client,
    known: &BTreeMap<String, Repository>,
    registry: &Registry,
    made: &mut Made,
) -> Reply<()> {
    let find = |name: &Option<String>| known.get(&name.as_ref()?.to_lowercase());
    let mut found = Vec::new();
    let (mut taken, mut addresses) = (HashSet::new(), HashSet::new());
    for own in chosen()? {
        let command = match &own.npm {
            Some(name) => command(&newest(web, name).await?).ok_or("a package has no version")?,
            None => Vec::new(),
        };
        let repository = find(&own.repository);
        taken.extend(repository.map(|own| own.name.clone()));
        addresses.extend(own.url.clone());
        let id = short(&own.name);
        let item = Item {
            kind: Kind::Mcp,
            category: own.category,
            about: own.about,
            repository: None,
            publisher: None,
            icon: Some(own.owner)
                .filter(|owner| !owner.is_empty())
                .map(|owner| format!("https://github.com/{owner}.png?size=128")),
            official: own.official,
            installs: 0,
            weeks: Vec::new(),
            revision: String::new(),
            scripts: 0,
            server: Some(Server {
                name: id.clone(),
                url: own.url,
                command: command.into_iter().chain(own.arguments).collect(),
                needs: own.needs,
            }),
            name: own.name,
            id,
        };
        found.push((repository, item));
    }
    for (id, own) in &registry.servers {
        let Some(repository) = find(&own.repository).filter(|own| own.stars >= STARS) else {
            continue;
        };
        if !owns(id, &repository.name) {
            continue;
        }
        // Some publish the same under many names: the first one stays.
        if own
            .server
            .url
            .as_ref()
            .is_some_and(|url| addresses.contains(url))
            || !taken.insert(repository.name.clone())
        {
            continue;
        }
        let name = called(id, own.title.as_deref());
        let mut server = own.server.clone();
        server.name = short(&name);
        let item = Item {
            kind: Kind::Mcp,
            id: id.clone(),
            category: categorize(&name, &own.about),
            name,
            about: own.about.clone(),
            repository: None,
            publisher: None,
            icon: own.icon.clone(),
            official: false,
            installs: 0,
            weeks: Vec::new(),
            revision: String::new(),
            scripts: 0,
            server: Some(server),
        };
        found.push((Some(repository), item));
    }
    println!("{} MCP servers", found.len());
    let found = found.into_iter();
    made.items
        .extend(found.map(|(repository, item)| (item, repository.map(|own| own.name.clone()))));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_say_how_to_reach_a_server() {
        let entry = |server: Value| json!({"server":server,"_meta":{"io.modelcontextprotocol.registry/official":{"status":"active"}}});
        let own = entry(
            json!({"name":"a/b","remotes":[{"type":"streamable-http","url":"https://a.test/mcp","headers":[{"name":"Key","isRequired":true,"isSecret":true}]}]}),
        );
        let (_, known) = read(&own).unwrap();
        let server = known.unwrap().server;
        assert_eq!(server.url.as_deref(), Some("https://a.test/mcp"));
        assert!(server.needs[0].secret);
        let package = |own: Value| entry(json!({"name":"a/b","packages":[own]}));
        let own = package(
            json!({"registryType":"npm","identifier":"@a/b","version":"1.2.0","transport":{"type":"stdio"}}),
        );
        assert_eq!(
            read(&own).unwrap().1.unwrap().server.command,
            ["npx", "-y", "@a/b@1.2.0"]
        );
        for wrong in [
            json!({"registryType":"npm","identifier":"--evil","version":"1.0.0","transport":{"type":"stdio"}}),
            json!({"registryType":"npm","identifier":"a","version":"latest","transport":{"type":"stdio"}}),
            json!({"registryType":"npm","identifier":"a","version":"1.0.0","transport":{"type":"stdio"},"packageArguments":[{"type":"positional","isRequired":true}]}),
        ] {
            assert!(read(&package(wrong)).unwrap().1.is_none());
        }
        assert_eq!(short("Chrome DevTools"), "chrome-devtools");
    }

    #[test]
    fn stars_are_not_borrowed() {
        assert!(owns("io.github.netdata/mcp-server", "netdata/netdata"));
        assert!(owns("com.posthog/mcp", "PostHog/posthog"));
        assert!(owns("app.worldmonitor/mcp", "someone/worldmonitor"));
        assert!(!owns("io.github.someone/tool", "famous/project"));
        assert!(!owns("com.example/mcp", "famous/mcp-servers"));
    }

    #[test]
    fn names_say_who_it_is() {
        assert_eq!(
            called("com.posthog/mcp", Some("PostHog MCP Server")),
            "PostHog"
        );
        assert_eq!(called("com.puter/mcp-server", None), "Puter");
        assert_eq!(called("a.b/next-draw", None), "Next Draw");
    }

    #[test]
    fn the_chosen_ones_can_be_read() {
        assert!(chosen().unwrap().len() > 20);
    }
}
