//! Settings › Permissions: what the operating system lets the app do on this computer. Only the
//! system can grant it, so each row opens its request or its settings.

use opencode_i18n::t;
use opencode_ui::palette::{Pal, kit};
use opencode_ui::style::UI_MED;
use opencode_ui::widgets;
use rune::{El, Tx, col, icon, row, text};
use rune_kit::ButtonVariant;
use rune_theme_opencode::icons as ic;

use super::{header, page_with};
use crate::host::SettingsHost;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Access {
    Screen,
    Accessibility,
    Microphone,
    Folders,
    Automation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Granted {
    Yes,
    No,
    /// The system does not say. Its settings do.
    Unknown,
}

impl Access {
    const fn key(self) -> &'static str {
        match self {
            Access::Screen => "access-screen",
            Access::Accessibility => "access-accessibility",
            Access::Microphone => "access-microphone",
            Access::Folders => "access-folders",
            Access::Automation => "access-automation",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Access::Screen => t!("rune.arc.system.screen"),
            Access::Accessibility => t!("rune.arc.system.accessibility"),
            Access::Microphone => t!("rune.arc.system.microphone"),
            Access::Folders => t!("rune.arc.system.folders"),
            Access::Automation => t!("rune.arc.system.automation"),
        }
    }

    fn about(self) -> &'static str {
        match self {
            Access::Screen => t!("rune.arc.system.screenAbout"),
            Access::Accessibility => t!("rune.arc.system.accessibilityAbout"),
            // Only Windows dictation records in this app: elsewhere Hex does.
            Access::Microphone if cfg!(windows) => t!("rune.arc.system.dictationAbout"),
            Access::Microphone => t!("rune.arc.system.microphoneAbout"),
            Access::Folders => t!("rune.arc.system.foldersAbout"),
            Access::Automation => t!("rune.arc.system.automationAbout"),
        }
    }
}

pub fn view<H: SettingsHost + 'static>(s: &H, p: &Pal) -> El {
    let rows = s
        .system_access()
        .into_iter()
        .map(|(access, granted)| crate::rows::setting_at(p, access.key(), access.title(), access.about(), control::<H>(p, access, granted), true))
        .collect();
    let body = col()
        .w_full()
        .gap(16.0)
        .child(crate::list(p, "access-list", rows))
        .child(crate::rows::about(p, t!("rune.arc.system.note")).w_full().wrap());
    page_with(p, "settings-access-page", header(p, t!("rune.arc.system"), t!("rune.arc.system.about")), body, true)
}

fn control<H: SettingsHost + 'static>(p: &Pal, access: Access, granted: Granted) -> El {
    let (label, variant) = match granted {
        Granted::Yes => {
            return row()
                .key("access-granted")
                .gap(6.0)
                .center_y()
                .child(icon(&ic::CHECK, 16.0).color(p.success))
                .child(text(t!("rune.arc.system.granted")).font(UI_MED).color(p.success));
        }
        Granted::No => (t!("rune.arc.system.allow"), ButtonVariant::Contrast),
        Granted::Unknown => (t!("rune.arc.system.open"), ButtonVariant::Neutral),
    };
    widgets::button(label, variant)
        .on_press(move |s: &mut H, tx: &mut Tx| s.request_system_access(access, tx))
        .build(&kit(p))
        .key(format!("{}-button", access.key()))
        .described_by("title")
}
