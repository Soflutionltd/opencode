//! The folders the user's own extensions are kept in. Each goes to one by what it is about, until the
//! user moves it. Only moves and the folders the user made are written.
use super::super::{Failure, Reply, Shared, invalid, unavailable};
use super::{refused, store};
use arccode_library::Kind;
use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

const FILE: &str = "folders.json";
const MOST: usize = 64;
const NAME: usize = 40;
/// Changes wait for each other.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The folders there always are, with words of what goes in each. The first found decides, so the more
/// telling come first.
const THEMES: [(&str, &[&str]); 11] = [
    (
        "sales",
        &[
            "stripe",
            "shopify",
            "paypal",
            "revenuecat",
            "square",
            "hubspot",
            "salesforce",
            "attio",
            "ads",
            "sales",
            "crm",
            "invoice",
            "invoices",
            "billing",
            "payment",
            "payments",
            "marketing",
            "commerce",
            "facture",
            "factures",
            "facturation",
            "vente",
            "ventes",
            "publicité",
            "seo",
        ],
    ),
    (
        "team",
        &[
            "slack",
            "discord",
            "notion",
            "linear",
            "asana",
            "jira",
            "atlassian",
            "monday",
            "todoist",
            "trello",
            "gmail",
            "outlook",
            "mail",
            "email",
            "calendar",
            "calendly",
            "zoom",
            "teams",
            "ms365",
            "intercom",
            "mails",
            "agenda",
            "support",
            "meeting",
            "meetings",
        ],
    ),
    (
        "design",
        &[
            "design",
            "figma",
            "canva",
            "miro",
            "ui",
            "ux",
            "frontend",
            "css",
            "typography",
            "animation",
            "animations",
            "motion",
            "video",
            "vidéo",
            "image",
            "images",
            "icon",
            "icons",
            "icônes",
            "brand",
            "slides",
            "visual",
            "maquette",
            "maquettes",
            "screenshots",
            "gsap",
            "interface",
            "interfaces",
            "layout",
        ],
    ),
    (
        "security",
        &[
            "security",
            "secure",
            "sécurité",
            "auth",
            "password",
            "passwords",
            "secrets",
            "vault",
            "legal",
            "compliance",
            "pentest",
            "privacy",
            "vulnerability",
            "coffre",
            "juridique",
        ],
    ),
    (
        "data",
        &[
            "sql",
            "database",
            "databases",
            "postgres",
            "postgresql",
            "supabase",
            "mongodb",
            "redis",
            "neon",
            "airtable",
            "bigquery",
            "analytics",
            "warehouse",
            "spreadsheet",
            "xlsx",
            "data",
            "données",
            "statistics",
        ],
    ),
    (
        "cloud",
        &[
            "cloud",
            "cloudflare",
            "vercel",
            "netlify",
            "railway",
            "aws",
            "azure",
            "gcp",
            "deploy",
            "deployment",
            "déploiement",
            "kubernetes",
            "docker",
            "terraform",
            "hosting",
            "dns",
        ],
    ),
    (
        "testing",
        &[
            "test",
            "tests",
            "testing",
            "tdd",
            "debug",
            "debugging",
            "qa",
            "e2e",
            "lint",
            "review",
            "sentry",
            "bug",
            "bugs",
            "accessibility",
        ],
    ),
    (
        "automation",
        &[
            "browser",
            "browse",
            "navigateur",
            "playwright",
            "puppeteer",
            "chrome",
            "scrape",
            "crawl",
            "firecrawl",
            "exa",
            "automation",
            "automate",
            "workflow",
            "shell",
            "simulator",
            "domotique",
        ],
    ),
    (
        "ai",
        &[
            "memory",
            "mémoire",
            "agent",
            "agents",
            "prompt",
            "prompts",
            "llm",
            "ai",
            "ia",
            "openai",
            "anthropic",
            "gemini",
            "huggingface",
            "elevenlabs",
            "models",
            "mcp",
        ],
    ),
    (
        "writing",
        &[
            "writing",
            "copywriting",
            "content",
            "docs",
            "documentation",
            "pdf",
            "docx",
            "pptx",
            "article",
            "blog",
            "research",
            "notes",
            "translate",
            "traduction",
            "rédaction",
        ],
    ),
    ("development", &[]),
];

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Folders {
    made: Vec<Made>,
    /// Where the user put what, as `mcp/github`.
    places: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Made {
    id: String,
    name: String,
}

fn place(kind: Kind, key: &str) -> String {
    let kind = match kind {
        Kind::Skill => "skill",
        Kind::Mcp => "mcp",
        Kind::Plugin => "plugin",
    };
    format!("{kind}/{key}")
}

/// The folder that suits what is said of it. The name says more than the rest.
fn suits(texts: &[&str]) -> Option<&'static str> {
    texts.iter().find_map(|text| {
        let text = text.to_lowercase();
        let words = text.split(|own: char| !own.is_alphanumeric());
        let words = words.collect::<Vec<_>>();
        let count = |own: &[&str]| words.iter().filter(|word| own.contains(word)).count();
        let best = THEMES.iter().rev().max_by_key(|(_, own)| count(own))?;
        (count(best.1) > 0).then_some(best.0)
    })
}

