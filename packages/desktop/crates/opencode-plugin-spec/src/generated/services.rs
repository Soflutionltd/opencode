//! Static service, method, signal, and field descriptors for every contract service.
//! Generated from crates/opencode-plugin-spec/contract.json by `cargo run -p opencode-plugin-spec -- --write`. Do not edit.

use crate::{Capability, FieldSpec, Half, MethodSpec, ParamSpec, ServiceName, ServiceSpec, SignalSpec};

mod part_1;
pub use part_1::*;

mod part_2;
pub use part_2::*;

impl ServiceName {
    /// Static contract descriptor for this service.
    pub fn spec(self) -> &'static ServiceSpec {
        match self {
            Self::Sessions => &SESSIONS_SERVICE,
            Self::Models => &MODELS_SERVICE,
            Self::Server => &SERVER_SERVICE,
            Self::Servers => &SERVERS_SERVICE,
            Self::Http => &HTTP_SERVICE,
            Self::Process => &PROCESS_SERVICE,
            Self::Store => &STORE_SERVICE,
            Self::Contracts => &CONTRACTS_SERVICE,
            Self::Console => &CONSOLE_SERVICE,
            Self::Toast => &TOAST_SERVICE,
            Self::Popover => &POPOVER_SERVICE,
            Self::Dialog => &DIALOG_SERVICE,
            Self::Tabs => &TABS_SERVICE,
            Self::Menu => &MENU_SERVICE,
            Self::Layout => &LAYOUT_SERVICE,
            Self::Links => &LINKS_SERVICE,
            Self::Commands => &COMMANDS_SERVICE,
            Self::Theme => &THEME_SERVICE,
            Self::App => &APP_SERVICE,
            Self::System => &SYSTEM_SERVICE,
            Self::Notifications => &NOTIFICATIONS_SERVICE,
            Self::Workspace => &WORKSPACE_SERVICE,
            Self::Diff => &DIFF_SERVICE,
            Self::Terminal => &TERMINAL_SERVICE,
            Self::Browser => &BROWSER_SERVICE,
            Self::Composer => &COMPOSER_SERVICE,
            Self::Office => &OFFICE_SERVICE,
            Self::Updater => &UPDATER_SERVICE,
            Self::Diagnostics => &DIAGNOSTICS_SERVICE,
            Self::Power => &POWER_SERVICE,
            Self::Qr => &QR_SERVICE,
            Self::Askpass => &ASKPASS_SERVICE,
            Self::Images => &IMAGES_SERVICE,
            Self::Video => &VIDEO_SERVICE,
            Self::Audio => &AUDIO_SERVICE,
            Self::I18n => &I18N_SERVICE,
            Self::WebSocket => &WEB_SOCKET_SERVICE,
            Self::Plugins => &PLUGINS_SERVICE,
            Self::Embeds => &EMBEDS_SERVICE,
            Self::Windows => &WINDOWS_SERVICE,
            Self::Timeline => &TIMELINE_SERVICE,
            Self::Comments => &COMMENTS_SERVICE,
            Self::Shaders => &SHADERS_SERVICE,
            Self::Secrets => &SECRETS_SERVICE,
        }
    }

    /// Returns the canonical contract error when this service is requested in a disallowed `half`.
    /// Checks `ServiceName::halves()` directly so callers do not pull unused `*_SERVICE` tables into the binary.
    pub fn check_half(self, half: Half) -> Result<(), String> {
        if self.halves().contains(&half) {
            Ok(())
        } else {
            Err(crate::service_half_error(self.as_str(), half))
        }
    }

    /// Static signal property names available on this service in `half`.
    pub fn signals_for(self, half: Half) -> &'static [&'static str] {
        match self {
            Self::Sessions => &["Changed", "RoutedChanged"],
            Self::Models => &["Changed"],
            Self::Server => &["Connected"],
            Self::Servers => &["Changed"],
            Self::Http => &[],
            Self::Process => &[],
            Self::Store => &[],
            Self::Contracts => &[],
            Self::Console => &[],
            Self::Toast => &[],
            Self::Popover => &[],
            Self::Dialog => &[],
            Self::Tabs => match half {
                Half::Window => &["Changed"],
                Half::App => &[],
            },
            Self::Menu => &[],
            Self::Layout => &[],
            Self::Links => &[],
            Self::Commands => &[],
            Self::Theme => &["Changed"],
            Self::App => match half {
                Half::Window => &["LocaleChanged", "ReducedMotionChanged", "HostWindowClosed", "RouteChanged", "VisibilityChanged"],
                Half::App => &["LocaleChanged", "ReducedMotionChanged", "BeforeQuit", "HostWindowClosed"],
            },
            Self::System => &[],
            Self::Notifications => &[],
            Self::Workspace => &["FileChanged", "Removed"],
            Self::Diff => match half {
                Half::Window => &["Changed"],
                Half::App => &[],
            },
            Self::Terminal => &[],
            Self::Browser => match half {
                Half::Window => &["Changed", "Picked"],
                Half::App => &[],
            },
            Self::Composer => match half {
                Half::Window => &["PickerChanged", "TextChanged", "FocusChanged", "Submitted"],
                Half::App => &[],
            },
            Self::Office => &[],
            Self::Updater => &["StateChanged"],
            Self::Diagnostics => &[],
            Self::Power => &[],
            Self::Qr => &[],
            Self::Askpass => &[],
            Self::Images => &[],
            Self::Video => match half {
                Half::Window => &["Changed"],
                Half::App => &[],
            },
            Self::Audio => &[],
            Self::I18n => &["Changed"],
            Self::WebSocket => &[],
            Self::Plugins => &[],
            Self::Embeds => match half {
                Half::Window => &["Changed", "Message"],
                Half::App => &[],
            },
            Self::Windows => match half {
                Half::Window => &["Changed"],
                Half::App => &[],
            },
            Self::Timeline => match half {
                Half::Window => &["Changed", "ActiveMessageChanged"],
                Half::App => &[],
            },
            Self::Comments => match half {
                Half::Window => &["Changed"],
                Half::App => &[],
            },
            Self::Shaders => &[],
            Self::Secrets => &[],
        }
    }

    /// Capability declared in `contract.json` for acquiring this service, if any.
    pub fn required_capability(self) -> Option<Capability> {
        match self {
            Self::Http => Some(Capability::Network),
            Self::Process => Some(Capability::Process),
            Self::Terminal => Some(Capability::Terminal),
            Self::Browser => Some(Capability::Embeds),
            Self::Power => Some(Capability::Power),
            Self::Askpass => Some(Capability::Process),
            Self::WebSocket => Some(Capability::Network),
            Self::Embeds => Some(Capability::Embeds),
            Self::Windows => Some(Capability::Windows),
            Self::Secrets => Some(Capability::Secrets),
            _ => None,
        }
    }

    /// Whether acquiring this service requires a built-in/privileged plugin tier.
    pub fn requires_builtin_tier(self) -> bool {
        matches!(self, Self::Updater)
    }

    /// Static read-only field property names on this service.
    pub fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Sessions => &[],
            Self::Models => &[],
            Self::Server => &[],
            Self::Servers => &[],
            Self::Http => &[],
            Self::Process => &[],
            Self::Store => &[],
            Self::Contracts => &[],
            Self::Console => &[],
            Self::Toast => &[],
            Self::Popover => &[],
            Self::Dialog => &[],
            Self::Tabs => &[],
            Self::Menu => &[],
            Self::Layout => &[],
            Self::Links => &[],
            Self::Commands => &[],
            Self::Theme => &[],
            Self::App => &["Version", "Channel", "Platform", "Commit", "BetaNotes"],
            Self::System => &[],
            Self::Notifications => &[],
            Self::Workspace => &[],
            Self::Diff => &[],
            Self::Terminal => &[],
            Self::Browser => &[],
            Self::Composer => &[],
            Self::Office => &[],
            Self::Updater => &[],
            Self::Diagnostics => &[],
            Self::Power => &[],
            Self::Qr => &[],
            Self::Askpass => &[],
            Self::Images => &[],
            Self::Video => &[],
            Self::Audio => &[],
            Self::I18n => &[],
            Self::WebSocket => &[],
            Self::Plugins => &[],
            Self::Embeds => &[],
            Self::Windows => &[],
            Self::Timeline => &[],
            Self::Comments => &[],
            Self::Shaders => &[],
            Self::Secrets => &[],
        }
    }
}
