//! Skills ranked by skills.sh, and the plugins of the public marketplace of Claude Code.
use crate::{
    Made, Reply, categorize, fetch,
    github::{Entry, GitHub, named},
    shorten, title,
};
use arccode_library::{Folder, Item, Kind, Repository};
use futures_util::{StreamExt, TryStreamExt, stream};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

const RANKING: &str = "https://skills.sh/api/skills/all-time";
const PLUGINS: &str = "https://raw.githubusercontent.com/anthropics/claude-plugins-official/main/.claude-plugin/marketplace.json";
const HOME: &str = "anthropics/claude-plugins-official";
const MANIFEST: &str = "SKILL.md";
const PAGES: usize = 200;
const PAGES_AT_ONCE: usize = 4;
const AT_ONCE: usize = 6;
/// A repository with more keeps those named like their folder.
const READ: usize = 400;
/// Over these, it is not one skill or one plugin.
const FILES: usize = 300;
const BYTES: u32 = 8 * 1024 * 1024;
const PROGRAMS: [&str; 17] = [
    "sh", "bash", "zsh", "py", "js", "mjs", "cjs", "ts", "rb", "pl", "php", "ps1", "bat", "cmd",
    "exe", "go", "swift",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    pub source: String,
    skill_id: String,
    name: String,
    #[serde(default)]
    installs: u32,
    #[serde(default)]
    weekly_installs: Vec<u32>,
    #[serde(default)]
    is_official: bool,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Head {
    name: String,
    about: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plugin {
    name: String,
    display_name: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    author: Value,
    #[serde(default)]
    source: Value,
}

impl Plugin {
    pub fn repository(&self) -> Option<String> {
        match &self.source {
            Value::String(_) => Some(HOME.to_owned()),
            own => {
                let given = own["repo"].as_str().map(str::to_owned);
                given.or_else(|| named(own["url"].as_str()?))
            }
        }
    }

    fn folder(&self) -> String {
        let own = self
            .source
            .as_str()
            .or_else(|| self.source["path"].as_str());
        let own = own.unwrap_or_default();
        own.trim_start_matches("./").trim_matches('/').to_owned()
    }
}

pub async fn listed(web: &Client) -> Reply<Vec<Listed>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Page {
        skills: Vec<Listed>,
        has_more: bool,
    }
    let mut found = Vec::new();
    // A page takes the source several seconds.
    let pages = (0..PAGES)
        .map(|page| async move { fetch::<Page>(web, &format!("{RANKING}/{page}")).await });
    let mut pages = stream::iter(pages).buffered(PAGES_AT_ONCE);
    while let Some(page) = pages.try_next().await? {
        found.extend(page.skills);
        if !page.has_more {
            break;
        }
    }
    println!("{} skills listed", found.len());
    Ok(found)
}

pub async fn plugins(web: &Client) -> Reply<Vec<Plugin>> {
    #[derive(Deserialize)]
    struct Marketplace {
        plugins: Vec<Value>,
    }
    let found = fetch::<Marketplace>(web, PLUGINS)
        .await?
        .plugins
        .into_iter();
    // One that is written another way does not hide the rest.
    Ok(found
        .filter_map(|own| serde_json::from_value(own).ok())
        .collect())
}

/// The front matter of a `SKILL.md`.
fn head(text: &str) -> Head {
    let read = || {
        let rest = text.trim_start_matches('\u{feff}').strip_prefix("---")?;
        let (front, _) = rest.split_once("\n---")?;
        let front = yaml_serde::from_str::<BTreeMap<String, yaml_serde::Value>>(front).ok()?;
        let own = |name| {
            front
                .get(name)
                .and_then(yaml_serde::Value::as_str)
                .unwrap_or_default()
                .trim()
        };
        Some(Head {
            name: own("name").to_owned(),
            about: shorten(own("description")),
        })
    };
    read().unwrap_or_default()
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

fn last(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The files under a folder, unless they are too many or too large to be one skill.
fn under(tree: &[Entry], folder: &str) -> Option<Folder> {
    let start = if folder.is_empty() {
        String::new()
    } else {
        format!("{folder}/")
    };
    let files = tree.iter().filter(|entry| entry.kind == "blob");
    let files =
        files.filter_map(|entry| Some((entry.path.strip_prefix(&start)?.to_owned(), entry.size)));
    let files = files.take(FILES + 1).collect::<Vec<_>>();
    let small = files
        .iter()
        .map(|(_, size)| *size)
        .fold(0, u32::saturating_add)
        <= BYTES;
    (!files.is_empty() && files.len() <= FILES && small).then(|| Folder {
        path: folder.to_owned(),
        files,
    })
}

fn programs(folder: &Folder) -> u32 {
    let own = folder.files.iter().filter(|(path, _)| {
        path.rsplit_once('.')
            .is_some_and(|(_, end)| PROGRAMS.contains(&end))
    });
    own.count().try_into().unwrap_or(u32::MAX)
}

fn revision(tree: &[Entry], repository: &Repository, folder: &str) -> String {
    let own = tree
        .iter()
        .find(|entry| entry.kind == "tree" && entry.path == folder);
    let own = own.map_or(&*repository.commit, |entry| &*entry.sha);
    own.chars().take(12).collect()
}

pub async fn gather(
    github: &GitHub,
    known: &BTreeMap<String, Repository>,
    listed: Vec<Listed>,
    heads: &mut BTreeMap<String, Head>,
    made: &mut Made,
) -> Reply<()> {
    // A repository that moved is listed under both names.
    let mut sources = BTreeMap::<&str, (&Repository, HashMap<String, Listed>)>::new();
    for own in listed {
        let Some(repository) = known.get(&own.source.to_lowercase()) else {
            continue;
        };
        let (_, skills) = sources
            .entry(&repository.name)
            .or_insert_with(|| (repository, HashMap::new()));
        let before = skills.get(&own.skill_id);
        if before.is_none_or(|before| before.installs < own.installs) {
            skills.insert(own.skill_id.clone(), own);
        }
    }
    let read = &*heads;
    let work = sources
        .into_values()
        .map(|(repository, skills)| async move {
            let tree = github.tree(repository).await?;
            let files = tree
                .iter()
                .filter(|entry| last(&entry.path) == MANIFEST && entry.size > 0);
            let mut files = files.collect::<Vec<_>>();
            // Those the ranking names come first.
            files.sort_by_key(|entry| !skills.contains_key(last(parent(&entry.path))));
            files.truncate(READ.max(skills.len()));
            let unread = files
                .iter()
                .map(|entry| &entry.sha)
                .filter(|sha| !read.contains_key(*sha));
            let unread = unread
                .collect::<BTreeSet<_>>()
                .into_iter()
                .cloned()
                .collect::<Vec<_>>();
            let texts = github.texts(&repository.name, &unread).await?;
            let texts = texts
                .into_iter()
                .map(|(sha, text)| (sha, head(&text)))
                .collect::<BTreeMap<_, _>>();
            let mut found = Vec::new();
            for (id, own) in skills {
                let named = |entry: &&&Entry| {
                    let head = texts.get(&entry.sha).or_else(|| read.get(&entry.sha));
                    head.is_some_and(|head| head.name == id || head.name == own.name)
                };
                let file = files.iter().find(named);
                let file =
                    file.or_else(|| files.iter().find(|entry| last(parent(&entry.path)) == id));
                let Some(file) = file else { continue };
                let folder = parent(&file.path);
                let Some(content) = under(&tree, folder) else {
                    continue;
                };
                let about = texts.get(&file.sha).or_else(|| read.get(&file.sha));
                let about = about.map(|head| head.about.clone()).unwrap_or_default();
                let item = Item {
                    kind: Kind::Skill,
                    id: format!("{}/{id}", repository.name),
                    name: title(&own.name),
                    category: categorize(&own.name, &about),
                    about,
                    repository: None,
                    publisher: None,
                    icon: None,
                    official: own.is_official,
                    installs: own.installs,
                    weeks: own.weekly_installs,
                    revision: revision(&tree, repository, folder),
                    scripts: programs(&content),
                    server: None,
                };
                found.push((item, content));
            }
            Reply::Ok((repository, texts, found))
        });
    let done = stream::iter(work).buffer_unordered(AT_ONCE);
    let done = done.try_collect::<Vec<_>>().await?;
    for (repository, texts, found) in done {
        heads.extend(texts);
        for (item, content) in found {
            made.files.items.insert(item.id.clone(), content);
            made.items.push((item, Some(repository.name.clone())));
        }
    }
    println!("{} skills can be installed", made.items.len());
    Ok(())
}

pub async fn bundle(
    github: &GitHub,
    known: &BTreeMap<String, Repository>,
    plugins: Vec<Plugin>,
    made: &mut Made,
) -> Reply<()> {
    let mut sources = BTreeMap::<&str, (&Repository, Vec<Plugin>)>::new();
    for own in plugins {
        let Some(repository) = own
            .repository()
            .and_then(|name| known.get(&name.to_lowercase()))
        else {
            continue;
        };
        sources
            .entry(&repository.name)
            .or_insert_with(|| (repository, Vec::new()))
            .1
            .push(own);
    }
    let work = sources
        .into_values()
        .map(|(repository, plugins)| async move {
            let tree = github.tree(repository).await?;
            let found = plugins.into_iter().filter_map(|own| {
                let folder = own.folder();
                let mut content = under_plugin(&tree, &folder)?;
                content.path = folder;
                let publisher = own.author["name"].as_str().map(str::to_owned);
                let item = Item {
                    kind: Kind::Plugin,
                    id: own.name.clone(),
                    name: own.display_name.clone().unwrap_or_else(|| title(&own.name)),
                    category: categorize(&own.name, &own.description),
                    about: shorten(&own.description),
                    repository: None,
                    official: repository.name.eq_ignore_ascii_case(HOME),
                    publisher,
                    icon: None,
                    installs: 0,
                    weeks: Vec::new(),
                    revision: revision(&tree, repository, &content.path),
                    scripts: programs(&content),
                    server: None,
                };
                Some((item, content))
            });
            Reply::Ok((repository, found.collect::<Vec<_>>()))
        });
    let done = stream::iter(work).buffer_unordered(AT_ONCE);
    let done = done.try_collect::<Vec<_>>().await?;
    let mut count = 0;
    for (repository, found) in done {
        for (item, content) in found {
            count += 1;
            made.files
                .items
                .insert(format!("plugin:{}", item.id), content);
            made.items.push((item, Some(repository.name.clone())));
        }
    }
    println!("{count} plugins");
    Ok(())
}

/// The parts of a plugin the app can use. The rest of its repository is not kept.
/// The files of a plugin, or only those with a known role when there are many. Nothing when none of
/// them can be used.
fn under_plugin(tree: &[Entry], folder: &str) -> Option<Folder> {
    const PARTS: [&str; 9] = [
        "skills/",
        "commands/",
        "agents/",
        "hooks/",
        "scripts/",
        "bin/",
        "lib/",
        ".claude-plugin/",
        ".mcp.json",
    ];
    let start = if folder.is_empty() {
        String::new()
    } else {
        format!("{folder}/")
    };
    let own = |parts: &[&str]| {
        let files = tree.iter().filter(|entry| entry.kind == "blob");
        let files = files.filter_map(|entry| {
            let path = entry.path.strip_prefix(&start)?;
            let right = parts.is_empty() || parts.iter().any(|part| path.starts_with(part));
            right.then(|| (path.to_owned(), entry.size))
        });
        let files = files.take(FILES + 1).collect::<Vec<_>>();
        let size = files.iter().map(|(_, size)| *size);
        let size = size.fold(0, u32::saturating_add);
        (files.len() <= FILES && size <= BYTES).then_some(files)
    };
    let files = own(&[]).or_else(|| own(&PARTS))?;
    let used = |path: &str| {
        path == ".mcp.json"
            || (path.starts_with("skills/") && last(path) == MANIFEST)
            || ((path.starts_with("commands/") || path.starts_with("agents/"))
                && path.ends_with(".md"))
    };
    files.iter().any(|(path, _)| used(path)).then(|| Folder {
        path: folder.to_owned(),
        files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skill_is_its_folder() {
        let own = head("---\nname: tidy\ndescription: >\n  Sorts\n  files\n---\nBody");
        assert_eq!((&*own.name, &*own.about), ("tidy", "Sorts files"));
        assert_eq!(head("No front").name, "");
        let entry = |path: &str, kind: &str| Entry {
            path: path.into(),
            kind: kind.into(),
            sha: format!("{path}-0123456789abc"),
            size: 3,
        };
        let tree = [
            entry("a", "tree"),
            entry("a/SKILL.md", "blob"),
            entry("a/run.py", "blob"),
            entry("ab/SKILL.md", "blob"),
        ];
        let found = under(&tree, "a").unwrap();
        assert_eq!(found.files, [("SKILL.md".into(), 3), ("run.py".into(), 3)]);
        assert_eq!(programs(&found), 1);
        assert_eq!(revision(&tree, &Repository::default(), "a"), "a-0123456789");
        assert!(under(&tree, "c").is_none());
    }
}
