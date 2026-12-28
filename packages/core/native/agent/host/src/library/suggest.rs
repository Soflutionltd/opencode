//! What suits a project, found from its own files. Nothing about them leaves this computer.
use super::{Shelf, growth, installed::State, matching};
use arccode_library::{Category, Item, Kind};
use serde_json::{Value, json};
use std::{fs, path::Path};

/// Shown first among the servers, by their identifiers in the catalog.
pub const SERVICES: [&str; 12] = [
    "github",
    "notion",
    "supabase",
    "linear",
    "canva",
    "sentry",
    "stripe",
    "cloudflare-workers",
    "vercel",
    "playwright",
    "context7",
    "atlassian",
];
/// Shown together at the top of the store, one group a week.
const GROUPS: [(&str, [&str; 4]); 5] = [
    (
        "shop",
        ["stripe", "supabase", "cloudflare-workers", "paypal"],
    ),
    ("team", ["notion", "linear", "atlassian", "airtable"]),
    (
        "repair",
        ["sentry", "github", "playwright", "chrome-devtools"],
    ),
    ("design", ["canva", "miro", "webflow", "gamma"]),
    ("search", ["exa", "firecrawl", "context7", "deepwiki"]),
];
const WEEK: u64 = 7 * 24 * 60 * 60;
const MOST: usize = 6;
const MANIFEST: u64 = 512 * 1024;
/// Folders of a project looked into besides its top.
const FOLDERS: usize = 40;

/// What a project is made with: how it is called, the word looked for, and the files or the
/// dependencies that say so. The more telling come first.
const TOPICS: [(&str, &str, &[&str]); 28] = [
    ("Svelte", "svelte", &["svelte.config.js", "\"svelte\""]),
    (
        "Next.js",
        "next",
        &[
            "next.config.js",
            "next.config.ts",
            "next.config.mjs",
            "\"next\"",
        ],
    ),
    ("Flutter", "flutter", &["flutter:"]),
    ("SwiftUI", "swiftui", &["*.xcodeproj", "Package.swift"]),
    ("Expo", "expo", &["\"expo\""]),
    ("React Native", "react native", &["\"react-native\""]),
    ("Vue", "vue", &["\"vue\""]),
    ("Angular", "angular", &["angular.json"]),
    ("React", "react", &["\"react\""]),
    ("Rust", "rust", &["Cargo.toml"]),
    ("Go", "golang", &["go.mod"]),
    ("Django", "django", &["manage.py", "django"]),
    ("FastAPI", "fastapi", &["fastapi"]),
    ("Python", "python", &["pyproject.toml", "requirements.txt"]),
    ("Laravel", "laravel", &["artisan"]),
    ("Rails", "rails", &["config.ru"]),
    ("Supabase", "supabase", &["supabase", "@supabase/"]),
    (
        "Cloudflare",
        "cloudflare",
        &["wrangler.toml", "wrangler.json", "wrangler.jsonc"],
    ),
    ("Vercel", "vercel", &["vercel.json"]),
    ("Stripe", "stripe", &["\"stripe\"", "stripe"]),
    ("Prisma", "prisma", &["prisma"]),
    ("Better Auth", "better auth", &["\"better-auth\""]),
    (
        "Tailwind CSS",
        "tailwind",
        &[
            "tailwind.config.js",
            "tailwind.config.ts",
            "\"tailwindcss\"",
        ],
    ),
    (
        "Playwright",
        "playwright",
        &["playwright.config.ts", "\"@playwright/test\""],
    ),
    ("Remotion", "remotion", &["\"remotion\""]),
    ("Terraform", "terraform", &["*.tf"]),
    (
        "Docker",
        "docker",
        &["Dockerfile", "docker-compose.yml", "compose.yaml"],
    ),
    ("TypeScript", "typescript", &["tsconfig.json"]),
];
const MANIFESTS: [&str; 6] = [
    "package.json",
    "pubspec.yaml",
    "requirements.txt",
    "pyproject.toml",
    "Gemfile",
    "composer.json",
];

