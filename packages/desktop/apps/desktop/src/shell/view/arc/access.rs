//! Conversation grants, kept until the user changes them. The service can enforce restrictions,
//! but never approves from disk: a window that loaded the choice tells it, or replies. Once told,
//! the service goes on by itself, also when no window is left.
use super::*;
use opencode_kernel::{AppOverlays, KernelBuilder, OverlayRegistration, Slot};
use opencode_kit::model::Pending;
use opencode_ui::widgets::{self, DialogKind, DialogSize, Fit};
use rune_kit::ButtonVariant;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const PANEL: &str = "dialog.arc-access";
static SHIELD: rune::Icon = rune::Icon {
    name: "arc-shield",
    view: 14.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round"><path d="M7.264 1.561L11.035 3.028Q11.5 3.208 11.5 3.707L11.5 6.417Q11.5 10.362 7.299 12.401Q7 12.547 6.701 12.401Q2.5 10.362 2.5 6.417L2.5 3.707Q2.5 3.208 2.965 3.028L6.736 1.561Q7 1.458 7.264 1.561Z"/><path d="M5 7L6.056 7.704A0.729 0.729 0 0 0 6.916 7.667L9 6"/></g>"#,
};
static MODES: Slot<HashMap<String, Policy>> = Slot::new();
static PANEL_STATE: Slot<Option<Panel>> = Slot::new();

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Ask,
    Protected,
    #[default]
    Review,
    Full,
    Custom,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Rule {
    Allow,
    #[default]
    Ask,
    Deny,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Policy {
    #[serde(default)]
    revision: u64,
    mode: Mode,
    rules: [Rule; 4],
}

/// The revision of what applies until the user chooses, which the service knows too.
const STANDARD: u64 = 1;

impl Default for Policy {
    fn default() -> Self {
        Self { revision: STANDARD, mode: Mode::default(), rules: Default::default() }
    }
}

struct Panel {
    target: String,
    edit: Policy,
    page: Option<Mode>,
}

impl Mode {
    fn title(self) -> &'static str {
        match self {
            Self::Ask => t!("rune.arc.ask"),
            Self::Protected => tr("Protected commands", "Commandes protégées"),
            Self::Review => tr("Approve for me", "Approuver à ma place"),
            Self::Full => tr("Full access", "Accès complet"),
            Self::Custom => tr("Custom", "Personnalisé"),
        }
    }

    fn detail(self) -> &'static str {
        match self {
            Self::Ask => tr(
                "Review each request yourself.",
                "Validez vous-même les actions qui exigent un accord.",
            ),
            Self::Protected => tr(
                "Commands and edits run without asking, only in this project and without network. ArcCode asks for anything more.",
                "Commandes et modifications sans demander, dans ce projet uniquement et sans réseau. ArcCode demande pour tout le reste.",
            ),
            Self::Review => tr(
                "Edits of the project and usual commands run without asking. You decide on sensitive commands and anything outside the project.",
                "Modifications du projet et commandes courantes sans demander. Vous décidez pour les commandes sensibles et ce qui sort du projet.",
            ),
            Self::Full => tr(
                "Allow commands, network access and work outside the project.",
                "Autorisez les commandes, Internet et les actions hors du projet.",
            ),
            Self::Custom => tr(
                "Choose what to allow, ask about or deny.",
                "Choisissez les actions à autoriser, à confirmer ou à refuser.",
            ),
        }
    }
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&MODES);
    b.register_slot(&PANEL_STATE);
    b.register_overlay(
        OverlayRegistration::<App>::new(PANEL)
            .with_render(crate::overlays::layer::ACTION_DIALOG, dialog)
            .with_dismiss(close),
    );
}

fn key(s: &App) -> Option<&str> {
    projects::local(s)
        .then(|| crate::restore::draft_key_ref(&s.route))
        .flatten()
}

fn current(s: &App) -> Policy {
    key(s)
        .and_then(|id| s.kernel.slots.get(&MODES).get(id))
        .copied()
        .unwrap_or_default()
}

pub(crate) fn label(s: &App) -> &'static str {
    current(s).mode.title()
}

fn file(id: &str) -> std::io::Result<std::path::PathBuf> {
    if !id.starts_with("ses_")
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(folder()?.join("approvals").join(format!("{id}.json")))
}

/// ArcCode's own files on this computer.
pub(super) fn folder() -> std::io::Result<std::path::PathBuf> {
    let profile = match option_env!("OPENCODE_RUNE_BUILD_CHANNEL") {
        Some("local" | "dev") | None => "internal",
        _ => "assistant",
    };
    Ok(std::env::home_dir()
        .ok_or(std::io::ErrorKind::NotFound)?
        .join("Library/Application Support/ArcCode")
        .join(profile))
}

