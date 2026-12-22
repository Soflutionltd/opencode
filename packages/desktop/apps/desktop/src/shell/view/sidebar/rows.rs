//! Scroll the session list to the start when a draft opens or is first sent.

use rune::Tx;

use crate::App;
use crate::shell::navigation;
use crate::tabs::actions::NavSurface;

pub(crate) fn start_at_top(s: &mut App, tx: &mut Tx) {
    if s.nav_surface() != NavSurface::Sessions {
        return;
    }
    // A keyboard reveal can still be waiting for its virtual row to mount.
    *navigation::state(s).deferred_focus.borrow_mut() = navigation::DeferredFocus::Idle;
    tx.scroll_to_instant(navigation::list::SCROLL_KEY, 0.0, 0.0);
}
