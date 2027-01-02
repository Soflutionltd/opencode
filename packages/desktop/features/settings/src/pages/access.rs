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
    /// Changing other apps, which updating one needs.
    Apps,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Granted {
    Yes,
    No,
    /// The system does not say. Its settings do.
    Unknown,
}

/// A command the user always allows.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Kept {
    pub id: String,
    pub command: String,
    pub project: String,
}

impl Access {
    const fn key(self) -> &'static str {
        match self {
            Access::Screen => "access-screen",
            Access::Accessibility => "access-accessibility",
            Access::Microphone => "access-microphone",
            Access::Folders => "access-folders",
            Access::Automation => "access-automation",
            Access::Apps => "access-apps",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Access::Screen => t!("rune.arc.system.screen"),
            Access::Accessibility => t!("rune.arc.system.accessibility"),
            Access::Microphone => t!("rune.arc.system.microphone"),
            Access::Folders => t!("rune.arc.system.folders"),
            Access::Automation => t!("rune.arc.system.automation"),
            Access::Apps => t!("rune.arc.system.apps"),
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
            Access::Apps => t!("rune.arc.system.appsAbout"),
        }
    }
}

pub fn view<H: SettingsHost + 'static>(s: &H, p: &Pal) -> El {
    let on = s.mac_apps();
    let granted = s.system_access();
    let row = |(access, granted): (Access, Granted)| crate::rows::setting_at(p, access.key(), access.title(), access.about(), control::<H>(p, access, granted), true);
    // What the use of apps needs shows with it.
    let (needed, others): (Vec<_>, Vec<_>) = granted.into_iter().partition(|(access, _)| on.is_some() && matches!(access, Access::Screen | Access::Accessibility));
    let apps = on.map(|on| apps(s, p, on, needed.into_iter().map(row).collect()));
    let others = crate::list(p, "access-list", others.into_iter().map(row).collect());
    let others = if apps.is_some() { crate::rows::section(p, t!("rune.arc.system.computer"), others) } else { others };
    let body = col()
        .w_full()
        .gap(32.0)
        .children(apps)
        .children(commands(s, p))
        .child(col().w_full().gap(16.0).child(others).child(crate::rows::about(p, t!("rune.arc.system.note")).w_full().wrap()));
    page_with(p, "settings-access-page", header(p, t!("rune.arc.system"), t!("rune.arc.system.about")), body, true)
}

/// The use of other apps by agents: the switch and what it needs, then the apps by their answer.
fn apps<H: SettingsHost + 'static>(s: &H, p: &Pal, on: bool, needed: Vec<El>) -> El {
    let toggle = crate::rows::switch(p, "mac-apps-switch", on).on_press(move |s: &mut H, tx: &mut Tx| s.set_mac_apps(!on, tx));
    let mut rows = vec![crate::rows::setting_at(p, "mac-apps", t!("rune.arc.macApps.allow"), t!("rune.arc.macApps.allowAbout"), toggle, true)];
    rows.extend(needed);
    let allowed: Vec<El> = s
        .mac_apps_allowed()
        .into_iter()
        .map(|(id, name)| {
            let own = id.clone();
            let withdraw = widgets::button(t!("rune.arc.macApps.withdraw"), ButtonVariant::Neutral)
                .on_press(move |s: &mut H, tx: &mut Tx| s.forget_mac_app(&own, tx))
                .build(&kit(p))
                .key("mac-app-withdraw")
                .described_by("title");
            let named = row().gap(12.0).center_y().children(s.mac_app_icon(&id)).child(text(name).key("title").font(UI_MED).color(p.text));
            row().key(format!("mac-app-{id}")).w_full().py(12.0).justify_between().center_y().child(named).child(withdraw)
        })
        .collect();
    let allowed = (!allowed.is_empty()).then(|| crate::rows::section(p, t!("rune.arc.macApps.always"), crate::list(p, "mac-apps-always", allowed)));
    let never = [
        ("mac-apps-secrets", t!("rune.arc.macApps.secrets"), t!("rune.arc.macApps.secretsAbout")),
        ("mac-apps-terminals", t!("rune.arc.macApps.terminals"), t!("rune.arc.macApps.terminalsAbout")),
        ("mac-apps-system", t!("rune.arc.macApps.system"), t!("rune.arc.macApps.systemAbout")),
    ];
    let never = never.into_iter().map(|(key, title, about)| crate::rows::setting_at(p, key, title, about, rune::el(), true)).collect();
    col()
        .w_full()
        .gap(32.0)
        .child(crate::rows::section(p, t!("rune.arc.macApps"), crate::list(p, "mac-apps-list", rows)))
        .children(allowed)
        .children(on.then(|| crate::rows::section(p, t!("rune.arc.macApps.never"), crate::list(p, "mac-apps-never", never))))
}

fn commands<H: SettingsHost + 'static>(s: &H, p: &Pal) -> Option<El> {
    let kept = s.commands_allowed().into_iter().map(|own| {
        let id = own.id.clone();
        let withdraw = widgets::button(t!("rune.arc.macApps.withdraw"), ButtonVariant::Neutral)
            .on_press(move |s: &mut H, tx: &mut Tx| s.forget_command(&id, tx))
            .build(&kit(p))
            .key("command-withdraw")
            .described_by("title");
        let named = col()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .child(text(own.command).key("title").font(UI_MED).color(p.text).max_lines(2).wrap_anywhere())
            .children((!own.project.is_empty()).then(|| crate::rows::about(p, &own.project)));
        row().key(format!("command-{}", own.id)).w_full().py(12.0).gap(16.0).center_y().child(named).child(withdraw)
    });
    let kept = kept.collect::<Vec<El>>();
    (!kept.is_empty()).then(|| crate::rows::section(p, t!("rune.arc.commands.always"), crate::list(p, "commands-always", kept)))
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
