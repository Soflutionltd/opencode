//! Keep the current route, settings and composer mounted under the assistant pages.
use super::*;
use opencode_kernel::{AppOverlays, KernelBuilder, OverlayRegistration, Slot};
use opencode_ui::widgets;

const PANEL: &str = "arc.assistant";
static VIEW: Slot<Option<rune::NativeView>> = Slot::new();

pub(crate) fn register(builder: &mut KernelBuilder<App>) {
    builder.register_slot(&VIEW);
    builder.register_overlay(
        OverlayRegistration::<App>::new(PANEL)
            .with_render(crate::overlays::layer::ACTION_DIALOG, render)
            .with_dismiss(close),
    );
}

pub(crate) fn open(s: &mut App, directory: &str, page: &str, tx: &mut Tx) -> bool {
    if s.kernel.slots.untracked(&VIEW).is_some() {
        return true;
    }
    let server = crate::servers::runtime::own_server().filter(|server| server.is_local());
    let connection = server
        .as_ref()
        .and_then(|server| Some((server.base.as_str(), server.auth_header()?)));
    let Some(view) =
        arc_settings_macos::panel(directory, opencode_i18n::locale().id(), page, connection)
    else {
        return false;
    };
    *s.kernel.slots.get_mut(&VIEW) = Some(view);
    s.on_overlay_opened(PANEL, None);
    tx.instant();
    true
}

fn close(s: &mut App, tx: &mut Tx) {
    if s.kernel.slots.get_mut(&VIEW).take().is_some() {
        s.on_overlay_closed(PANEL);
        tx.instant();
    }
}

fn render(s: &App, cx: &mut Cx<App>) -> Vec<El> {
    let Some(view) = s.kernel.slots.get(&VIEW) else {
        return vec![];
    };
    let p = &crate::palette::pal(s.dark(cx));
    let [width, height] = widgets::dialog_window(cx, s.effective_zoom());
    let header = row()
        .w_full()
        .h(42.0)
        .center_y()
        .px(12.0)
        .child(
            button(p, "arc-assistant-back", t!("desktop.menu.back"))
                .padding(7.0)
                .gap(8.0)
                .child(icon(&ic::ARROW_LEFT, 16.0).color(p.text))
                .child(text(BRAND).font(UI_MED).color(p.text))
                .on_press(close),
        )
        .child(spacer())
        .child(
            button(p, "arc-assistant-close", t!("common.close"))
                .padding(8.0)
                .child(icon(&ic::CLOSE, 16.0).color(p.text))
                .on_press(close),
        );
    vec![
        col()
            .absolute(0.0, 0.0)
            .size(width, height)
            .key("arc-assistant-page")
            .fill(p.bg_base)
            .pt(28.0)
            .modal_tx(true, close)
            .child(header)
            .child(divider(p))
            .child(
                rune::el()
                    .key("arc-assistant-content")
                    .w_full()
                    .min_h(0.0)
                    .grow(1.0)
                    .native_view(view),
            )
            .raise(),
    ]
}
