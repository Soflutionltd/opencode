//! Claude subscriptions, used through the Claude Code program the user installed and signed in to.
//! ArcCode keeps the conversation and runs the tools; the program talks to Anthropic. Behaves as
//! `packages/core/src/plugin/provider/claude-agent` does.
mod models;
mod process;
mod sessions;
mod sync;

pub use models::Launch;
pub use process::find as program;
pub use sessions::{connected, infer};

use super::{Failure, Host, Shared, generate::Endpoint, unavailable};
use models::Listed;
use serde_json::json;
use sessions::Session;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, Weak, atomic::AtomicBool},
};

pub use arccode_server::claude::ID;
/// The maker, as for the other providers.
pub const NAME: &str = "Anthropic";
/// How the user signs in to it.
pub const LOGIN: &str = "Claude Code";
/// How an account is connected: the program keeps the sign-in itself.
pub const METHOD: &str = "claude-login";

pub struct Claude {
    launch: Launch,
    home: Option<PathBuf>,
    listed: RwLock<Listed>,
    /// Why it cannot answer, as the user is told.
    problem: RwLock<Option<String>>,
    /// Held while the program is asked what it offers.
    checking: tokio::sync::Mutex<()>,
    /// Whether it was asked how much its models read since a conversation used it.
    measured: AtomicBool,
    sessions: Mutex<BTreeMap<String, Arc<Session>>>,
    /// Where the folders are found.
    main: OnceLock<Weak<Host>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Claude {
    pub fn new(launch: Launch, saved: Option<String>) -> Self {
        Self {
            listed: RwLock::new(Listed::open(saved.as_deref())),
            launch,
            home: std::env::home_dir(),
            problem: RwLock::default(),
            checking: tokio::sync::Mutex::default(),
            measured: AtomicBool::default(),
            sessions: Mutex::default(),
            main: OnceLock::new(),
        }
    }

    /// Its models. Those it no longer lists come last: conversations may still use them.
    pub fn models(&self) -> Vec<Arc<Endpoint>> {
        let listed = self.listed.read().unwrap_or_else(PoisonError::into_inner);
        listed.models.clone()
    }

    pub fn problem(&self) -> Option<String> {
        let problem = self.problem.read().unwrap_or_else(PoisonError::into_inner);
        problem.clone()
    }

    fn executable(&self) -> Result<PathBuf, String> {
        let own = self.launch.executable.clone();
        own.or_else(|| process::find(self.home.as_deref(), "claude"))
            .ok_or_else(|| {
                "Claude Code is not installed. Install it, then run `claude auth login`.".into()
            })
    }

    /// The program's folder, when it is not the usual one.
    fn folder(&self) -> Option<&str> {
        self.launch.env.get("CLAUDE_CONFIG_DIR").map(String::as_str)
    }

    fn key(&self, sid: &str) -> String {
        arccode_server::claude::record(sid, self.folder())
    }

    fn report(&self, problem: Option<String>) {
        let mut own = self.problem.write().unwrap_or_else(PoisonError::into_inner);
        if *own != problem {
            *own = problem;
            drop(own);
            self.tell(&["integration.updated"]);
        }
    }

    pub fn attach(&self, main: &Shared) {
        let _ = self.main.set(Arc::downgrade(main));
    }

    /// Tells the clients of every folder.
    fn tell(&self, kinds: &[&'static str]) {
        let Some(main) = self.main.get().and_then(Weak::upgrade) else {
            return;
        };
        let others = main.others();
        for host in others.iter().chain([&main]) {
            for kind in kinds {
                host.feed.send(kind, &json!({}));
            }
        }
    }
}

/// Reads something this provider keeps between starts.
async fn kept(host: &Shared, key: String) -> Result<Option<String>, Failure> {
    let read = host.persist(move |db| db.setting(&key).map_err(|_| unavailable()));
    read.await
}

async fn keep(host: &Shared, key: String, value: String) -> Result<(), Failure> {
    let write = host.persist(move |db| db.set_setting(&key, &value).map_err(|_| unavailable()));
    write.await
}
