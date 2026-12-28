//! Scenes that change while they show.
use super::*;

/// Headless verification scene for `opencode#67519`: paired agent+model switch -> one separator,
/// round-trip cancelled switch -> zero separators, multi-model switch -> variant-only using `from`,
/// and failed compaction -> ending divider + error card only (no "Compacting" start divider).
pub(super) fn switch_compaction_separators_scene(s: &mut App) {
    use opencode_kit::model::{Compaction, CompactionStatus, ModelRef};
    crate::scenes::open_scene(s);
    s.finish_stream();
    let sid = sid(s);
    let Some(t) = s.transcripts.get_mut(&sid) else { return };
    let sonnet = opencode_kit::model::intern_model(ModelRef { id: "claude-sonnet-4-5".into(), provider: "anthropic".into(), variant: String::new() });
    let sonnet_high = opencode_kit::model::intern_model(ModelRef { id: "claude-sonnet-4-5".into(), provider: "anthropic".into(), variant: "high".into() });
    let opus = opencode_kit::model::intern_model(ModelRef { id: "claude-opus-4-5".into(), provider: "anthropic".into(), variant: String::new() });
    t.messages = vec![
        Message::User { id: "msg_sc_u1".into(), text: "Check paired switches and failed compaction.".into() },
        Message::Assistant(Assistant {
            id: "msg_sc_a1".into(),
            completed: Some(1).into(),
            parts: vec![Part::Text { text: "First turn done.".into() }].into(),
            ..Default::default()
        }),
        // 1. Agent + Model switched together before next prompt -> ONE separator ("Switched to Plan · claude-sonnet-4-5 · High")
        Message::Notice(Notice {
            id: "msg_sc_n1".into(),
            kind: NoticeKind::Agent { agent: "plan".into(), previous: Some("build".into()) },
        }),
        Message::Notice(Notice {
            id: "msg_sc_n2".into(),
            kind: NoticeKind::Model { model: sonnet_high.clone(), previous: Some(sonnet.clone()) },
        }),
        Message::User { id: "msg_sc_u2".into(), text: "After paired agent+model switch.".into() },
        Message::Assistant(Assistant {
            id: "msg_sc_a2".into(),
            completed: Some(2).into(),
            parts: vec![Part::Text { text: "Second turn done.".into() }].into(),
            ..Default::default()
        }),
        // 2. Round-trip cancelled agent switch (plan -> build -> plan) -> ZERO separators
        Message::Notice(Notice {
            id: "msg_sc_n3".into(),
            kind: NoticeKind::Agent { agent: "build".into(), previous: Some("plan".into()) },
        }),
        Message::Notice(Notice {
            id: "msg_sc_n4".into(),
            kind: NoticeKind::Agent { agent: "plan".into(), previous: Some("build".into()) },
        }),
        Message::User { id: "msg_sc_u3".into(), text: "After cancelled round-trip switch.".into() },
        Message::Assistant(Assistant {
            id: "msg_sc_a3".into(),
            completed: Some(3).into(),
            parts: vec![Part::Text { text: "Third turn done.".into() }].into(),
            ..Default::default()
        }),
        // 3. Multi-model switch (sonnet -> opus -> sonnet high) -> ONE "Switched to high" separator
        Message::Notice(Notice {
            id: "msg_sc_n5".into(),
            kind: NoticeKind::Model { model: opus.clone(), previous: Some(sonnet.clone()) },
        }),
        Message::Notice(Notice {
            id: "msg_sc_n6".into(),
            kind: NoticeKind::Model { model: sonnet_high, previous: Some(opus) },
        }),
        // 4. Failed compaction -> ONE ending divider + error card (NO "Compacting" start divider)
        Message::Compaction(Compaction {
            id: "msg_sc_cmp1".into(),
            created: 4,
            status: CompactionStatus::Failed,
            manual: true,
            native: false,
            summary: String::new(),
            error: Some(("provider.error".into(), "Context limit exceeded".into())),
            tokens: None,
        }),
    ];
}

pub(super) fn timeline_tiles_scene(s: &mut App) {
    crate::scenes::open_scene(s);
    s.finish_stream();
    let parent = sid(s);
    if let Some(t) = s.transcripts.get_mut(&parent) {
        t.messages = vec![Message::User {
            id: "msg_tiles_u1".into(),
            text: "Audit auth token refresh, migrate the session store, and run checks.".into(),
        }];
    }
    *s.fixture_run.variant = 5;
    setup_open(s);
}