fn persist(id: &str, policy: Policy) -> std::io::Result<()> {
    store(&file(id)?, &serde_json::to_vec(&policy)?)
}

/// Replaces a private file in one step.
pub(super) fn store(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::fs;
    use std::io::Write;
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut folder = fs::DirBuilder::new();
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        folder.mode(0o700);
        options.mode(0o600);
    }
    folder.recursive(true).create(parent)?;
    let staging = parent.join(opencode_kit::client::session_id());
    let mut output = options.create_new(true).write(true).open(&staging)?;
    output.write_all(bytes)?;
    fs::rename(staging, path)
}

/// The open conversation shows the access it had before a restart.
pub(crate) fn restore(s: &mut App) -> bool {
    if !enabled() || !projects::local(s) {
        return false;
    }
    let Route::Session { id, .. } = &*s.route else {
        return false;
    };
    let id = id.clone();
    load(s, &id)
}

/// Reads a conversation's saved access once. An unreadable choice asks for every action.
fn load(s: &mut App, id: &str) -> bool {
    if !s.persists() || s.kernel.slots.untracked(&MODES).contains_key(id) {
        return false;
    }
    let saved = file(id)
        .and_then(std::fs::read)
        .and_then(|bytes| Ok(serde_json::from_slice::<Policy>(&bytes)?));
    let policy = match saved {
        Ok(policy) => policy,
        Err(err) => {
            if err.kind() != std::io::ErrorKind::NotFound {
                failure(s);
                Policy { revision: 0, mode: Mode::Ask, ..Policy::default() }
            } else {
                Policy::default()
            }
        }
    };
    s.kernel
        .slots
        .get_mut(&MODES)
        .insert(id.to_owned(), policy);
    true
}

fn failure(s: &mut App) {
    crate::status_toast::fail(
        s,
        t!("common.requestFailed"),
        tr(
            "Cannot access conversation permissions.",
            "Impossible d’accéder aux autorisations de cette conversation.",
        ),
    );
}

pub(crate) fn promote(s: &mut App, session: &str) -> bool {
    if !enabled() || !matches!(*s.route, Route::Draft(_)) || !projects::local(s) {
        return true;
    }
    let policy = current(s);
    if policy.revision == STANDARD {
        return true;
    }
    if s.persists() && persist(session, policy).is_err() {
        failure(s);
        return false;
    }
    s.kernel
        .slots
        .get_mut(&MODES)
        .insert(session.to_owned(), policy);
    true
}

/// Tells the service which access the user sees for a conversation.
pub(crate) fn tell(s: &App, id: &str) {
    if !enabled() || !s.persists() || !projects::local(s) {
        return;
    }
    let policy = s.kernel.slots.untracked(&MODES).get(id).copied().unwrap_or_default();
    let Ok(body) = serde_json::to_value(policy) else { return };
    // Nothing could be read: every action asks.
    if policy.revision == 0 {
        return;
    }
    let route = format!("/api/experimental/session/{id}/access");
    s.job_async(move |server| async move {
        // Without it, a window goes on answering.
        let sent = server.write("PUT", &route, Some(body)).await;
        Box::new(move |_: &mut App, _: &mut Tx| {
            if let Err(why) = sent {
                eprintln!("ArcCode: the access of a conversation was not told to the service: {why}");
            }
        }) as crate::jobs::Apply
    });
}

