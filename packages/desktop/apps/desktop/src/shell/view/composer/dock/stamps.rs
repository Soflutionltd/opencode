//! What tells that the composer has to be drawn again.
use super::*;

/// Narrow stamp for untracked `SessionInfo` reads performed by `DockHost` (`dock_parent`,
/// `dock_session_label`, and `pending_for` family lineage) while permission/question requests
/// are pending. Returns `0` immediately when no pending requests exist, replacing coarse
/// `sessions_structural_version` across all loaded sessions.
pub(super) fn pending_requests_stamp(s: &App) -> u64 {
    let pending = rune::Tracked::untracked(&s.pending);
    let requests = rune::Tracked::untracked(&s.requests);
    if pending.is_empty() && requests.is_empty() {
        return 0;
    }
    let perm_sent = s
        .kernel
        .slots
        .untracked(&crate::permission::PERMISSION_SENT)
        .for_server(s.checkout.active_untracked());
    let mut h = DefaultHasher::new();
    (
        1u8,
        rune::Tracked::id(&s.pending),
        rune::Tracked::version(&s.pending),
        rune::Tracked::id(&s.requests),
        rune::Tracked::version(&s.requests),
        s.kernel.slots.cell_id(&crate::permission::PERMISSION_SENT),
        s.kernel.slots.version(&crate::permission::PERMISSION_SENT),
        crate::session_cost::sessions_lineage_version(s),
        s.auto_accepting(),
    )
        .hash(&mut h);
    for p in pending {
        let sid = p.session();
        let pid = p.id();
        let info = s.session_untracked(sid);
        (
            pid,
            sid,
            s.auto_accepts(sid),
            perm_sent.busy(pid),
            info.and_then(|i| i.parent.as_deref()),
            info.map(|i| &*i.title),
            info.map(|i| i.agent.as_str()),
        )
            .hash(&mut h);
        match p {
            opencode_kit::model::Pending::Permission {
                action,
                resources,
                message,
                input,
                can_save,
                required,
                ..
            } => {
                (
                    0u8,
                    action.as_str(),
                    resources.as_slice(),
                    message.as_str(),
                    input,
                    *can_save,
                    *required,
                )
                    .hash(&mut h);
            }
            opencode_kit::model::Pending::Form {
                directory,
                title,
                fields,
                ..
            } => {
                (
                    1u8,
                    directory.as_deref(),
                    title.as_str(),
                    fields.len(),
                )
                    .hash(&mut h);
            }
        }
    }
    if !requests.is_empty() {
        let mut req_sum = 0u64;
        for (sid, _) in requests {
            let mut rh = DefaultHasher::new();
            let info = s.session_untracked(sid);
            (
                sid.as_str(),
                info.and_then(|i| i.parent.as_deref()),
                info.map(|i| &*i.title),
                info.map(|i| i.agent.as_str()),
            )
                .hash(&mut rh);
            req_sum = req_sum.wrapping_add(rh.finish());
        }
        req_sum.hash(&mut h);
    }
    h.finish()
}

/// Compact untracked badge stamp `(free, budget_left_bits)` for `(provider, model_id)` via
/// binary-search `SharedModels::find_key` and stack-buffered `with_colon_key`, avoiding per-frame
/// linear catalog scans and translated badge `String` formatting.
pub(super) fn model_badge_stamp_for(
    s: &App,
    provider: &str,
    model_id: &str,
) -> Option<(bool, Option<u64>)> {
    if model_id.is_empty() {
        return None;
    }
    super::super::super::header::plugins::with_colon_key(provider, model_id, |key| {
        let model = s.composer_ext.pickers.catalog_untracked().models.find_key(key)?;
        let left = (!model.free())
            .then(|| s.model_budget_left(key).map(f64::to_bits))
            .flatten();
        Some((model.free(), left))
    })
}
