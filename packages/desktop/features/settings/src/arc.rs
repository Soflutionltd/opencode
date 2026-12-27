//! Mac-only local settings. Remote servers keep their own native settings.
use crate::host::SettingsHost;
use crate::pages::{self, Page};
use opencode_kit::servers::ServerKey;
use opencode_ui::palette::Pal;
use rune::{El, Tx, icon, row, text};
use rune_theme_opencode::icons as ic;

/// The page of skills and MCP servers, which a plugin draws.
pub const LIBRARY: &str = "library.library";

pub fn available(host: &dyn SettingsHost) -> bool {
    option_env!("OPENCODE_RUNE_BUNDLE_ID") == Some("com.soflution.opencode.live")
        && host.active_server_key() == ServerKey::SIDECAR.into()
}

pub fn open(host: &mut dyn SettingsHost, page: &str, tx: &mut Tx) {
    if !available(host) { return; }
    let dir = host.active_session_directory().or_else(|| host.server_directory().map(str::to_owned)).unwrap_or_default();
    if !host.open_assistant_panel(&dir, page, tx) {
        let french = opencode_i18n::locale().id() == "fr";
        host.toast_fail("ArcCode".to_owned(), if french { "Impossible d’ouvrir les paramètres." } else { "Could not open settings." }.to_owned());
    }
}

pub(super) fn links<H: SettingsHost + 'static>(p: &Pal) -> El {
    let fr = opencode_i18n::locale().id() == "fr";
    let items = [
        (LIBRARY, &ic::EXTENSIONS, "Extensions"),
        ("extensions", &ic::MCP, "McpHub"),
        ("memory", &ic::FOLDER, if fr { "Mémoire" } else { "Memory" }),
        ("rules", &ic::LOCK, if fr { "Règles" } else { "Rules" }),
    ];
    rune::col().w_full().gap(4.0).children(items.into_iter().map(|(key, glyph, label)| {
        row().key(format!("arc-settings-{key}")).w_full().h(28.0).px(6.0).gap(8.0).center_y().radius(6.0)
            .role("button").label(label).focusable(true).hover(p.layer1)
            .child(icon(glyph,16.0).color(p.icon_muted))
            .child(text(label).font(opencode_ui::style::UI).color(p.text).truncate())
            .on_press(move |host: &mut H, tx: &mut Tx| {
                if key == LIBRARY {
                    pages::open_page(host, Page::Plugin(LIBRARY.to_owned()), tx);
                } else {
                    open(host, key, tx);
                }
            })
    }))
}
