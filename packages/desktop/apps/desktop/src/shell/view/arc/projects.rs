//! Named local collections only affect navigation. The server still sees one real
//! checkout per session, including for permissions, memory and file operations.
use super::*;
use crate::projects::ProjectsHost;
use opencode_kernel::{AppOverlays, KernelBuilder, OverlayRegistration, Slot};
use opencode_kit::{path, servers::ServerKey};
use opencode_ui::widgets::{self, DialogKind, DialogSize, Fit};
use rune::{FileDialogOptions, TextEdit};
use rune_kit::{ButtonVariant, TextInput};
use std::rc::Rc;

const DIALOG: &str = "dialog.arc_project";
const STORE: &str = "opencode.global.dat";
const KEY: &str = "arc.project-folders.v1";
static EDITOR: Slot<Option<Editor>> = Slot::new();
static GROUPS: Slot<Rc<Vec<Group>>> = Slot::new();

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Group {
    pub id: String,
    pub name: String,
    pub folders: Vec<String>,
}

struct Editor {
    original: Option<String>,
    name: TextEdit,
    folders: Vec<String>,
    error: Option<String>,
}

pub(crate) fn register(builder: &mut KernelBuilder<App>) {
    builder.register_slot(&EDITOR);
    builder.register_slot(&GROUPS);
    builder.register_overlay(
        OverlayRegistration::<App>::new(DIALOG)
            .with_render(crate::overlays::layer::ACTION_DIALOG, dialog)
            .with_dismiss(close),
    );
}

pub(crate) fn load(s: &mut App) {
    if !enabled() {
        return;
    }
    let Some(raw) = crate::storage::text(STORE, KEY) else {
        return;
    };
    match serde_json::from_str::<Vec<Group>>(&raw) {
        Ok(groups) => *s.kernel.slots.get_mut(&GROUPS) = Rc::new(groups),
        Err(_) => {
            crate::status_toast::fail(s, t!("common.requestFailed"), t!("rune.arc.groupReadError"))
        }
    }
}

pub(crate) fn groups(s: &App) -> &Rc<Vec<Group>> {
    s.kernel.slots.get(&GROUPS)
}

pub(crate) fn stamp(s: &App) -> u64 {
    s.kernel.slots.version(&GROUPS)
}

pub(crate) fn local(s: &App) -> bool {
    enabled() && crate::servers::runtime::active(s).is_sidecar()
}

pub(crate) fn find<'a>(groups: &'a [Group], dir: &str) -> Option<&'a Group> {
    groups.iter().find(|group| {
        group
            .folders
            .iter()
            .any(|folder| folder == dir || path::same_directory(folder, dir))
    })
}

/// Keep the shortest distinguishing path, even for nested roots with identical names.
pub(crate) fn label<'a>(folders: &[String], dir: &'a str) -> &'a str {
    for (index, _) in dir.rmatch_indices('/') {
        let suffix = &dir[index..];
        if suffix.len() > 1
            && !folders
                .iter()
                .any(|other| other != dir && other.ends_with(suffix))
        {
            return &dir[index + 1..];
        }
    }
    dir
}

pub(crate) fn create(s: &mut App, tx: &mut Tx) {
    if !local(s) {
        return s.open_project_dialog(tx);
    }
    edit(s, None, tx);
}

pub(crate) fn edit(s: &mut App, group: Option<Group>, tx: &mut Tx) {
    if !local(s) {
        return;
    }
    crate::projects::before_open_project_dialog_impl(s);
    let mut name = TextEdit::new(group.as_ref().map_or("", |g| g.name.as_str()));
    name.focused = true;
    *s.kernel.slots.get_mut(&EDITOR) = Some(Editor {
        original: group
            .as_ref()
            .filter(|group| !group.id.is_empty())
            .map(|g| g.id.clone()),
        name,
        folders: group.map_or_else(Vec::new, |g| g.folders),
        error: None,
    });
    tx.instant();
    s.on_overlay_opened(DIALOG, None);
}

fn close(s: &mut App, tx: &mut Tx) {
    if s.kernel.slots.get_mut(&EDITOR).take().is_some() {
        tx.instant();
        s.on_overlay_closed(DIALOG);
    }
}

fn add_folder(s: &mut App, tx: &mut Tx) {
    let Some(form) = s.kernel.slots.get(&EDITOR) else {
        return;
    };
    let options = FileDialogOptions {
        title: t!("rune.arc.addFolder").into(),
        directory: form.folders.last().map(Into::into),
        ..Default::default()
    };
    tx.open_folder(options, |s: &mut App, picked, tx| {
        tx.instant();
        let dir = match picked {
            Ok(Some(dir)) => dir,
            Ok(None) => return,
            Err(error) => {
                return crate::status_toast::fail(
                    s,
                    t!("rune.status.folderPickerFailed"),
                    error.to_string(),
                );
            }
        };
        let Some(form) = s.kernel.slots.get_mut(&EDITOR).as_mut() else {
            return;
        };
        let dir = dir.canonicalize();
        let Some(dir) = dir
            .as_ref()
            .ok()
            .and_then(|path| path.to_str())
            .filter(|dir| !path::is_scratch(dir))
        else {
            form.error = Some(t!("rune.arc.invalidFolder").into());
            return;
        };
        if form
            .folders
            .iter()
            .any(|item| path::same_directory(item, dir))
        {
            form.error = Some(t!("rune.arc.duplicateFolder").into());
            return;
        }
        form.folders.push(dir.to_owned());
        form.error = None;
    });
}

