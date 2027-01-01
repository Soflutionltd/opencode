//! The names and the pictures of the MCP servers, for the conversations that use them.
use super::*;
use base64::{Engine, prelude::BASE64_STANDARD};
use opencode_kernel::{KernelBuilder, Slot};
use session_view::turns::servers::{Shown, set};
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(15);
/// Drawn at 14 pt, up to three pixels a point.
const SIDE: u32 = 42;

static STATE: Slot<State> = Slot::new();

struct State {
    /// Whether the service may know more.
    stale: bool,
    reading: bool,
}

impl Default for State {
    fn default() -> Self {
        Self { stale: true, reading: false }
    }
}

#[derive(serde::Deserialize)]
struct Look {
    key: Box<str>,
    title: std::sync::Arc<str>,
    icon: Option<String>,
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&STATE);
    b.schedule(crate::tick::stage::REACT_SHELL, "arc.servers", |s, _, _| read(s));
}

pub(crate) fn refresh(s: &mut App) {
    connections::refresh(s);
    if !s.kernel.slots.untracked(&STATE).stale {
        s.kernel.slots.get_mut(&STATE).stale = true;
    }
}

/// A picture the service gives, `side` pixels wide.
pub(super) fn picture(address: &str, side: u32) -> Option<[rune::Pixels; 2]> {
    let (_, own) = address.split_once(";base64,")?;
    let drawn = project_icon::small(&BASE64_STANDARD.decode(own).ok()?, side)?;
    Some(drawn.map(|own| {
        let pixels = rune::Pixels::new();
        pixels.set(side, side, own);
        pixels
    }))
}

fn read(s: &mut App) -> bool {
    let state = s.kernel.slots.untracked(&STATE);
    if !state.stale || state.reading || !todo::offered(s) {
        return false;
    }
    let state = s.kernel.slots.get_mut(&STATE);
    (state.stale, state.reading) = (false, true);
    s.job_async(move |server| async move {
        let reply = server.get_within("/api/experimental/mcp-looks", PATIENCE).await;
        // Without an answer, what was known stays until the service comes back.
        let looks = reply.ok().and_then(|own| serde_json::from_value::<Vec<Look>>(own["data"].clone()).ok());
        let shown = looks.map(|looks| {
            let shown = looks.into_iter().map(|own| Shown { icon: own.icon.as_deref().and_then(|own| picture(own, SIDE)), key: own.key, title: own.title });
            shown.collect::<Vec<_>>()
        });
        Box::new(move |s: &mut App, tx: &mut Tx| {
            s.kernel.slots.get_mut(&STATE).reading = false;
            if let Some(shown) = shown {
                set(shown);
                tx.instant();
            }
        }) as crate::jobs::Apply
    });
    false
}
