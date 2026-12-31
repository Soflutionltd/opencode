//! One local summary above the composer. Never send or persist a second transcript.
use super::*;
use crate::shell::navigation;

pub(crate) fn summary(s: &App, p: &Pal, id: &str) -> Option<El> {
    if !enabled() || spaces::active(s) || !crate::servers::runtime::active(s).is_sidecar() {
        return None;
    }
    let parent = s.session_untracked(id)?;
    if parent.parent.is_some()
        || parent.is_archived()
        || is_automation(&parent.title)
        || opencode_kit::path::is_arc_chat(&parent.directory)
    {
        return None;
    }
    let sessions = rune::Tracked::untracked(&s.sessions);
    let mut indices = Vec::new();
    if !s
        .kernel
        .slots
        .untracked(&crate::session_catalog::CATALOG)
        .descendants_into(
            &s.sessions,
            id,
            crate::session_cost::sessions_catalog_epochs(s),
            &mut indices,
        )
    {
        indices = sessions
            .iter()
            .enumerate()
            .filter_map(|(i, own)| (own.parent.as_deref() == Some(id)).then_some(i))
            .collect();
    }
    let mut missions = indices
        .into_iter()
        .filter_map(|i| sessions.get(i))
        .filter(|own| {
            own.parent.as_deref() == Some(id)
                && own.same_location(parent)
                && !own.is_archived()
                && !is_automation(&own.title)
                && !opencode_kit::path::is_arc_chat(&own.directory)
        })
        .map(|own| (own, s.marks_scoped(&own.id, false)))
        .collect::<Vec<_>>();
    let count = missions.len();
    if count == 0 && !s.has_composer() {
        return None;
    }
    missions.sort_by_key(|(own, mark)| {
        (
            !mark.attention,
            !mark.busy,
            !mark.unread,
            std::cmp::Reverse(own.updated),
        )
    });
    let title = if count == 0 {
        String::new()
    } else if count == 1 {
        "1 mission".to_owned()
    } else {
        format!("{count} missions")
    };
    let add = tr("＋ New mission", "＋ Nouvelle mission");
    let all = (count > 3 && navigation::subagents::enabled(s)).then(|| {
        let key = navigation::nav_key(crate::servers::runtime::active(s), id);
        let label = tr("Show all", "Tout voir");
        button(p, "arc-missions-all", label)
            .px(8.0)
            .h(28.0)
            .focusable(true)
            .child(text(label).font(UI).color(p.text))
            .on_press(move |s: &mut App, tx: &mut Tx| {
                *s.sidebar_open = true;
                navigation::subagents::set(s, &key, navigation::model::SubagentView::All);
                tx.instant();
            })
    });
    let heading = row()
        .w_full()
        .h(32.0)
        .center_y()
        .child(text(title).font(UI).color(p.text).grow(1.0))
        .children(all)
        .children((s.has_composer() && s.composer.text.is_empty()).then(|| {
            button(p, "arc-new-mission", add)
                .px(8.0)
                .h(28.0)
                .focusable(true)
                .child(text(add).font(UI).color(p.text))
                .on_press(|s: &mut App, tx: &mut Tx| {
                    let prefix = tr(
                        "Delegate this mission to a subagent in this project: ",
                        "Confie cette mission à un sous-agent de ce projet : ",
                    );
                    if s.composer.text.is_empty() {
                        s.composer.insert(prefix);
                        s.composer.mark_edited();
                        s.composer_on_change(tx);
                    }
                    s.focus_composer(tx);
                    tx.instant();
                })
        }));
    let tint = |hex| rune::color::hex(hex).unwrap_or(p.accent);
    let rows = missions.into_iter().take(3).map(|(own, mark)| {
        let (permission, question) = if mark.attention {
            s.subtree_requests(&own.id)
        } else {
            (None, None)
        };
        let failed = own.outcome_str() == Some("failed");
        let (label, color) = if mark.attention {
            (
                if question.is_some() {
                    tr("Open question", "Ouvrir la question")
                } else {
                    tr("Review request", "Voir la demande")
                },
                tint("#e9a416"),
            )
        } else if mark.busy {
            (tr("Running", "En cours"), p.text)
        } else if failed {
            (tr("Failed", "Échec"), tint("#da4747"))
        } else if mark.unread {
            (tr("Unread", "Non lue"), tint("#2385ed"))
        } else {
            (tr("Finished", "Terminée"), p.icon_muted)
        };
        let target = question
            .or(permission)
            .and_then(|request| s.requests.iter().find(|(_, key)| key.as_str() == request))
            .map_or_else(|| own.id.clone(), |(session, _)| session.clone().into());
        row()
            .key(format!("arc-mission-{target}"))
            .w_full()
            .h(30.0)
            .px(8.0)
            .gap(9.0)
            .center_y()
            .role("button")
            .label(format!("{}: {label}", own.title))
            .focusable(true)
            .focus_inset(p)
            .radius(7.0)
            .hover(p.hover)
            .child(
                el().size(8.0, 8.0)
                    .radius(if mark.busy { 2.0 } else { 4.0 })
                    .fill(color),
            )
            .child(
                text(own.title.to_string())
                    .font(UI)
                    .color(p.text)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate_fade(),
            )
            .child(text(label).font(UI).color(p.text))
            .on_press(move |s: &mut App, tx: &mut Tx| s.open(&target, tx))
    });
    Some(
        row().w_full().justify_center().child(
            col()
                .key("arc-missions")
                .w_full()
                .max_w(session_view::style::dock_w())
                .px(12.0)
                .radius(12.0)
                .fill(p.layer1)
                .child(heading)
                .children(rows),
        ),
    )
}