pub(crate) fn current(s: &App) -> bool {
    match crate::storage::text(STORE, KEY) {
        Some(raw) => {
            serde_json::from_str::<Vec<Group>>(&raw).is_ok_and(|stored| stored == **groups(s))
        }
        None => groups(s).is_empty(),
    }
}

fn save(s: &mut App, tx: &mut Tx) {
    let Some(form) = s.kernel.slots.get(&EDITOR) else {
        return;
    };
    let (original, name, folders) = (form.original.clone(), form.name.text.clone(), form.folders.clone());
    match store(s, original.as_deref(), &name, folders) {
        Ok(group) => {
            close(s, tx);
            if original.is_none() && let Some(dir) = group.folders.first() {
                select(s, dir.clone(), tx);
            }
        }
        Err(error) => {
            if let Some(form) = s.kernel.slots.get_mut(&EDITOR) {
                form.error = Some(error.into());
            }
        }
    }
}

/// Creates a project, or changes project `original`. Without folders an existing project is ungrouped.
pub(crate) fn store(
    s: &mut App,
    original: Option<&str>,
    name: &str,
    folders: Vec<String>,
) -> Result<Group, &'static str> {
    let name = name.trim().to_owned();
    let mut next = groups(s).as_ref().clone();
    let ungroup = original.is_some() && folders.is_empty();
    let other = |group: &&Group| Some(group.id.as_str()) != original;
    let error = if !local(s) || !current(s) {
        Some(t!("rune.arc.groupReadError"))
    } else if ungroup {
        None
    } else if name.is_empty()
        || name.chars().count() > 80
        || name.chars().any(char::is_control)
        || folders.is_empty()
    {
        Some(t!("rune.arc.groupRequired"))
    } else if next
        .iter()
        .filter(other)
        .any(|g| g.name.to_lowercase() == name.to_lowercase())
    {
        Some(t!("rune.arc.duplicateName"))
    } else if next.iter().filter(other).any(|g| {
        folders
            .iter()
            .any(|dir| find(std::slice::from_ref(g), dir).is_some())
    }) {
        Some(t!("rune.arc.duplicateFolder"))
    } else if folders
        .iter()
        .any(|dir| !std::path::Path::new(dir).is_dir() || path::is_scratch(dir))
    {
        Some(t!("rune.arc.invalidFolder"))
    } else {
        None
    };
    if let Some(error) = error {
        return Err(error);
    }
    let id = original.map_or_else(
        || format!("arc-folders-{}-{}", opencode_kernel::AppEnv::now_ms(s), next.len()),
        str::to_owned,
    );
    let group = Group { id, name, folders };
    if ungroup {
        next.retain(|g| g.id != group.id);
    } else if original.is_none() {
        next.push(group.clone());
    } else {
        let slot = next.iter_mut().find(|g| g.id == group.id);
        *slot.ok_or(t!("rune.arc.groupReadError"))? = group.clone();
    }
    let encoded = serde_json::to_string(&next).map_err(|_| t!("rune.settings.project.saveFailed"))?;
    crate::storage::set(STORE, KEY, encoded);
    *s.kernel.slots.get_mut(&GROUPS) = Rc::new(next);
    if ungroup {
        let key = pin_key(&ServerKey::sidecar(), &group.id);
        if crate::tabs::sections::state(s).pinned_groups.contains(&key) {
            crate::tabs::sections::sessions::toggle_project_pin(s, key);
        }
    }
    Ok(group)
}

/// A project's key among the pinned ones: its own id, or its group's.
pub(crate) fn pin_key(server: &ServerKey, id: &str) -> String {
    format!("project:{}\0{id}", server.as_str())
}

pub(crate) fn select(s: &mut App, dir: String, tx: &mut Tx) {
    if !current(s) {
        return crate::status_toast::fail(
            s,
            t!("common.requestFailed"),
            t!("rune.arc.groupReadError"),
        );
    }
    if !local(s) || find(groups(s), &dir).is_none() || !std::path::Path::new(&dir).is_dir() {
        return crate::status_toast::fail(
            s,
            t!("common.requestFailed"),
            t!("rune.arc.invalidFolder"),
        );
    }
    if s.can_write() {
        s.open_project_dir(&dir, false, tx);
    }
    s.open_draft_in(&ServerKey::sidecar(), &dir, tx);
    if s.draft_dir() != dir || s.draft_creates() {
        s.set_draft_dir(dir);
    }
}

