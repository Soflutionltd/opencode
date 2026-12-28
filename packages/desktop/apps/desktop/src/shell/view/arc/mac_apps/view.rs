//! What the user sees of an app in use: the request, then the strip over the composer.
use super::*;
use rune::{Image, SurfaceFit};
use std::cell::RefCell;
use std::collections::HashMap;
use window_capture_macos::control::{Action, Place};

/// The request, as the service keeps it. It shows in the place of every other question.
pub(super) fn form(id: &str, app: &Target) -> Value {
    let name = &app.name;
    let option = |value: &str, label: &str, about: &str| json!({ "value": value, "label": label, "description": about });
    json!({
        "id": id,
        "title": name,
        "metadata": { "kind": "mac-app", "app": app.id },
        "fields": [{
            "key": FIELD,
            "type": "string",
            "required": true,
            "custom": false,
            "title": name,
            "description": format!(
                "**{} {name}{}**  \n{}",
                tr("Use", "Utiliser"),
                tr("?", " ?"),
                tr("See its window, click and type in it. Other apps stay out of sight.", "Voir sa fenêtre, cliquer et écrire dedans. Les autres apps restent invisibles.")
            ),
            "options": [
                option("session", tr("For this conversation", "Pour cette conversation"), ""),
                option("always", tr("Always", "Toujours"), tr("Withdraw it in Settings › Permissions", "Se retire dans Réglages › Autorisations")),
                option("no", tr("Don't allow", "Refuser"), ""),
            ],
        }],
    })
}

/// The icon of an app, at the size asked for.
pub(crate) fn icon_of(s: &App, path: &std::path::Path, side: f32) -> El {
    thread_local! {
        static ICONS: RefCell<HashMap<(PathBuf, u32), Image>> = RefCell::new(HashMap::new());
    }
    let scale = opencode_ui::scroller::device_scale().max(1.0);
    let key = (path.to_owned(), (side * scale).round() as u32);
    let image = ICONS.with_borrow_mut(|icons| {
        icons.entry(key).or_insert_with(|| s.composer_ext.attach.store.image_cache().app_icon_scaled(path, side, scale)).clone()
    });
    el().size(side, side).pixels_fit(image.pixels(), SurfaceFit::Fit).a11y_hidden()
}

/// Beside the request of an app.
pub(crate) fn form_icon(s: &App, form: &str) -> Option<El> {
    let path = state().asked.iter().find(|own| own.form == form).map(|own| own.app.path.clone())?;
    Some(icon_of(s, &path, 36.0))
}

fn quoted(words: &str) -> String {
    let line = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = line.chars().take(48).collect();
    let more = if short.len() < line.len() { "…" } else { "" };
    format!("{}{short}{more}{}", tr("“", "« "), tr("”", " »"))
}

pub(super) fn doing(action: &Action, called: impl Fn(usize) -> Option<String>) -> String {
    let named = |place: &Place| match place {
        Place::Element(number) => called(*number).map(|name| format!(" {} {}", tr("on", "sur"), quoted(&name))),
        Place::At(..) => None,
    };
    match action {
        Action::Click { place, .. } => format!("{}{}", tr("Clicks", "Clique"), named(place).unwrap_or_default()),
        Action::Type { text, .. } => format!("{} {}", tr("Types", "Écrit"), quoted(text)),
        Action::Keys(chord) => format!("{} {}", tr("Presses", "Appuie sur"), chord.trim()),
        Action::Menu(path) => format!("{} {}", tr("Menu", "Menu"), path.join(" › ")),
        Action::Scroll { .. } => tr("Scrolls", "Fait défiler").to_owned(),
        Action::Wait(_) => tr("Waits for the app", "Attend l’app").to_owned(),
    }
}

/// Changes with what [`tray`] shows for `session`; `None` while it uses no app.
pub(crate) fn dock_stamp(s: &App, session: &str) -> Option<u64> {
    let state = state();
    let used = state.uses.iter().any(|own| own.session == session) && s.busy(session);
    used.then_some(state.version)
}

/// Over the composer, while an app is in use.
pub(crate) fn tray(s: &App, p: &Pal, session: &str) -> Option<El> {
    let (app, doing) = state().uses.iter().rfind(|own| own.session == session).map(|own| (own.app.clone(), own.doing.clone()))?;
    let title = format!("{} {}", tr("Uses", "Utilise"), app.name);
    let label = format!("{title}   {doing}");
    let action = |key: &str, name: &str, contrast: bool| crate::go_limit::small_button(p, key.to_owned(), name.to_owned(), contrast);
    let session = session.to_owned();
    let shown = app.clone();
    Some(
        row()
            .key("arc-mac-app")
            .role("status")
            .label(label.clone())
            .w_full()
            .max_w(opencode_ui::style::dock_w())
            .mb(-12.0)
            .pl(12.0)
            .pr(6.0)
            .pt(6.0)
            .pb(18.0)
            .gap(10.0)
            .radius(10.0)
            .fill(p.bg_base)
            .box_shadow(Pal::ring_in(p.border))
            .center_y()
            .child(icon_of(s, &app.path, 22.0))
            .child(
                text(label)
                    .font(UI)
                    .color(p.muted)
                    .spans(vec![rune::Span::new(0, title.len()).weight(530.0).color(p.text)])
                    .truncate_fade()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(action("arc-mac-app-show", tr("Show the app", "Voir l’app"), false).on_press(move |s: &mut App, tx: &mut Tx| {
                if let Err(why) = apps::show(&shown) {
                    crate::status_toast::fail(s, tr("The app didn't open", "L’app ne s’est pas ouverte"), why);
                    tx.instant();
                }
            }))
            .child(
                action("arc-mac-app-stop", tr("Stop", "Arrêter"), true)
                    .help(tr("Stop, from any app: ⌃⌥Esc", "Arrêter, depuis n’importe quelle app : ⌃⌥Échap"))
                    .on_press(move |s: &mut App, tx: &mut Tx| stop(s, &session, tx)),
            ),
    )
}
