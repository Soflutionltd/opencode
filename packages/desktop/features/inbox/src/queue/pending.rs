//! What can still be done with a message that waits for the current action: take it back into the
//! composer to change it, or remove it.

use opencode_kit::model::{Delivery, inbox_from_agent};
use opencode_ui::palette::Pal;
use rune::{El, Icon, icon, row};
use rune_theme_opencode::icons as ic;

use super::QueueHost;

fn waits(host: &dyn QueueHost, session: &str, id: &str) -> bool {
    host.inboxes().get(session).is_some_and(|inbox| {
        inbox
            .items
            .iter()
            .any(|item| item.id == id && item.delivery == Delivery::Steer)
    }) && !host
        .transcripts()
        .get(session)
        .is_some_and(|t| t.contains_id(id))
}

/// What [`actions`] shows, for the memo of its row.
pub fn version(host: &dyn QueueHost, session: &str, id: &str) -> u64 {
    16 * u64::from(waits(host, session, id))
}

/// Keep action names available to assistive technology and on hover.
pub fn actions<H: QueueHost + 'static>(host: &H, p: &Pal, session: &str, id: &str) -> Option<El> {
    if !waits(host, session, id) {
        return None;
    }
    let at = |id: &str| (session.to_owned(), id.to_owned());
    let ((edit_in, edit), (remove_in, remove)) = (at(id), at(id));
    let action = |key: String, label: &str, glyph: &'static Icon| {
        row()
            .key(key)
            .role("button")
            .label(label.to_owned())
            .help(label.to_owned())
            .size(24.0, 20.0)
            .center_y()
            .justify_center()
            .radius(4.0)
            .hover(p.hover)
            .press(p.pressed)
            .child(icon(glyph, 15.0).color(p.icon_muted).a11y_hidden())
    };
    Some(
        row()
            .key(format!("pending-actions-{id}"))
            .role("group")
            .label(opencode_i18n::t!("ui.message.pending").to_owned())
            .h(20.0)
            .gap(4.0)
            .center_y()
            .children((!inbox_from_agent(id)).then(|| {
                action(
                    format!("pending-edit-{id}"),
                    opencode_i18n::t!("common.edit"),
                    &ic::EDIT,
                )
                .on_press(move |s: &mut H| {
                    super::undo_queued(s, &edit_in, &edit);
                })
            }))
            .child(
                action(
                    format!("pending-remove-{id}"),
                    opencode_i18n::t!("ui.message.deletePending"),
                    &ic::OUTLINE_TRASH,
                )
                .on_press(move |s: &mut H, tx: &mut rune::Tx| {
                    super::withdraw(s, &remove_in, &remove, tx);
                }),
            ),
    )
}