pub(crate) fn folder_button(p: &Pal, group: &Group, dir: &str) -> El {
    let group = group.clone();
    let current = dir.to_owned();
    let title = label(&group.folders, dir).to_owned();
    button(p, "arc-folder", t!("rune.arc.folders"))
        .h(28.0)
        .px(6.0)
        .gap(5.0)
        .shrink()
        .min_w(0.0)
        .max_w(200.0)
        .child(icon(&ic::FOLDER, 15.0).color(p.icon_muted))
        .child(text(title).font(UI).color(p.muted).truncate_fade())
        .child(icon(&ic::CHEVRON_DOWN, 14.0).color(p.icon_muted))
        .menu_button("arc-folder", move |s: &mut App, tx: &mut Tx| {
            let group = group.clone();
            let mut menu = Menu::new(group.name.clone());
            for (index, folder) in group.folders.iter().enumerate() {
                let title = label(&group.folders, folder);
                menu = menu.item(
                    Item::new(index.to_string(), title.to_owned())
                        .radio(path::same_directory(folder, &current)),
                );
            }
            menu = menu
                .separator()
                .item(Item::new("edit", t!("rune.arc.manageFolders")));
            popup::open_drawn(
                s,
                menu,
                "arc-folder".to_owned(),
                tx,
                move |s, choice, tx| {
                    if choice == Some("edit") {
                        return edit(s, Some(group), tx);
                    }
                    if let Some(folder) = choice
                        .and_then(|id| id.parse::<usize>().ok())
                        .and_then(|i| group.folders.get(i))
                    {
                        select(s, folder.clone(), tx);
                    }
                },
            );
        })
}

fn dialog(s: &App, cx: &mut Cx<App>) -> Vec<El> {
    let Some(form) = s.kernel.slots.get(&EDITOR) else {
        return vec![];
    };
    let p = &crate::palette::pal(s.dark(cx));
    let kit = &opencode_ui::palette::kit(p);
    let title = if form.original.is_some() {
        t!("rune.arc.manageFolders")
    } else {
        t!("rune.arc.createProject")
    };
    let ungroup = form.original.is_some() && form.folders.is_empty();
    let confirm = if ungroup {
        t!("rune.arc.ungroup")
    } else if form.original.is_some() {
        t!("common.save")
    } else {
        title
    };
    let input = TextInput::new(&form.name)
        .large()
        .width(None)
        .label(t!("rune.arc.projectName"))
        .placeholder(t!("rune.arc.projectName"))
        .selection_style(p.field_selection)
        .on_edit_opt(|s: &mut App| {
            s.kernel
                .slots
                .get_mut(&EDITOR)
                .as_mut()
                .map(|form| &mut form.name)
        })
        .on_submit(save)
        .build(kit)
        .key("arc-project-name")
        .autofocus();
    let mut list = col().w_full().gap(4.0);
    for (index, dir) in form.folders.iter().enumerate() {
        let remove = widgets::button(t!("rune.arc.detach"), ButtonVariant::Ghost)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                tx.instant();
                if let Some(form) = s.kernel.slots.get_mut(&EDITOR)
                    && index < form.folders.len()
                {
                    form.folders.remove(index);
                    form.error = None;
                }
            })
            .build(kit)
            .key(format!("detach-{index}"));
        list = list.child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(icon(&ic::FOLDER, 15.0).color(p.icon_muted))
                .child(
                    text(label(&form.folders, dir).to_owned())
                        .help(dir.clone())
                        .font(UI)
                        .color(p.text)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate_fade(),
                )
                .child(remove),
        );
    }
    let add = widgets::button(t!("rune.arc.addFolder"), ButtonVariant::Ghost)
        .on_press(add_folder)
        .build(kit)
        .key("arc-project-add");
    let cancel = widgets::button(t!("common.cancel"), ButtonVariant::Ghost)
        .on_press(close)
        .build(kit)
        .key("arc-project-cancel");
    let submit = widgets::button(confirm, ButtonVariant::Contrast)
        .on_press(save)
        .build(kit)
        .key("arc-project-save");
    let card = widgets::dialog_card(p, DialogKind::Form)
        .role("dialog")
        .label_static(title)
        .key("arc-project-card")
        .padding(18.0)
        .gap(12.0)
        .modal_tx(true, close)
        .child(text(title).font(opencode_ui::dialog::TITLE).color(p.text))
        .child(input)
        .child(text(t!("rune.arc.folders")).font(UI_MED).color(p.text))
        .children((!form.folders.is_empty()).then(|| opencode_ui::scroller::scroller("arc-source-folders").build::<App>(p, col().w_full().max_h(176.0), list)))
        .children(ungroup.then(|| {
            text(t!("rune.arc.ungroupHint"))
                .font(UI)
                .color(p.muted)
                .w_full()
                .wrap()
        }))
        .child(row().w_full().child(add))
        .children(
            form.error
                .as_ref()
                .map(|error| text(error.clone()).font(UI).color(p.text).w_full().wrap()),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(spacer())
                .child(cancel)
                .child(submit),
        );
    widgets::sized_modal(
        "arc-project",
        p,
        DialogSize::Normal,
        Fit::Content,
        widgets::dialog_window(cx, s.effective_zoom()),
        card,
    )
}