/// What a folder is made with, from its top and the folders just below.
pub fn topics(folder: &Path) -> Vec<&'static str> {
    let (mut names, mut texts) = (Vec::new(), String::new());
    let mut look = |folder: &Path| {
        let mut below = Vec::new();
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let kind = entry.file_type();
            if kind.is_ok_and(|kind| kind.is_dir())
                && !name.starts_with('.')
                && !matches!(
                    &*name,
                    "node_modules" | "target" | "build" | "dist" | "vendor"
                )
            {
                below.push(entry.path());
            }
            let small = || entry.metadata().is_ok_and(|info| info.len() <= MANIFEST);
            if MANIFESTS.contains(&&*name) && small() {
                texts += &fs::read_to_string(entry.path()).unwrap_or_default();
                texts.push('\n');
            }
            names.push(name);
        }
        below.sort();
        below
    };
    let below = look(folder);
    let mut deeper = Vec::new();
    for own in below.iter().take(FOLDERS) {
        deeper.extend(look(own));
    }
    // Where projects of several parts keep them.
    let parts = |own: &&std::path::PathBuf| {
        let parent = own.parent().and_then(Path::file_name);
        parent.is_some_and(|own| own == "packages" || own == "apps")
    };
    for own in deeper.iter().filter(parts).take(FOLDERS) {
        look(own);
    }
    let texts = texts.to_lowercase();
    let found = TOPICS.iter().filter(|(.., hints)| {
        hints.iter().any(|hint| match hint.strip_prefix('*') {
            Some(end) => names.iter().any(|name| name.ends_with(end)),
            None => names.iter().any(|name| name == hint) || texts.contains(hint),
        })
    });
    found.map(|(label, ..)| *label).collect()
}

/// The best answer to each topic: a skill, then a server when one bears its name.
pub fn picks<'a>(
    shelf: &'a Shelf,
    topics: &[&'static str],
    state: &State,
) -> Vec<(&'a Item, &'static str)> {
    let mut found = Vec::<(&Item, &str)>::new();
    let known = |label: &str| TOPICS.iter().find(|own| own.0 == label);
    for kind in [Kind::Skill, Kind::Mcp] {
        for (label, word, _) in topics.iter().filter_map(|label| known(label)) {
            let words = word.split(' ').map(str::to_owned).collect::<Vec<_>>();
            let items = shelf.catalog.items.iter().filter(|item| {
                let taken = || found.iter().any(|(own, _)| own.id == item.id);
                item.kind == kind && !taken() && state.scope(item).is_none()
            });
            let items = items.filter_map(|item| {
                // Its name must say so: a description mentions many things.
                let score = matching(item, None, &words).filter(|score| *score >= 4)?;
                let fits = kind == Kind::Skill || score >= 5;
                let popular = u64::from(item.installs) + u64::from(shelf.stars(item));
                fits.then_some((item, (item.official, popular, growth(item) > 0.0)))
            });
            if let Some((item, _)) = items.max_by_key(|(_, order)| *order) {
                found.push((item, label));
            }
        }
    }
    // Skills and servers in turn.
    let (skills, servers) = found
        .into_iter()
        .partition::<Vec<_>, _>(|(item, _)| item.kind == Kind::Skill);
    let servers = servers.into_iter().take(MOST / 3).collect::<Vec<_>>();
    let skills = skills.into_iter().take(MOST - servers.len());
    skills.chain(servers).collect()
}

/// The group of the week a catalog was made in, with those of it the catalog has.
pub fn featured(shelf: &Shelf, made: u64) -> (&'static str, Vec<&Item>) {
    let (theme, names) = GROUPS[(made / WEEK) as usize % GROUPS.len()];
    let items = names.iter().filter_map(|name| shelf.find(Kind::Mcp, name));
    (theme, items.collect())
}

/// What the store has of each category, with the pictures of its best known.
pub fn folders(shelf: &Shelf) -> Vec<Value> {
    let all = [
        Category::Development,
        Category::Design,
        Category::Data,
        Category::Cloud,
        Category::Testing,
        Category::Security,
        Category::Writing,
    ];
    let folder = |category: Category| {
        let items = shelf.catalog.items.iter();
        let items = items.filter(|item| item.category == category);
        let mut best = items
            .clone()
            .filter(|item| item.official && item.icon.is_some());
        let mut icons = Vec::new();
        while let Some(item) = best.next().filter(|_| icons.len() < 3) {
            if !icons.contains(&&item.icon) {
                icons.push(&item.icon);
            }
        }
        json!({"id":category,"count":items.count(),"icons":icons})
    };
    all.into_iter().map(folder).collect()
}

#[cfg(test)]
mod tests {
    use super::topics;
    use std::fs;

    #[test]
    fn a_project_is_known_by_its_files() {
        let folder = tempfile::tempdir().unwrap();
        let own = folder.path();
        assert!(topics(own).is_empty());
        fs::write(own.join("Cargo.toml"), "").unwrap();
        fs::create_dir_all(own.join("packages/web")).unwrap();
        fs::create_dir_all(own.join("node_modules/vue")).unwrap();
        fs::write(own.join("node_modules/package.json"), "\"vue\"").unwrap();
        let web = own.join("packages/web/package.json");
        fs::write(web, r#"{"dependencies":{"svelte":"5"}}"#).unwrap();
        assert_eq!(topics(own), ["Svelte", "Rust"]);
    }
}