pub(crate) fn answer(s: &mut App, id: &str) {
    // Agents can resume after a restart before anyone opens their conversation.
    if let Some(session) = s.pending.iter().find(|p| p.id() == id).map(|p| p.session().to_owned()) {
        let root = s.root_of(&session).to_owned();
        load(s, &root);
        load(s, &session);
    }
    let Some(Pending::Permission {
        session,
        required: false,
        automation,
        review: Some(review),
        resources,
        ..
    }) = s.pending.iter().find(|request| request.id() == id)
    else {
        return;
    };
    let Some((revision, action)) = review.split_once(':') else {
        return;
    };
    // A subagent's request falls under what the chat that started it approves without asking.
    let modes = s.kernel.slots.untracked(&MODES);
    let own = modes.get(session).filter(|policy| policy.revision > STANDARD);
    let Some(policy) = own.or_else(|| {
        modes.get(s.root_of(session)).filter(|policy| matches!(policy.mode, Mode::Full | Mode::Protected | Mode::Review) || s.root_of(session) == session)
    }) else {
        return;
    };
    // It will run again when nobody watches: only full access covers that.
    if automation.is_some() && policy.mode != Mode::Full {
        return;
    }
    if policy.revision == 0 || revision.parse::<u64>().ok() != Some(policy.revision) {
        return;
    }
    let approve = match policy.mode {
        Mode::Ask => false,
        Mode::Full => true,
        // The service holds commands back itself. Edits of the project are what they could do anyway.
        Mode::Protected => action == "edit",
        Mode::Review => {
            // The service only sends ordinary edits and commands here.
            matches!(action, "edit" | "shell" | "mcp.discovery")
                || (action == "read"
                    && !resources.is_empty()
                    && resources.iter().all(|file| {
                        let lower = file.to_ascii_lowercase();
                        let stem = lower
                            .strip_suffix(".md")
                            .or_else(|| lower.strip_suffix(".txt"))
                            .unwrap_or(&lower);
                        matches!(stem, "readme" | "changelog" | "license")
                    }))
        }
        Mode::Custom => {
            (match action {
                "edit" => policy.rules[0],
                "shell" => policy.rules[1],
                "external_directory" => policy.rules[2],
                name if name.starts_with("mcp.") || name == "mcp" => policy.rules[3],
                _ => Rule::Ask,
            }) == Rule::Allow
        }
    };
    if approve {
        let holder = if own.is_some() { session.clone() } else { s.root_of(session).to_owned() };
        tell(s, &holder);
        s.reply_permission(id, "once");
    }
}

pub(crate) fn open(s: &mut App, tx: &mut Tx) {
    let Some(id) = key(s) else { return };
    let panel = Panel {
        target: id.to_owned(),
        edit: current(s),
        page: None,
    };
    *s.kernel.slots.get_mut(&PANEL_STATE) = Some(panel);
    s.on_overlay_opened(PANEL, None);
    tx.instant();
}

fn close(s: &mut App, tx: &mut Tx) {
    if s.kernel.slots.get_mut(&PANEL_STATE).take().is_some() {
        s.on_overlay_closed(PANEL);
        tx.instant();
    }
}

fn save(s: &mut App, tx: &mut Tx) {
    let Some(panel) = s.kernel.slots.get(&PANEL_STATE) else {
        return;
    };
    let id = panel.target.clone();
    let mut policy = panel.edit;
    policy.revision = crate::wall_ms().max(1) as u64;
    if key(s) != Some(id.as_str()) {
        close(s, tx);
        failure(s);
        return;
    }
    if s.persists() && matches!(*s.route, Route::Session { .. }) && persist(&id, policy).is_err() {
        failure(s);
        return;
    }
    s.kernel.slots.get_mut(&MODES).insert(id.clone(), policy);
    if matches!(*s.route, Route::Session { .. }) {
        tell(s, &id);
    }
    close(s, tx);
}

