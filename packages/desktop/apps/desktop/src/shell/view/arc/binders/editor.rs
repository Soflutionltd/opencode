//! The dialog that names a project, or asks before one is deleted.
use super::*;
use opencode_kernel::{AppOverlays, OverlayRegistration};
use opencode_ui::widgets::{DialogKind, DialogSize, Fit};

const DIALOG: &str = "dialog.arc_binder";
const LONGEST: usize = 80;

pub(super) struct Editor {
    what: What,
    name: TextEdit,
}

enum What {
    /// With the chat to file in it at once.
    Create(Option<String>),
    Rename(String),
    Remove(String),
}

pub(super) fn register(b: &mut KernelBuilder<App>) {
    b.register_overlay(
        OverlayRegistration::<App>::new(DIALOG)
            .with_render(crate::overlays::layer::ACTION_DIALOG, dialog)
            .with_dismiss(close),
    );
}

pub(in super::super) fn create(s: &mut App, chat: Option<String>, tx: &mut Tx) {
    edit(s, What::Create(chat), "", tx);
}

pub(super) fn rename(s: &mut App, id: String, name: &str, tx: &mut Tx) {
    edit(s, What::Rename(id), name, tx);
}

pub(super) fn remove(s: &mut App, id: String, tx: &mut Tx) {
    edit(s, What::Remove(id), "", tx);
}

fn edit(s: &mut App, what: What, name: &str, tx: &mut Tx) {
    let mut name = TextEdit::new(name);
    name.focused = true;
    s.kernel.slots.get_mut(&SPACE).editor = Some(Editor { what, name });
    tx.instant();
    s.on_overlay_opened(DIALOG, None);
}

fn close(s: &mut App, tx: &mut Tx) {
    if s.kernel.slots.get_mut(&SPACE).editor.take().is_some() {
        tx.instant();
        s.on_overlay_closed(DIALOG);
    }
}

fn valid(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && name.chars().count() <= LONGEST && !name.chars().any(char::is_control)
}

fn submit(s: &mut App, tx: &mut Tx) {
    let Some(editor) = &s.kernel.slots.get(&SPACE).editor else { return };
    let name = editor.name.text.trim().to_owned();
    if !matches!(editor.what, What::Remove(_)) && !valid(&name) {
        return;
    }
    let (method, path, body) = match &editor.what {
        What::Create(chat) => ("POST", String::new(), json!({"name":name,"sessionID":chat})),
        What::Rename(id) => ("PATCH", format!("/{id}"), json!({"name":name})),
        What::Remove(id) => ("DELETE", format!("/{id}"), json!({})),
    };
    close(s, tx);
    send(s, method, &path, body);
}

fn dialog(s: &App, cx: &mut Cx<App>) -> Vec<El> {
    let Some(editor) = &s.kernel.slots.get(&SPACE).editor else { return vec![] };
    let p = &crate::palette::pal(s.dark(cx));
    let kit = &opencode_ui::palette::kit(p);
    let (title, confirm) = match &editor.what {
        What::Create(_) => (t!("rune.arc.newProject"), tr("Create", "Créer")),
        What::Rename(_) => (tr("Edit details", "Modifier les détails"), t!("common.save")),
        What::Remove(_) => (tr("Delete this project?", "Supprimer ce projet ?"), t!("common.delete")),
    };
    let removing = matches!(editor.what, What::Remove(_));
    let inside = if let What::Remove(id) = &editor.what {
        let name = binder(s, id).map(|own| own.name.as_str()).unwrap_or_default();
        let words = match opencode_i18n::locale().id() {
            "fr" => format!("« {name} » disparaît. Ses chats retournent dans la liste, rien n’est effacé."),
            _ => format!("“{name}” goes away. Its chats return to the list; nothing in them is deleted."),
        };
        text(words).font(UI).color(p.muted).w_full().wrap()
    } else {
        TextInput::new(&editor.name)
            .large()
            .width(None)
            .label(t!("rune.arc.projectName"))
            .placeholder(t!("rune.arc.projectName"))
            .selection_style(p.field_selection)
            .on_edit_opt(|s: &mut App| s.kernel.slots.get_mut(&SPACE).editor.as_mut().map(|own| &mut own.name))
            .on_submit(submit)
            .build(kit)
            .key("arc-binder-name")
            .autofocus()
    };
    let cancel = widgets::button(t!("common.cancel"), ButtonVariant::Ghost).on_press(close).build(kit).key("arc-binder-cancel");
    let submit = widgets::button(confirm, if removing { ButtonVariant::Danger } else { ButtonVariant::Contrast })
        .disabled(!removing && !valid(&editor.name.text))
        .on_press(submit)
        .build(kit)
        .key("arc-binder-save");
    let card = widgets::dialog_card(p, DialogKind::Form)
        .role("dialog")
        .label_static(title)
        .key("arc-binder-card")
        .padding(18.0)
        .gap(12.0)
        .modal_tx(true, close)
        .child(text(title).font(opencode_ui::dialog::TITLE).color(p.text))
        .child(inside)
        .child(row().w_full().gap(8.0).child(spacer()).child(cancel).child(submit));
    widgets::sized_modal("arc-binder", p, DialogSize::Normal, Fit::Content, widgets::dialog_window(cx, s.effective_zoom()), card)
}
