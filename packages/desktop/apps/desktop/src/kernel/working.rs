//! Keeps what shows that work goes on in step with the sessions.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct WorkingLivenessStamp {
    cells: [(u64, u64); 8],
    transcripts_cell: u64,
    checkout: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct WorkingActiveStamp {
    other: [u64; 7],
    working: u64,
    software_decorative_reduced: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct WorkingStamp {
    liveness: WorkingLivenessStamp,
    active: WorkingActiveStamp,
    transcripts_ver: u64,
}

#[derive(Default)]
pub(super) struct WorkingStampCell(std::cell::Cell<Option<WorkingStamp>>);

pub(super) static WORKING_STAMP: opencode_kernel::Slot<WorkingStampCell> = opencode_kernel::Slot::new();

pub(super) enum WorkingSyncMode { Idle, ActiveOnly, Full }

#[inline]
pub(super) fn cell_tv<T>(t: &rune::Tracked<T>) -> (u64, u64) { (rune::Tracked::id(t), rune::Tracked::version(t)) }

pub(super) fn working_stamp(s: &App) -> WorkingStamp {
    use rune::Tracked;
    WorkingStamp {
        liveness: WorkingLivenessStamp {
            cells: [
                cell_tv(&s.running), cell_tv(&s.inboxes), cell_tv(&s.pending), crate::session_cost::sessions_structural_version(s),
                cell_tv(&s.stops), cell_tv(&s.queue.starts), cell_tv(&s.unsent), cell_tv(&s.source),
            ],
            transcripts_cell: Tracked::id(&s.transcripts),
            checkout: s.checkout.version(),
        },
        active: WorkingActiveStamp {
            other: [
                Tracked::version(&s.route), Tracked::version(&s.settings),
                Tracked::version(&s.timeline_fx.ends), Tracked::version(&s.appearance_state.reduced_motion),
                Tracked::version(&s.appearance_state.language), Tracked::version(&s.diag.knobs),
                s.kernel.slots.version(&crate::subagents::SHELLS),
            ],
            working: Tracked::version(&s.timeline_fx.working),
            software_decorative_reduced: session_view::TimelineHost::software_decorative_reduced(s),
        },
        transcripts_ver: Tracked::version(&s.transcripts),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct DockMorphStamp {
    route: u64,
    pending: (u64, u64),
    requests: (u64, u64),
    permission_sent: (u64, u64),
    settings: u64,
    dock: (u64, u64),
    source: (u64, u64),
}

#[derive(Default)]
pub(super) struct DockMorphStampCell(std::cell::Cell<Option<DockMorphStamp>>);

pub(super) static DOCK_MORPH_STAMP: opencode_kernel::Slot<DockMorphStampCell> = opencode_kernel::Slot::new();

pub(super) fn dock_morph_stamp(s: &App) -> DockMorphStamp {
    use rune::Tracked;
    let sl = &s.kernel.slots;
    DockMorphStamp {
        route: Tracked::version(&s.route),
        pending: cell_tv(&s.pending),
        requests: cell_tv(&s.requests),
        permission_sent: (sl.cell_id(&crate::permission::PERMISSION_SENT), sl.version(&crate::permission::PERMISSION_SENT)),
        settings: Tracked::version(&s.settings),
        dock: (sl.cell_id(&crate::question::QUESTION), sl.version(&crate::question::QUESTION)),
        source: cell_tv(&s.source),
    }
}

/// Stamp-gates `permission::sync` + `dock_face_changed_since_stream` when `pending` is empty
/// so steady frames skip redundant `dock_face_str()` evaluations while non-empty pending queues
/// always reconcile `auto_accepts()` eligibility.
pub(super) fn poll_dock_morph(s: &mut App, tx: &mut rune::Tx) -> bool {
    if rune::Tracked::untracked(&s.pending).is_empty() {
        let cur = dock_morph_stamp(s);
        if s.kernel.slots.untracked(&DOCK_MORPH_STAMP).0.get() == Some(cur) {
            return false;
        }
    }
    session_view::dock::permission::sync(s);
    if let Some(id) = s.popup.tag_str().and_then(|tag| tag.strip_prefix(crate::permission::MENU_TAG))
        && s.dock_face_str() != Some(id)
    {
        crate::popup::dismiss(s, tx);
    }
    if s.dock_face_changed_since_stream() {
        s.morph(tx);
    }
    let next = rune::Tracked::untracked(&s.pending).is_empty().then(|| dock_morph_stamp(s));
    s.kernel.slots.untracked(&DOCK_MORPH_STAMP).0.set(next);
    false
}

/// Stamp-gates `working::sync` so steady/animation/drip frames skip tracked-session scans and
/// transcript-only SSE deltas inspect only edited session IDs via `TranscriptEdits`.
pub(super) fn poll_working(s: &mut App, tx: &mut rune::Tx) -> bool {
    // Seal a turn only after its last hint has seen this frame's stream events.
    let hint_changed = crate::background::poll(s, tx);
    let cur = working_stamp(s);
    rune::Tracked::untracked(&s.timeline_fx.working).sync_knobs_version(
        cell_tv(&s.diag.knobs),
        rune::Tracked::untracked(&s.diag.knobs).as_ref(),
    );
    let prev = s.kernel.slots.untracked(&WORKING_STAMP).0.get();
    let mode = match prev {
        None => WorkingSyncMode::Full,
        Some(p) if p.liveness != cur.liveness => WorkingSyncMode::Full,
        Some(p) if p.transcripts_ver == cur.transcripts_ver => {
            if p.active == cur.active { WorkingSyncMode::Idle } else { WorkingSyncMode::ActiveOnly }
        }
        Some(p) => match s.transcript_edits.edited_sessions(cur.liveness.transcripts_cell, p.transcripts_ver, cur.transcripts_ver) {
            None => WorkingSyncMode::Full,
            Some(edited) => {
                let active_sid = s.active_session_id();
                let working = rune::Tracked::untracked(&s.timeline_fx.working);
                let running = rune::Tracked::untracked(&s.running);
                let stops = rune::Tracked::untracked(&s.stops);
                let (mut flipped, mut active_edited) = (false, false);
                for id in edited {
                    active_edited |= active_sid == Some(id);
                    // While `id` is already tracked live, present in `s.running`, and not
                    // stopping, `timeline_live(id)` is guaranteed `true`: skip the scan.
                    if working.since(id).is_some() && running.contains(id) && !stops.pending(id) {
                        continue;
                    }
                    if working.since(id).is_some() != s.timeline_live(id) {
                        flipped = true;
                        break;
                    }
                }
                if flipped { WorkingSyncMode::Full }
                else if active_edited || p.active != cur.active { WorkingSyncMode::ActiveOnly }
                else { WorkingSyncMode::Idle }
            }
        },
    };
    let changed = match mode {
        WorkingSyncMode::Idle if !hint_changed && crate::working::idle_tick(s, tx) => false,
        WorkingSyncMode::Idle | WorkingSyncMode::ActiveOnly => crate::working::sync_active(s, tx),
        WorkingSyncMode::Full => crate::working::sync(s, tx),
    } || hint_changed;
    let mut stored = cur;
    stored.active.working = rune::Tracked::version(&s.timeline_fx.working);
    s.kernel.slots.untracked(&WORKING_STAMP).0.set(Some(stored));
    if changed && let Some(sid) = s.active_session_id().map(str::to_owned) {
        s.tail_moves(&sid);
    }
    changed
}