fn dialog(s: &App, cx: &mut Cx<App>) -> Vec<El> {
    let Some(panel) = s.kernel.slots.get(&PANEL_STATE) else {
        return vec![];
    };
    let p = &crate::palette::pal(s.dark(cx));
    let kit = &opencode_ui::palette::kit(p);
    let title = panel.page.map(Mode::title).unwrap_or(t!("rune.arc.access"));
    let mut card = widgets::dialog_card(p, DialogKind::Form)
        .key("arc-modes")
        .label_static(title)
        .padding(16.0)
        .gap(10.0)
        .modal_tx(true, close);
    let mut heading = row()
        .w_full()
        .center_y()
        .child(text(title).font(opencode_ui::dialog::TITLE).color(p.text))
        .child(spacer());
    if panel.page.is_none() {
        heading = heading.child(
            widgets::button(tr("Learn more", "En savoir plus"), ButtonVariant::Ghost)
                .on_press(|s: &mut App, tx: &mut Tx| {
                    close(s, tx);
                    guide::open(s, tx, 3)
                })
                .build(kit)
                .key("arc-learn"),
        );
    }
    card = card.child(heading);
    let mut content = col().w_full().gap(5.0).max_h(380.0);
    if panel.page.is_none() {
        // Only macOS holds commands back so far.
        let modes = [Mode::Ask, Mode::Protected, Mode::Review, Mode::Full, Mode::Custom];
        for mode in modes.into_iter().filter(|mode| *mode != Mode::Protected || cfg!(target_os = "macos")) {
            let ink = if mode == Mode::Full { p.danger } else { p.text };
            let active = panel.edit.mode == mode;
            content = content.child(
                row()
                    .key(mode.title())
                    .role("button")
                    .label_static(mode.title())
                    .w_full()
                    .padding(9.0)
                    .gap(9.0)
                    .center_y()
                    .radius(8.0)
                    .focus_inset(p)
                    .hover(p.hover)
                    .press(p.pressed)
                    .child(
                        icon(
                            match mode {
                                Mode::Ask => &ic::LOCK,
                                Mode::Protected => &SHIELD,
                                Mode::Review => &ic::CHECK,
                                Mode::Full => &ic::ARROW_UP,
                                Mode::Custom => &ic::SETTINGS_GEAR,
                            },
                            16.0,
                        )
                        .color(ink),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .gap(3.0)
                            .child(text(mode.title()).font(UI_MED).color(ink))
                            .child(
                                text(mode.detail())
                                    .font(UI_SMALL)
                                    .color(p.muted)
                                    .w_full()
                                    .wrap(),
                            ),
                    )
                    .children(active.then(|| icon(&ic::CHECK, 16.0).color(p.accent)))
                    .on_press(move |s: &mut App, tx: &mut Tx| {
                        let Some(form) = s.kernel.slots.get_mut(&PANEL_STATE) else {
                            return;
                        };
                        form.edit.mode = mode;
                        if matches!(mode, Mode::Full | Mode::Custom) {
                            form.page = Some(mode);
                            tx.instant();
                        } else {
                            save(s, tx)
                        }
                    }),
            );
        }
    } else {
        let full = panel.page == Some(Mode::Full);
        let description = if full {
            tr(
                "The agent can run commands, access the internet and change files outside this project without ever asking for approval, even to delete files or push code. Only use this for trusted work. Blocked actions stay blocked, and questions with several options still come to you.",
                "L’agent pourra exécuter des commandes, accéder à Internet et modifier des fichiers hors du projet sans jamais demander votre accord, même pour supprimer des fichiers ou pousser du code. Réservez ce mode à une tâche de confiance. Les actions interdites restent bloquées et les questions à choix vous sont toujours posées.",
            )
        } else {
            tr(
                "For this conversation only. Mandatory protections take precedence.",
                "Uniquement pour cette conversation. Les protections obligatoires restent prioritaires.",
            )
        };
        content = content.child(text(description).font(UI).color(p.text).w_full().wrap());
        if !full {
            for (index, name) in [
                tr("Edit files", "Modifier les fichiers"),
                tr("Run commands", "Exécuter des commandes"),
                tr("External folders", "Dossiers externes"),
                tr("MCP connectors", "Connecteurs MCP"),
            ]
            .into_iter()
            .enumerate()
            {
                let mut line = row()
                    .w_full()
                    .center_y()
                    .gap(3.0)
                    .child(text(name).font(UI).color(p.text).grow(1.0).shrink().wrap());
                for (choice, label) in [
                    (Rule::Allow, tr("Allow", "Autoriser")),
                    (Rule::Ask, tr("Ask", "Demander")),
                    (Rule::Deny, tr("Deny", "Refuser")),
                ] {
                    let style = if choice == panel.edit.rules[index] {
                        ButtonVariant::Contrast
                    } else {
                        ButtonVariant::Ghost
                    };
                    line = line.child(
                        widgets::button(label, style)
                            .on_press(move |s: &mut App, tx: &mut Tx| {
                                if let Some(form) = s.kernel.slots.get_mut(&PANEL_STATE) {
                                    form.edit.rules[index] = choice;
                                    tx.instant();
                                }
                            })
                            .build(kit)
                            .key(format!("arc-policy-{index}-{label}")),
                    );
                }
                content = content.child(line);
            }
        }
        let apply = if full {
            tr("Enable full access", "Activer l’accès complet")
        } else {
            t!("common.save")
        };
        content = content.child(
            row()
                .w_full()
                .gap(8.0)
                .child(spacer())
                .child(
                    widgets::button(t!("common.cancel"), ButtonVariant::Ghost)
                        .on_press(close)
                        .build(kit)
                        .key("arc-cancel"),
                )
                .child(
                    widgets::button(apply, ButtonVariant::Contrast)
                        .on_press(save)
                        .build(kit)
                        .key("arc-confirm"),
                ),
        );
    }
    widgets::sized_modal(
        "arc-access-dialog",
        p,
        DialogSize::Normal,
        Fit::Content,
        widgets::dialog_window(cx, s.effective_zoom()),
        card.child(opencode_ui::scroller::scroller("arc-choices").build::<App>(p, col().w_full().shrink().min_h(0.0), content)),
    )
}
