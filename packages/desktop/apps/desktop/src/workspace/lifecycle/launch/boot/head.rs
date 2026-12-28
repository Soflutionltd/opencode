//! Asks for the last conversation before the window is there.
use super::*;

/// What the head start finds, as it finds it.
pub(super) struct Head {
    /// The registered service (endpoint + credentials) once it took a connection: none when no
    /// service is registered, it failed the bundled-version check, or nothing accepts there.
    pub(super) reach: Receiver<Option<Server>>,
    /// Its first reads, when it took the connection.
    pub(super) first: Receiver<Result<First, String>>,
}

pub(super) static HEAD: std::sync::Mutex<Option<Head>> = std::sync::Mutex::new(None);

/// From the top of `main`, for a window that will find its server through `service.json`: the
/// registered service is asked for the first reads now, on a thread, while the app's state
/// loads, its plugins start and its window is made (about 19 ms of a warm launch). The launch's
/// first probe takes the answers up (`spawn_probe_waking`); nothing here needs the app's state.
/// The service's answers to them are the proof that it is OpenCode's: `/api/info` isn't asked
/// first, which was a round trip of its own.
pub fn head_start() {
    // As `App::load` decides a live window, and `spawn_probe_waking` that it discovers its server.
    if crate::view::arc::enabled()
        || crate::servers::has_explicit_server()
        || crate::servers::local_server_disabled()
        || crate::arg("--fixture").is_some()
        || crate::demo::requested()
    {
        return;
    }
    let (reached, reach) = std::sync::mpsc::channel();
    let (read, first) = std::sync::mpsc::channel();
    let work = move || {
        procwatch::alloc::tag_thread("desktop.server_sse");
        let default = Server::new(&opencode_kit::client::default_server());
        let candidate = opencode_kit::local_service::registered(&default)
            .filter(|c| !crate::servers::sidecar::managed() || crate::servers::sidecar::head_start_matches(c))
            .filter(Server::reachable);
        reached.send(candidate.clone()).ok();
        let Some(candidate) = candidate else { return };
        REACHED.store(true, Ordering::Relaxed);
        rune::marks::mark("reads.head.asked");
        read.send(opencode_kit::async_task::block_on_fast(First::fetch_with_tier1(&candidate, false))).ok();
        rune::marks::mark("reads.head.in");
    };
    if std::thread::Builder::new().name("opencode-first-head".into()).spawn(work).is_ok() {
        *HEAD.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Head { reach, first });
    }
}