impl Folders {
    pub fn read(home: &Path) -> Self {
        let text = fs::read(home.join(FILE)).unwrap_or_default();
        serde_json::from_slice(&text).unwrap_or_default()
    }

    /// The folder of a row: where the user put it, or the one that suits it.
    pub fn of(&self, kind: Kind, row: &Value) -> &str {
        let text = |at: &str| row.pointer(at).and_then(Value::as_str).unwrap_or_default();
        let known = self.places.get(&place(kind, text("/key")));
        if let Some(id) = known.filter(|id| self.has(id)) {
            return id;
        }
        let names = [text("/key"), text("/name"), text("/item/name")];
        let found = suits(&names).or_else(|| suits(&[text("/description"), text("/item/about")]));
        found.unwrap_or("development")
    }

    pub fn show(&self) -> Value {
        json!(self.made)
    }

    fn has(&self, id: &str) -> bool {
        self.made.iter().any(|own| own.id == id) || THEMES.iter().any(|(own, _)| *own == id)
    }

    fn apply(&mut self, change: Change) -> Result<Value, Failure> {
        let wrong = || {
            refused(
                StatusCode::BAD_REQUEST,
                "folderName",
                "Another folder has this name, or it is too long",
            )
        };
        match change {
            Change::Make { name } => {
                let name = self.named(&name, None).ok_or_else(wrong)?;
                if self.made.len() >= MOST {
                    return Err(wrong());
                }
                let mut bytes = [0; 6];
                getrandom::fill(&mut bytes).map_err(|_| unavailable())?;
                let id = bytes.iter().map(|own| format!("{own:02x}"));
                let id = format!("own-{}", id.collect::<String>());
                self.made.push(Made {
                    id: id.clone(),
                    name,
                });
                Ok(json!({"id":id}))
            }
            Change::Rename { id, name } => {
                let name = self.named(&name, Some(&id)).ok_or_else(wrong)?;
                let own = self.made.iter_mut().find(|own| own.id == id);
                own.ok_or_else(invalid)?.name = name;
                Ok(json!({"id":id}))
            }
            Change::Remove { id } => {
                self.made.retain(|own| own.id != id);
                self.places.retain(|_, own| *own != id);
                Ok(json!({"id":id}))
            }
            Change::Move { of, key, to } => {
                let place = place(of, &key);
                match to {
                    Some(id) if self.has(&id) => self.places.insert(place, id),
                    Some(_) => return Err(invalid()),
                    None => self.places.remove(&place),
                };
                Ok(json!({}))
            }
        }
    }

    /// A name no other folder has.
    fn named(&self, name: &str, but: Option<&str>) -> Option<String> {
        let name = name.trim();
        let fits = (1..=NAME).contains(&name.chars().count()) && !name.contains(char::is_control);
        let mut others = self.made.iter().filter(|own| Some(&*own.id) != but);
        let taken = others.any(|own| own.name.to_lowercase() == name.to_lowercase());
        (fits && !taken).then(|| name.to_owned())
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub enum Change {
    Make {
        name: String,
    },
    Rename {
        id: String,
        name: String,
    },
    /// What was in it goes back to the folder that suits it.
    Remove {
        id: String,
    },
    Move {
        of: Kind,
        key: String,
        to: Option<String>,
    },
}

pub async fn change(State(host): State<Shared>, Json(change): Json<Change>) -> Reply {
    let _turn = TURN.lock().await;
    let home = host.library.folder.clone();
    let work = move || {
        let mut folders = Folders::read(&home);
        let answer = folders.apply(change)?;
        let text = serde_json::to_vec_pretty(&folders).map_err(|_| unavailable())?;
        store(&home.join(FILE), &text).map_err(|_| unavailable())?;
        Ok(answer)
    };
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|_| unavailable())?.map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_suits_its_name_first_and_the_user_decides() {
        let mut folders = Folders::default();
        let row = json!({"key":"stripe","description":"Reads the database"});
        assert_eq!(folders.of(Kind::Mcp, &row), "sales");
        let plain = json!({"key":"thing","description":"Runs SQL queries"});
        assert_eq!(folders.of(Kind::Mcp, &plain), "data");
        assert_eq!(
            folders.of(Kind::Mcp, &json!({"key":"thing"})),
            "development"
        );

        let make = |name: &str| Change::Make { name: name.into() };
        let made = folders.apply(make(" Clients ")).ok().unwrap();
        let id = made["id"].as_str().unwrap().to_owned();
        assert!(folders.apply(make("clients")).is_err() && folders.apply(make(" ")).is_err());
        let to = |to: Option<&str>| Change::Move {
            of: Kind::Mcp,
            key: "stripe".into(),
            to: to.map(str::to_owned),
        };
        assert!(folders.apply(to(Some("none"))).is_err());
        folders.apply(to(Some(&id))).ok().unwrap();
        assert_eq!(folders.of(Kind::Mcp, &row), id);
        assert_eq!(folders.of(Kind::Skill, &row), "sales");
        folders.apply(Change::Remove { id }).ok().unwrap();
        assert_eq!(folders.of(Kind::Mcp, &row), "sales");
    }
}
