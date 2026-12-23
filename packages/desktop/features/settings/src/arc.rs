//! Mac-only local settings. Remote servers keep their own native settings.
use crate::host::SettingsHost;
use opencode_kit::servers::ServerKey;
use opencode_ui::palette::Pal;
use rune::{El, Tx, icon, row, text};
use rune_theme_opencode::icons as ic;

pub fn available(host: &dyn SettingsHost) -> bool {
    option_env!("OPENCODE_RUNE_BUNDLE_ID") == Some("com.soflution.opencode.live")
        && host.active_server_key() == ServerKey::SIDECAR.into()
}

pub fn launch(host: &mut dyn SettingsHost, page: &str) {
    if !available(host) { return; }
    let dir = host.active_session_directory().or_else(|| host.server_directory().map(str::to_owned)).unwrap_or_default();
    let locale = opencode_i18n::locale().id();
    let spawned = std::env::current_exe().and_then(|exe| {
        std::process::Command::new(exe.with_file_name("arc-settings"))
            .args([dir.as_str(), locale, page])
            .spawn()
    });
    match spawned {
        Ok(mut child) => {
            std::thread::spawn(move || { let _ = child.wait(); });
        }
        Err(_) => host.toast_fail("ArcCode".to_owned(), if locale == "fr" { "Impossible d’ouvrir les paramètres." } else { "Could not open settings." }.to_owned()),
    }
}

pub(super) fn links<H: SettingsHost + 'static>(p: &Pal) -> El {
    let fr = opencode_i18n::locale().id() == "fr";
    let items = [
        ("extensions", &ic::EXTENSIONS, "Extensions"),
        ("memory", &ic::FOLDER, if fr { "Mémoire" } else { "Memory" }),
        ("rules", &ic::LOCK, if fr { "Règles et autorisations" } else { "Rules and permissions" }),
    ];
    rune::col().w_full().gap(4.0).children(items.into_iter().map(|(key, glyph, label)| {
        row().key(format!("arc-settings-{key}")).w_full().h(28.0).px(6.0).gap(8.0).center_y().radius(6.0)
            .role("button").label(label).focusable(true).hover(p.layer1)
            .child(icon(glyph,16.0).color(p.icon_muted))
            .child(text(label).font(opencode_ui::style::UI).color(p.text).truncate())
            .on_press(move |host: &mut H, _: &mut Tx| launch(host,key))
    }))
}
