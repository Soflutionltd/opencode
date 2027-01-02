//! What the operating system lets the app do, for Settings › Permissions. Reading a status never
//! prompts: only [`request`] does.

use super::*;
use crate::settings::pages::access::{Access, Granted};

/// Whether this system has permissions to show.
pub(crate) const LISTED: bool = cfg!(any(target_os = "macos", target_os = "windows"));

#[cfg(target_os = "macos")]
pub(crate) use mac::{open_voices, request, statuses};

#[cfg(target_os = "windows")]
pub(crate) fn statuses() -> Vec<(Access, Granted)> {
    vec![(Access::Microphone, Granted::Unknown)]
}

#[cfg(target_os = "windows")]
pub(crate) fn request(s: &mut App, _: Access, _: &mut Tx) {
    if let Err(error) = rune::privacy::open_system_settings(rune::privacy::SystemSettingsPane::Microphone) {
        crate::status_toast::fail(s, t!("rune.arc.system.failed"), error.to_string());
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn statuses() -> Vec<(Access, Granted)> {
    Vec::new()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn request(_: &mut App, _: Access, _: &mut Tx) {}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::Cell;
    use std::time::{Duration, Instant};

    use rune::privacy::{self, Permission, PermissionStatus};

    use super::*;

    const STORE: &str = "arc.live";
    /// macOS has no silent check for folders, so a granted answer is remembered, then rechecked.
    const FOLDERS: &str = "system.folders.v1";
    const FRESH: Duration = Duration::from_secs(1);

    thread_local! {
        static LAST: Cell<Option<(Instant, [Granted; 4])>> = const { Cell::new(None) };
    }

    pub(crate) fn statuses() -> Vec<(Access, Granted)> {
        let now = Instant::now();
        let known = LAST.get().filter(|(at, _)| now.duration_since(*at) < FRESH).map(|(_, known)| known);
        let [screen, text, mic, folders] = known.unwrap_or_else(|| {
            let read = [
                granted(privacy::status(Permission::ScreenRecording) == PermissionStatus::Granted),
                granted(privacy::status(Permission::Accessibility) == PermissionStatus::Granted),
                granted(privacy::status(Permission::Microphone) == PermissionStatus::Granted),
                granted(crate::storage::text(STORE, FOLDERS).is_some() && folders_open()),
            ];
            LAST.set(Some((now, read)));
            read
        });
        vec![
            (Access::Screen, screen),
            (Access::Accessibility, text),
            (Access::Microphone, mic),
            (Access::Folders, folders),
            (Access::Automation, Granted::Unknown),
            (Access::Apps, Granted::Unknown),
        ]
    }

    const fn granted(yes: bool) -> Granted {
        if yes { Granted::Yes } else { Granted::No }
    }

    /// Whether the three folders open. Prompts for each one macOS has not asked about yet.
    fn folders_open() -> bool {
        let Some(home) = std::env::home_dir() else { return false };
        ["Desktop", "Documents", "Downloads"].iter().all(|name| match std::fs::read_dir(home.join(name)) {
            Ok(_) => true,
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        })
    }

    pub(crate) fn request(s: &mut App, access: Access, _: &mut Tx) {
        LAST.set(None);
        match access {
            Access::Screen => ask_once(s, Permission::ScreenRecording, "system.screen.v1"),
            Access::Accessibility => ask_once(s, Permission::Accessibility, "system.accessibility.v1"),
            Access::Microphone => {
                if privacy::status(Permission::Microphone) != PermissionStatus::NotDetermined {
                    return open_settings(s, Permission::Microphone);
                }
                let app = s.app_handle();
                privacy::request(Permission::Microphone, move |_| refresh(app));
            }
            Access::Folders => {
                let app = s.app_handle();
                let asking = std::thread::Builder::new().name("folder-access".into()).spawn(move || {
                    if folders_open() {
                        crate::storage::set_json(STORE, FOLDERS, &serde_json::Value::Bool(true));
                    } else {
                        open_pane("Privacy_FilesAndFolders");
                    }
                    refresh(app);
                });
                if let Err(error) = asking {
                    crate::status_toast::fail(s, t!("rune.arc.system.failed"), error.to_string());
                }
            }
            Access::Automation => open_pane("Privacy_Automation"),
            Access::Apps => open_pane("Privacy_AppBundles"),
        }
    }

    /// macOS shows these two requests once. After that only its settings can grant them.
    fn ask_once(s: &mut App, permission: Permission, asked: &str) {
        if crate::storage::text(STORE, asked).is_some() {
            return open_settings(s, permission);
        }
        crate::storage::set_json(STORE, asked, &serde_json::Value::Bool(true));
        privacy::request(permission, |_| {});
    }

    fn open_settings(s: &mut App, permission: Permission) {
        if let Err(error) = privacy::open_privacy_settings(permission) {
            crate::status_toast::fail(s, t!("rune.arc.system.failed"), error.to_string());
        }
    }

    fn open_pane(pane: &str) {
        open_page(&format!("com.apple.preference.security?{pane}"));
    }

    /// Where macOS keeps its voices.
    pub(crate) fn open_voices() {
        open_page("com.apple.Accessibility-Settings.extension?SpokenContent");
    }

    fn open_page(page: &str) {
        let page = format!("x-apple.systempreferences:{page}");
        if harness_log::record("openSettings", &[("url", &page)]) {
            return;
        }
        std::process::Command::new("/usr/bin/open").arg(page).spawn().ok();
    }

    fn refresh(app: Option<rune::AppHandle<App>>) {
        if let Some(app) = app {
            app.update(|_, _| LAST.set(None));
        }
    }
}

#[cfg(target_os = "macos")]
rune_register::register!(crate::scenes::SCENE_LIST: crate::scenes::Scene = [
    ("arc-system", |s| {
        use rune::privacy::{Permission, PermissionStatus, set_headless_status};
        set_headless_status(Permission::ScreenRecording, PermissionStatus::Granted);
        set_headless_status(Permission::Accessibility, PermissionStatus::Denied);
        set_headless_status(Permission::Microphone, PermissionStatus::NotDetermined);
        crate::open_scene(s);
        s.finish_stream();
        s.open_settings();
        s.kernel.slots.get_mut(&crate::settings::SETTINGS_PAGES).page = Page::Access;
    }),
]);
