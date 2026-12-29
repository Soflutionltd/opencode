//! What can still be done with a message that waits for the current action: take it back into the
//! composer to change it, or remove it.

use opencode_kit::model::Delivery;
use opencode_ui::palette::Pal;
use opencode_ui::style::UI_SMALL;
use rune::{El, row, text};

use super::QueueHost;
use crate::send_failed::view::action;

/// Whether `id` waits to be read, and is the last one that does: none once the model has it.
fn waits(host: &dyn QueueHost, session: &str, id: &str) -> Option<bool> {
    let items = &host.inboxes().get(session)?.items;
    items.iter().find(|item| item.id == id && item.delivery == Delivery::Steer)?;
    if host.transcripts().get(session).is_some_and(|t| t.contains_id(id)) {
        return None;
    }
    let last = items.iter().rev().find(|item| item.delivery == Delivery::Steer);
    Some(last.is_some_and(|item| item.id == id))
}

/// What [`actions`] shows, for the memo of its row.
pub fn version(host: &dyn QueueHost, session: &str, id: &str) -> u64 {
    waits(host, session, id).map_or(0, |last| 16 << u64::from(last))
}

/// The line under message `id`. The last one also says what they all wait for.
pub fn actions<H: QueueHost + 'static>(host: &H, p: &Pal, session: &str, id: &str) -> Option<El> {
    let last = waits(host, session, id)?;
    let at = |id: &str| (session.to_owned(), id.to_owned());
    let ((edit_in, edit), (remove_in, remove)) = (at(id), at(id));
    let why = last.then(|| text(opencode_i18n::t!("ui.message.pending")).key("pending").font(UI_SMALL).color(p.faint));
    Some(
        row()
            .key(format!("pending-actions-{id}"))
            .h(20.0)
            .gap(4.0)
            .center_y()
            .children(why)
            .child(action::<H>(p, &format!("pending-edit-{id}"), opencode_i18n::t!("common.edit"), move |s, _| {
                super::undo_queued(s, &edit_in, &edit);
            }))
            .child(action::<H>(p, &format!("pending-remove-{id}"), opencode_i18n::t!("ui.message.deletePending"), move |s, tx| {
                super::withdraw(s, &remove_in, &remove, tx);
            })),
    )
}
