//! Makes the catalog: `arccode-library <folder>`, with `GITHUB_TOKEN`. What it read before is kept in
//! `state.json`, so that a day costs little.
#![forbid(unsafe_code)]
mod github;
mod servers;
mod skills;

use arccode_library::{Catalog, Category, Files, Item, Repository, VERSION};
use reqwest::Client;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub type Fault = Box<dyn std::error::Error + Send + Sync>;
pub type Reply<T> = Result<T, Fault>;

/// What is said of an item in a list.
const ABOUT: usize = 240;
/// Fewer mean that a source changed. The last catalog stays.
const LEAST: usize = 1_000;

#[derive(Serialize, Deserialize, Default)]
pub struct State {
    /// The name and the description of each `SKILL.md`, by its content.
    skills: BTreeMap<String, skills::Head>,
    registry: servers::Registry,
}

/// Everything found, before what is not needed goes.
#[derive(Default)]
pub struct Made {
    items: Vec<(Item, Option<String>)>,
    files: Files,
}

/// The JSON at an address, asked again when the source is slow or the answer is cut.
pub async fn fetch<T: DeserializeOwned>(web: &Client, address: &str) -> Reply<T> {
    let mut pause = Duration::from_secs(3);
    for _ in 0..4 {
        let reply = web.get(address).send().await;
        if let Ok(reply) = reply.and_then(reqwest::Response::error_for_status)
            && let Ok(found) = reply.json().await
        {
            return Ok(found);
        }
        tokio::time::sleep(pause).await;
        pause *= 3;
    }
    Ok(web
        .get(address)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

pub fn shorten(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= ABOUT {
        return text;
    }
    let cut = text.chars().take(ABOUT - 1).collect::<String>();
    format!("{}…", cut.trim_end())
}

/// `frontend-design` as `Frontend Design`.
pub fn title(name: &str) -> String {
    const KEPT: [&str; 34] = [
        "MCP",
        "CLI",
        "UI",
        "UX",
        "TDD",
        "API",
        "SEO",
        "AI",
        "SDK",
        "AWS",
        "PDF",
        "PPTX",
        "DOCX",
        "XLSX",
        "GSAP",
        "LSP",
        "SQL",
        "CSS",
        "QA",
        "PR",
        "HTML",
        "GitHub",
        "GitLab",
        "TypeScript",
        "JavaScript",
        "HyperFrames",
        "SwiftUI",
        "iOS",
        "DevTools",
        "OpenAI",
        "GraphQL",
        "YouTube",
        "LLM",
        "PostgreSQL",
    ];
    let words = name
        .split(['-', '_', ':', ' '])
        .filter(|word| !word.is_empty());
    let words = words.map(|word| {
        if let Some(kept) = KEPT.iter().find(|kept| kept.eq_ignore_ascii_case(word)) {
            return (*kept).to_owned();
        }
        let mut letters = word.chars();
        let first = letters.next().map(|first| first.to_uppercase().to_string());
        first.unwrap_or_default() + letters.as_str()
    });
    words.collect::<Vec<_>>().join(" ")
}

pub fn categorize(name: &str, about: &str) -> Category {
    const WORDS: [(Category, &[&str]); 6] = [
        (
            Category::Security,
            &[
                "security",
                "secure",
                "vulnerability",
                "vulnerabilities",
                "auth",
                "authentication",
                "pentest",
                "owasp",
                "secrets",
            ],
        ),
        (
            Category::Testing,
            &[
                "test",
                "tests",
                "testing",
                "tdd",
                "debug",
                "debugging",
                "bug",
                "bugs",
                "review",
                "qa",
                "e2e",
                "lint",
            ],
        ),
        (
            Category::Design,
            &[
                "design",
                "ui",
                "ux",
                "frontend",
                "css",
                "visual",
                "brand",
                "animation",
                "animations",
                "motion",
                "video",
                "figma",
                "image",
                "images",
                "typography",
                "diagram",
                "slides",
            ],
        ),
        (
            Category::Data,
            &[
                "sql",
                "data",
                "database",
                "postgres",
                "postgresql",
                "supabase",
                "analytics",
                "warehouse",
                "spreadsheet",
                "xlsx",
                "mongodb",
                "redis",
                "bigquery",
            ],
        ),
        (
            Category::Cloud,
            &[
                "cloud",
                "azure",
                "aws",
                "deploy",
                "deployment",
                "kubernetes",
                "docker",
                "vercel",
                "cloudflare",
                "terraform",
                "monitoring",
                "observability",
            ],
        ),
        (
            Category::Writing,
            &[
                "marketing",
                "sales",
                "seo",
                "copywriting",
                "writing",
                "content",
                "docs",
                "documentation",
                "pdf",
                "docx",
                "email",
                "research",
                "notes",
                "article",
                "blog",
            ],
        ),
    ];
    let split = |text: &str| {
        let text = text.to_lowercase();
        let words = text.split(|own: char| !own.is_alphanumeric());
        words.map(str::to_owned).collect::<Vec<_>>()
    };
    let (name, about) = (split(name), split(about));
    // The name says more than the description.
    for text in [&name, &about] {
        let score = |words: &[&str]| text.iter().filter(|word| words.contains(&&***word)).count();
        let best = WORDS.iter().map(|(own, words)| (score(words), own));
        let best = best.rev().max_by_key(|(score, _)| *score);
        if let Some((1.., own)) = best {
            return *own;
        }
    }
    Category::Development
}

fn store(folder: &Path, name: &str, content: &[u8]) -> io::Result<()> {
    let pending = folder.join(format!("{name}.part"));
    fs::write(&pending, content)?;
    fs::rename(pending, folder.join(name))
}

async fn make(folder: &Path) -> Reply<()> {
    let token = env::var("GITHUB_TOKEN").map_err(|_| "GITHUB_TOKEN is missing")?;
    fs::create_dir_all(folder)?;
    let kept = folder.join("state.json");
    let mut state = match fs::read(&kept) {
        Ok(text) => serde_json::from_slice(&text)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => State::default(),
        Err(error) => return Err(error.into()),
    };
    let web = Client::builder()
        .user_agent("arccode-library")
        .timeout(Duration::from_secs(45))
        .build()?;
    let github = github::GitHub::new(web.clone(), token);

    let listed = skills::listed(&web).await?;
    let plugins = skills::plugins(&web).await?;
    servers::refresh(&web, &mut state.registry).await?;
    let save = |state: &State| Reply::Ok(store(folder, "state.json", &serde_json::to_vec(state)?)?);
    save(&state)?;

    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let own = servers::repositories(&github, &mut state.registry, now / 86_400).await?;
    save(&state)?;
    let wanted = listed.iter().map(|own| own.source.clone());
    let wanted = wanted.chain(plugins.iter().filter_map(skills::Plugin::repository));
    let wanted = wanted.chain(own);
    let wanted = wanted
        .map(|name| name.to_lowercase())
        .collect::<BTreeSet<_>>();
    println!("{} repositories", wanted.len());
    let known = github.repositories(wanted).await?;

    let mut made = Made::default();
    skills::gather(&github, &known, listed, &mut state.skills, &mut made).await?;
    save(&state)?;
    skills::bundle(&github, &known, plugins, &mut made).await?;
    servers::gather(&web, &known, &state.registry, &mut made).await?;

    let mut places = BTreeMap::new();
    let mut repositories = Vec::<Repository>::new();
    let mut items = Vec::new();
    for (mut item, source) in made.items {
        if let Some(found) = source.and_then(|name| known.get(&name.to_lowercase())) {
            let place = places.entry(found.name.clone()).or_insert_with(|| {
                repositories.push(found.clone());
                repositories.len() - 1
            });
            item.repository = Some(*place);
        }
        items.push(item);
    }
    if items.len() < LEAST {
        return Err(format!("only {} items were found", items.len()).into());
    }
    let catalog = Catalog {
        version: VERSION,
        made: now,
        repositories,
        items,
    };
    let files = Files {
        version: VERSION,
        made: now,
        ..made.files
    };
    let pack = |text: Vec<u8>| zstd::encode_all(&*text, 19);
    let first = pack(serde_json::to_vec(&catalog)?)?;
    let second = pack(serde_json::to_vec(&files)?)?;
    println!(
        "{} items, {} repositories, {} KB and {} KB",
        catalog.items.len(),
        catalog.repositories.len(),
        first.len() / 1024,
        second.len() / 1024
    );
    // The app reads the files after the catalog, so they are there first.
    store(folder, "files.json.zst", &second)?;
    store(folder, "catalog.json.zst", &first)?;
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Reply<()> {
    let folder = env::args_os()
        .nth(1)
        .ok_or("usage: arccode-library <folder>")?;
    make(Path::new(&folder)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_categories_are_readable() {
        assert_eq!(title("frontend-design"), "Frontend Design");
        assert_eq!(title("mcp_builder"), "MCP Builder");
        assert_eq!(categorize("tdd", "Red, green"), Category::Testing);
        assert_eq!(
            categorize("grill-me", "Sharpen a plan"),
            Category::Development
        );
        assert_eq!(categorize("polish", "Better UI and UX"), Category::Design);
        assert_eq!(shorten(" a\n  b "), "a b");
        assert_eq!(shorten(&"é".repeat(400)).chars().count(), ABOUT);
    }
}
