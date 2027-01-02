//! One line for each MCP server an opened group used, whatever the number of its calls: its picture,
//! its name, how many actions and how many failed. It opens to the calls themselves.

use std::collections::HashSet;

use opencode_kit::model::{ToolStatus, split_tool_namespace};
use rune::{El, col, el, row, text};

use super::{Step, call, servers};
use crate::TimelineHost;
use crate::palette::Pal;
use crate::style::{ROW_GAP, UI, arrow};
use crate::tools::{Call, Ctx};

/// What the row of a server starts its key with, before the id of its first call. The same key opens
/// and shuts it.
const ROW: &str = "mcp-";

pub(crate) fn key(first: &str) -> String {
    format!("{ROW}{first}")
}

pub(super) fn is_row(key: &str) -> bool {
    key.starts_with(ROW)
}

/// The order an opened group draws its steps in.
pub(super) struct Gathered {
    pub(super) order: Box<[usize]>,
    /// The server of each step, in that order.
    pub(super) served: Vec<Option<usize>>,
}

/// The clause and the name of the server a tool belongs to.
fn server(name: &str) -> Option<(String, std::sync::Arc<str>)> {
    if servers::engine(name).is_some() {
        return None;
    }
    if let Some(own) = servers::find(name) {
        return Some((own.id, own.title));
    }
    split_tool_namespace(name).map(|(own, _)| (servers::clause_id(own), own.into()))
}

/// The calls of each server together, at the place of its first one. `None` where there is nothing to
/// gather, or where a single server is all the group is about: its calls are then the group's rows.
pub(super) fn gather(steps: &[Step<'_>]) -> Option<Gathered> {
    let mut known: Vec<String> = Vec::new();
    let served: Vec<Option<usize>> = steps
        .iter()
        .map(|st| {
            // A picture made by a tool stays in sight.
            let own = st.tool_ref().filter(|t| crate::tools::media::media_tool(t.name).is_none())?;
            let (id, _) = server(own.name)?;
            Some(known.iter().position(|own| *own == id).unwrap_or_else(|| {
                known.push(id);
                known.len() - 1
            }))
        })
        .collect();
    let mut work = steps.iter().zip(&served).filter(|(st, _)| !matches!(st, Step::Thought { .. } | Step::Text { .. }));
    if known.is_empty() || (known.len() == 1 && work.all(|(_, own)| own.is_some())) {
        return None;
    }
    let mut calls = vec![Vec::new(); known.len()];
    for (i, own) in served.iter().enumerate() {
        if let Some(own) = own {
            calls[*own].push(i);
        }
    }
    let order: Box<[usize]> = served
        .iter()
        .enumerate()
        .flat_map(|(i, own)| own.map_or_else(|| vec![i], |own| std::mem::take(&mut calls[own])))
        .collect();
    let served = order.iter().map(|&i| served[i]).collect();
    Some(Gathered { order, served })
}

pub(super) fn view<S: TimelineHost>(s: &S, p: &Pal, cx: Ctx<'_>, steps: &[Step<'_>], after: &HashSet<String>) -> El {
    let calls: Vec<Call<'_>> = steps.iter().filter_map(call).collect();
    let Some((first, (id, title))) = calls.first().and_then(|c| Some((c, server(c.name)?))) else {
        return col();
    };
    let key = key(first.id);
    let failed = calls.iter().filter(|c| *c.status == ToolStatus::Error && !c.is_stopped()).count();
    let actions = opencode_i18n::plural!("rune.activity.actions", calls.len());
    let failures = (failed > 0).then(|| opencode_i18n::t!("ui.timeline.event.failed", count = failed));
    let label = [Some(&*title), Some(&*actions), failures.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" · ");

    let open = s.expanded().contains(&key);
    let dot = || text("\u{00b7}").font(UI).color(p.muted);
    let name = text(title.to_string()).key("name").font(UI).color(p.text).shrink().min_w(0.0).truncate_fade();
    let words = row().key("words").gap(6.0).center_y().shrink().min_w(0.0)
        .child(servers::mark(p, &id))
        .child(name)
        .child(dot().key("dot"))
        .child(text(actions).key("actions").font(UI.features("\"tnum\"")).color(p.muted))
        .children(failures.map(|own| row().key("failed").gap(6.0).center_y()
            .child(dot())
            .child(text(own).font(UI.features("\"tnum\"")).color(p.danger))));
    let shown = el().key("arrow").w(16.0).h(24.0).ml(2.0).center().child(arrow(p, open));
    let trigger = row().key("trigger").h(28.0).gap(4.0).center_y().shrink().min_w(0.0).child(words);
    let trigger = crate::activity::event_row::hoverable(p, trigger)
        .role("button")
        .label(label)
        .expanded(open)
        .on_press(crate::disclosure::set::<S>(key.clone(), false, key.clone()))
        .child(shown);
    let line = col().key(&*key).w_full().min_w(0.0).child(row().w_full().min_w(0.0).child(trigger));

    // Shutting, the calls stay under the row's clip while its height falls.
    let shutting = crate::disclosure::is_shutting(s, &key);
    if !open && !shutting {
        return line;
    }
    let rows = calls.iter().map(|c| {
        col().key(format!("step-{}", c.id)).w_full().child(crate::tools::view_in(s, p, cx, c, after.contains(c.id), 0.0))
    });
    let list = col().key("items").w_full().gap(ROW_GAP).children(rows);
    let collapse = crate::disclosure::collapse::<S>(key.clone(), false, key);
    let body = crate::disclosure::reveal(s.knobs(), crate::style::nested_collapsible(p, ROW_GAP, list, collapse));
    line.child(crate::disclosure::body_slot(body, shutting))
}
