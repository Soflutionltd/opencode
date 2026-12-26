//! What the configuration adds to what the model is told: files, patterns and addresses.
use super::scan;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::OnceCell;

#[derive(Default)]
pub struct Instructions {
    /// The user's configuration folder.
    pub directory: Option<PathBuf>,
    sources: Vec<String>,
    /// ArcCode's own folders, for everything and for this project.
    control: Option<[PathBuf; 2]>,
    remote: OnceCell<Vec<(String, String)>>,
}

pub enum Source {
    /// Files, in the order they are told.
    Files(Vec<PathBuf>),
    Text {
        address: String,
        content: String,
    },
}

fn remote(source: &str) -> bool {
    source.starts_with("https://") || source.starts_with("http://")
}

impl Instructions {
    /// What is larger is not guidance.
    pub const LIMIT: usize = 512 * 1024;

    pub fn new(
        directory: Option<PathBuf>,
        sources: Vec<String>,
        control: Option<[PathBuf; 2]>,
    ) -> Self {
        Self {
            directory,
            sources,
            control,
            remote: OnceCell::new(),
        }
    }

    /// Fetches the addresses, once. One that does not answer is left out until the next start.
    pub async fn fetch(&self) {
        let addresses = self.sources.iter().filter(|source| remote(source));
        let work = || async {
            let http = reqwest::Client::builder().timeout(Duration::from_secs(5));
            let Ok(http) = http.build() else {
                return vec![];
            };
            let fetched = addresses.map(|address| {
                let http = http.clone();
                async move { Some((address.clone(), text(&http, address).await?)) }
            });
            let fetched = futures_util::future::join_all(fetched).await;
            fetched.into_iter().flatten().collect()
        };
        self.remote.get_or_init(work).await;
    }

    /// Where the instructions are now, for a project in `start` whose repository is `top`.
    pub fn locate(&self, start: &Path, top: &Path, home: Option<&Path>) -> Vec<Source> {
        let mut found = Vec::new();
        for source in &self.sources {
            if remote(source) {
                let fetched = self.remote.get().into_iter().flatten();
                let own = fetched.filter(|(address, _)| address == source);
                found.extend(own.map(|(address, content)| Source::Text {
                    address: address.clone(),
                    content: content.clone(),
                }));
                continue;
            }
            let expanded = match (source.strip_prefix("~/"), home) {
                (Some(rest), Some(home)) => home.join(rest),
                _ => PathBuf::from(source),
            };
            let pattern = expanded.to_string_lossy();
            if expanded.is_absolute() {
                found.push(Source::Files(scan::files(Path::new("/"), &pattern)));
                continue;
            }
            // The closest folder first, up to the top of the project.
            let folders = start.ancestors().take_while(|path| path.starts_with(top));
            let mut files = folders
                .flat_map(|folder| scan::files(folder, &pattern))
                .collect::<Vec<_>>();
            files.sort();
            found.push(Source::Files(files));
        }
        let folders = self
            .control
            .iter()
            .flatten()
            .filter(|folder| written(folder));
        found.extend(folders.map(|folder| Source::Files(vec![folder.join("instructions.md")])));
        found
    }
}

/// Whether the user wrote instructions or preferences in ArcCode's settings.
fn written(folder: &Path) -> bool {
    let text = fs::read_to_string(folder.join("settings.json")).unwrap_or_default();
    let settings = serde_json::from_str::<Value>(&text).unwrap_or_default();
    ["instructions", "preferences"]
        .iter()
        .any(|name| settings[name].as_str().is_some_and(|text| !text.is_empty()))
}

async fn text(http: &reqwest::Client, address: &str) -> Option<String> {
    let reply = http.get(address).send().await.ok();
    let mut reply = reply.and_then(|reply| reply.error_for_status().ok());
    let mut bytes = Vec::new();
    while let Some(open) = &mut reply {
        match open.chunk().await {
            Ok(Some(chunk)) if bytes.len() + chunk.len() <= Instructions::LIMIT => {
                bytes.extend(chunk)
            }
            Ok(None) => return Some(String::from_utf8_lossy(&bytes).into_owned()),
            _ => break,
        }
    }
    // An address can hold a password, so only its host is named.
    let host = reqwest::Url::parse(address).ok();
    let host = host.as_ref().and_then(|url| url.host_str()).unwrap_or("?");
    eprintln!("ArcCode configuration: cannot fetch the instructions of {host}");
    None
}
