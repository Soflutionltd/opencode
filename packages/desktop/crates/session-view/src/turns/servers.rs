//! The MCP servers by the name and the picture the user knows them by. Conversations only hold the
//! names of their tools: `github_search`, or `github.search` from a script.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use opencode_kit::model::split_tool_namespace;
use rune::{El, Pixels, SurfaceFit, el, icon};
use rune_theme_opencode::icons::CUBE;

use super::names::{HUB_TITLE, is_hub_tool};
use crate::palette::Pal;

pub(crate) const MARK: f32 = 14.0;
/// Beside a clause of a group.
pub(crate) const MARK_WIDTH: f32 = MARK + 4.0;
/// What the tools of ArcCode itself start with. They are the app at work, not a service it uses.
const ENGINE: [&str; 4] = ["opencode", "rune", "automation", "connections"];
/// What the clause of a server starts with.
const CLAUSE: &str = "mcp-";

/// A server as the service knows it.
#[derive(Clone)]
pub struct Shown {
    /// What the names of its tools start with.
    pub key: Box<str>,
    pub title: Arc<str>,
    /// Its picture for a light window and for a dark one.
    pub icon: Option<[Pixels; 2]>,
}

static SHOWN: RwLock<Vec<Shown>> = RwLock::new(Vec::new());
static VERSION: AtomicU64 = AtomicU64::new(0);

/// Replaces what is known. Rows that were drawn before are drawn again.
pub fn set(mut shown: Vec<Shown>) {
    // `git_hub` before `git`.
    shown.sort_by_key(|own| std::cmp::Reverse(own.key.len()));
    *SHOWN.write().unwrap_or_else(PoisonError::into_inner) = shown;
    VERSION.fetch_add(1, Ordering::Release);
}

/// Belongs in every key of a row that names a tool.
pub(crate) fn version() -> u64 {
    VERSION.load(Ordering::Acquire)
}

/// The server of a tool, and the tool by its own name.
pub(crate) struct Found<'a> {
    pub(crate) id: String,
    pub(crate) title: Arc<str>,
    /// `None` for the hub, whose own tools say nothing to the user.
    pub(crate) tool: Option<&'a str>,
}

impl Shown {
    fn tool<'a>(&self, name: &'a str) -> Option<&'a str> {
        let rest = name.strip_prefix(&*self.key)?;
        rest.strip_prefix(['.', '_']).filter(|tool| !tool.is_empty())
    }

    fn is_hub(&self) -> bool {
        self.key.eq_ignore_ascii_case("mcphub")
    }

    fn name(&self) -> Arc<str> {
        if self.is_hub() { HUB_TITLE.into() } else { self.title.clone() }
    }
}

/// A tool of ArcCode itself by its own name, without what it starts with.
pub(crate) fn engine(name: &str) -> Option<&str> {
    let (own, tool) = split_tool_namespace(name).or_else(|| name.split_once('_').filter(|(own, _)| matches!(*own, "rune" | "opencode")))?;
    (ENGINE.contains(&own) && !tool.is_empty()).then_some(tool)
}

/// Whether `key` is what the tools of ArcCode itself start with.
pub(crate) fn is_engine(key: &str) -> bool {
    ENGINE.contains(&key)
}

pub(crate) fn find(name: &str) -> Option<Found<'_>> {
    if engine(name).is_some() {
        return None;
    }
    let hub = || format!("tool-{HUB_TITLE}");
    if is_hub_tool(name) {
        return Some(Found { id: hub(), title: HUB_TITLE.into(), tool: None });
    }
    let shown = SHOWN.read().unwrap_or_else(PoisonError::into_inner);
    shown.iter().find_map(|own| {
        let tool = own.tool(name)?;
        let id = if own.is_hub() { hub() } else { clause_id(&own.key) };
        Some(Found { id, title: own.name(), tool: Some(tool) })
    })
}

/// Whether a tool belongs to an MCP server, and is shown as such.
pub(crate) fn owns(name: &str) -> bool {
    let known = |own: &Shown| own.tool(name).is_some();
    is_hub_tool(name)
        || engine(name).is_some()
        || split_tool_namespace(name).is_some()
        || SHOWN.read().unwrap_or_else(PoisonError::into_inner).iter().any(known)
}

/// What the clause of the server whose tools start with `key` is known by.
pub(crate) fn clause_id(key: &str) -> String {
    format!("{CLAUSE}{key}")
}

/// The name of the server whose tools start with `key`.
pub(crate) fn title(key: &str) -> Option<Arc<str>> {
    let shown = SHOWN.read().unwrap_or_else(PoisonError::into_inner);
    shown.iter().find(|own| &*own.key == key).map(Shown::name)
}

/// Whether a clause of a group stands for a server.
pub(crate) fn is_clause(id: &str) -> bool {
    id.starts_with(CLAUSE) || id.strip_prefix("tool-") == Some(HUB_TITLE)
}

/// The picture of the server a clause stands for.
pub(crate) fn mark(p: &Pal, id: &str) -> El {
    let Some(key) = id.strip_prefix(CLAUSE) else { return hub_mark(p) };
    let shown = SHOWN.read().unwrap_or_else(PoisonError::into_inner);
    let own = shown.iter().find(|own| &*own.key == key).and_then(|own| own.icon.as_ref());
    match own {
        Some(own) => el().size(MARK, MARK).radius(3.0).pixels_fit(&own[usize::from(p.dark)], SurfaceFit::Fit),
        None => icon(&CUBE, MARK).color(p.icon_muted),
    }
    .a11y_hidden()
}

// The two posts and blue hub from the McpHub mark, drawn at text size
// without decoding a bitmap on the timeline.
fn hub_mark(p: &Pal) -> El {
    let ink = if p.dark { p.text } else { rune::Color::srgba_u8(30, 30, 32, 255) };
    el().size(14.0, 14.0)
        .child(el().absolute(3.0, 6.0).size(8.0, 2.0).fill(rune::Color::srgba_u8(174, 198, 229, 255)))
        .child(el().absolute(0.5, 0.0).size(3.5, 14.0).radius(1.75).fill(ink))
        .child(el().absolute(10.0, 0.0).size(3.5, 14.0).radius(1.75).fill(ink))
        .child(el().absolute(4.25, 4.25).size(5.5, 5.5).radius(2.75).fill(rune::Color::srgba_u8(0, 102, 204, 255)))
}
