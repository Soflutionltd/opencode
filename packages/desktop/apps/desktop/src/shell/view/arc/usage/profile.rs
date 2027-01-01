//! What a press on the name at the bottom of the sidebar opens. ArcCode has no account of its own,
//! so there is nothing to sign out of here: each provider's account is on its page.
use super::*;
use crate::keymap::Bind;
use crate::settings::pages::Page;
use opencode_feature_settings::arc as assistant;

const PAGES: [Page; 6] = [
    Page::Appearance,
    Page::Models,
    Page::Connections,
    Page::Notifications,
    Page::Shortcuts,
    Page::Access,
];

/// `name` is the computer user's, `plan` the maker and the plan of the selected model's account.
pub(super) fn open(s: &mut App, name: &str, plan: Option<String>, tx: &mut Tx) {
    let mut account = Item::new("providers", name).icon(Page::Providers.icon());
    if let Some(plan) = plan {
        account = account.note(plan);
    }
    let mut menu = Menu::new(name)
        .min_width(250.0)
        .item(account)
        .item(Item::new("connect", t!("session.freeLimit.connect")).icon(&ic::PLUS))
        .separator()
        .items(
            PAGES
                .iter()
                .filter(|page| match page {
                    Page::Access => super::super::system::LISTED,
                    Page::Connections => super::super::connections::offered(s),
                    _ => true,
                })
                .map(|page| Item::new(page.id(), page.label()).icon(page.icon())),
        );
    let phone = crate::plugin_host::settings_page_key(s, "pairing");
    if let Some(title) = crate::plugin_host::settings_page_title(s, &phone) {
        let glyph = crate::plugin_host::settings_page_icon(s, &phone)
            .unwrap_or_else(|| Page::Extensions.icon().into());
        menu = menu.item(Item::new("pairing", title).icon(glyph));
    }
    if assistant::available(s) {
        menu = menu
            .item(Item::new("memory", t!("rune.arc.memory")).icon(&ic::FOLDER))
            .item(Item::new("rules", t!("rune.arc.rules")).icon(&ic::LOCK));
    }
    let mut help = Menu::new(t!("sidebar.help")).item(Item::new("guide", t!("rune.arc.guide")));
    if crate::updater::shared_enabled() {
        help = help.item(Item::new("updates", t!("plugin.updater.menu.check")));
    }
    let help = help
        .item(Item::new("logs", t!("desktop.menu.exportLogs")))
        .item(Item::new("about", Page::About.label()));
    let menu = menu
        .separator()
        .item(
            Item::new("settings", t!("sidebar.settings"))
                .icon(&ic::SETTINGS_GEAR)
                .keycaps(Bind::Settings.keycaps()),
        )
        .submenu_icon("help", t!("sidebar.help"), &ic::INFO, help);
    popup::open_drawn(
        s,
        menu,
        "arc-profile".to_owned(),
        tx,
        |s, choice, tx| match choice {
            None => {}
            Some("connect") => s.open_connect(None, false, tx),
            Some("settings") => s.toggle_settings(tx),
            Some("pairing") => {
                let phone = crate::plugin_host::settings_page_key(s, "pairing");
                crate::settings::open_settings_tx(s, Page::Plugin(phone), tx);
            }
            Some(page @ ("memory" | "rules")) => assistant::open(s, page, tx),
            Some("guide") => super::super::guide::open(s, tx, 0),
            Some("updates") => {
                crate::updater::check_with_dialog(s);
                tx.animated();
            }
            Some("logs") => s.export_logs(),
            Some(page) => crate::settings::open_settings_tx(s, Page::parse(page), tx),
        },
    );
}
