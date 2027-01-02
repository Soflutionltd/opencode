//! Named `--scene` fixtures for the queued-prompt composer dock (`queue*`).

use opencode_kit::model::{Delivery, InboxItem};

use crate::App;

/// The `queue*` scenes: the open session busy with `n` prompts queued, over the question dock
/// when `ask`.
pub(super) fn scene(s: &mut App, n: usize, ask: bool) {
    crate::scenes::busy_scene(s);
    let crate::Route::Session { id, .. } = (*s.route).clone() else { return };
    let words = ["Then write up what changed in the PR description", "And keep the retry budget as it is", "Bump the version and tag it"];
    for k in 0..n {
        let item = InboxItem { id: format!("msg_zzqueued{k}"), text: words[k % words.len()].into(), delivery: Delivery::Queue, files: Vec::new() };
        s.inboxes.entry(id.clone()).or_default().upsert(item);
    }
    if ask {
        let q = s.fixture_run.fixture["question"].clone();
        s.apply_event("form.created", &q);
    }
}

rune_register::register!(crate::scenes::SCENE_LIST: crate::scenes::Scene = [
    // Busy with prompts queued above the composer or above the question dock;
    // `queue-question-morph` answers the question at 1.5 s and asks again at 2.5 s.
    ("queue", |s| scene(s, 1, false)),
    ("queue-3", |s| scene(s, 3, false)),
    // A model picked for the open conversation, before any new message.
    ("model-picked", |s| {
        use crate::pickers::{Kind, PickerHost as _};
        crate::stories::scenes::open_settled(s);
        s.open_picker(Kind::Model);
        s.choose_picker("openai:gpt-5");
    }),
    // What the agent of another conversation asks, after the user's own message. What it only
    // tells this agent is not shown.
    ("queue-agent", |s| {
        scene(s, 1, false);
        let crate::Route::Session { id, .. } = (*s.route).clone() else { return };
        for (key, text, note) in [
            ("msg_zzagent", "Publish the new version of the parser.", false),
            ("msg_zznote", "I am changing the same files: commit only yours.", true),
        ] {
            let sent = serde_json::json!({
                "id": key, "type": "user", "delivery": "queue",
                "payload": { "text": text, "metadata": { "sessionOrigin": { "sessionID": "ses_other", "note": note } } },
            });
            if let Some(item) = opencode_kit::model::parse_inbox_item(&sent) {
                s.inboxes.entry(id.clone()).or_default().upsert(item);
            }
        }
    }),
    // SCALE's queue sizes (harness/scale `queued_prompts`): a long queue over the composer.
    ("queue-5", |s| scene(s, 5, false)),
    ("queue-25", |s| scene(s, 25, false)),
    ("queue-50", |s| scene(s, 50, false)),
    ("queue-question", |s| scene(s, 1, true)),
    ("queue-question-3", |s| scene(s, 3, true)),
    ("queue-question-morph", |s| {
        scene(s, 1, true);
        let q = s.fixture_run.fixture["question"].clone();
        let replied = serde_json::json!({ "id": q["id"], "sessionID": q["sessionID"] });
        *s.fixture_run.playback = [(1.5, "form.replied".into(), replied), (2.5, "form.created".into(), q)].into();
    }),
]);
