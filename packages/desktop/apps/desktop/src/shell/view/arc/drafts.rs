//! Local, unsent messages. Only the active composer participates in delivery.
use super::*;
use crate::{
    queue::{self, machine::Draft},
    storage,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use opencode_kernel::Slot;
use opencode_kit::{
    client::PathAttachment,
    model::{Attachment, PromptComment},
};
use serde::{Deserialize, Serialize};

const STORE: &str = "opencode.global.dat";
const PAGE: usize = 3;
static WRITER: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub(crate) static PANEL: Slot<Panel> = Slot::new();

#[derive(Default)]
pub(crate) enum Panel {
    #[default]
    Closed,
    Open(String, usize),
    Confirm(String, usize, String),
}

#[derive(Serialize, Deserialize)]
struct Preview {
    id: String,
    at: i64,
    title: String,
    files: usize,
    quotes: usize,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    text: String,
    caret: usize,
    pills: Vec<(std::ops::Range<usize>, String)>,
    files: Vec<(String, String, String, Option<String>)>,
    paths: Vec<PathAttachment>,
    context: Vec<(String, u32, u32)>,
    quotes: Vec<PromptComment>,
    shell: bool,
}

impl Saved {
    fn restore(self) -> Option<Draft> {
        let files = self
            .files
            .into_iter()
            .map(|(name, mime, encoded, media)| {
                Some(Attachment {
                    name,
                    mime,
                    media,
                    bytes: STANDARD.decode(encoded).ok()?.into(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        if self
            .pills
            .iter()
            .any(|(range, _)| self.text.get(range.clone()).is_none())
        {
            return None;
        }
        Some(Draft {
            entry: opencode_ui::prompt_history::Entry {
                text: self.text,
                pills: self.pills,
            },
            caret: self.caret,
            files,
            paths: self.paths,
            quotes: self.quotes,
            shell: self.shell,
            context: self
                .context
                .into_iter()
                .map(|(path, start, end)| opencode_runtime::ContextFile { path, start, end })
                .collect(),
        })
    }
}

fn scope(s: &App, id: &str) -> Option<String> {
    if !enabled()
        || !s.has_composer()
        || !crate::restore::composer_holds(s, id)
        || !queue::owns_session_draft(s, id)
        || !crate::servers::runtime::active(s).is_sidecar()
        || !matches!(&*s.route, Route::Session {id: current,..} if current == id)
    {
        return None;
    }
    let own = s.session_untracked(id)?;
    if own.is_archived() || own.directory.contains("scratch-passing-") || is_automation(&own.title)
    {
        return None;
    }
    let server = crate::servers::runtime::active(s);
    Some(format!(
        "arc.drafts.v1:{:?}",
        (
            server.as_str(),
            own.workspace_id(),
            &*own.project,
            &*own.directory,
            id
        )
    ))
}

enum Action {
    Save,
    Resume(String),
    Delete(String),
}

fn change(s: &mut App, tx: &mut Tx, key: &str, action: Action) -> Option<()> {
    let Route::Session { id, .. } = &*s.route else {
        return None;
    };
    if scope(s, id).as_deref() != Some(key) {
        return None;
    }
    let guard = WRITER.lock().ok()?;
    let original = storage::text(STORE, key);
    let mut saved: Vec<Preview> = match original.as_deref() {
        Some(raw) => serde_json::from_str(raw).ok()?,
        None => Vec::new(),
    };
    let mut discard = None;
    let mut insert = None;
    let next = match action {
        Action::Save => Some(Draft::default()),
        Action::Resume(ref target) | Action::Delete(ref target) => {
            let index = saved.iter().position(|item| item.id == *target)?;
            let payload = format!("{key}:{}", saved.remove(index).id);
            discard = Some(payload.clone());
            if matches!(action, Action::Resume(_)) {
                let raw = storage::text(STORE, &payload)?;
                Some(serde_json::from_str::<Saved>(&raw).ok()?.restore()?)
            } else {
                None
            }
        }
    };
    if next.is_some() {
        if s.composer.is_composing()
            || s.active_queue_edit_stash(id).is_some()
            || s.kernel
                .slots
                .untracked(&crate::restore::RESTORE)
                .has_any_draft_blobs(id)
        {
            return None;
        }
        let draft = queue::composer_draft(s);
        if !draft.entry.text.is_empty()
            || !draft.files.is_empty()
            || !draft.paths.is_empty()
            || !draft.context.is_empty()
            || !draft.quotes.is_empty()
        {
            let preview = Preview {
                id: opencode_kit::client::message_id(),
                at: *s.now_ms,
                title: draft
                    .entry
                    .text
                    .trim()
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(120)
                    .collect(),
                files: draft.files.len() + draft.paths.len() + draft.context.len(),
                quotes: draft.quotes.len(),
            };
            let message = Saved {
                text: draft.entry.text,
                pills: draft.entry.pills,
                caret: draft.caret,
                files: draft
                    .files
                    .into_iter()
                    .map(|f| (f.name, f.mime, STANDARD.encode(f.bytes), f.media))
                    .collect(),
                paths: draft.paths,
                quotes: draft.quotes,
                shell: draft.shell,
                context: draft
                    .context
                    .into_iter()
                    .map(|c| (c.path, c.start, c.end))
                    .collect(),
            };
            insert = Some((
                format!("{key}:{}", preview.id),
                serde_json::to_string(&message).ok()?,
            ));
            saved.insert(0, preview);
        } else if matches!(action, Action::Save) {
            return Some(());
        }
    }
    let index = serde_json::to_string(&saved).ok()?;
    let added = insert.map(|(payload, message)| {
        storage::set(STORE, &payload, message);
        payload
    });
    if saved.is_empty() {
        storage::delete(STORE, key);
    } else {
        storage::set(STORE, key, index);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if !storage::flush_confirmed(opencode_storage::FlushReason::Close) {
        match original {
            Some(raw) => storage::set(STORE, key, raw.to_string()),
            None => storage::delete(STORE, key),
        }
        if let Some(payload) = added {
            storage::delete(STORE, &payload);
        }
        return None;
    }
    #[cfg(target_arch = "wasm32")]
    drop(added);
    drop(guard);
    if let Some(draft) = next {
        queue::put_composer_draft(s, draft, true, true);
        s.composer.mark_edited();
        s.composer_on_change(tx);
        s.focus_composer(tx);
    }
    if let Some(payload) = discard {
        storage::delete(STORE, &payload);
    }
    *s.kernel.slots.get_mut(&PANEL) = if matches!(action, Action::Resume(_)) || saved.is_empty() {
        Panel::Closed
    } else {
        Panel::Open(key.to_owned(), 0)
    };
    tx.instant();
    Some(())
}

fn apply(s: &mut App, tx: &mut Tx, key: &str, action: Action) {
    if change(s, tx, key, action).is_none() {
        crate::status_toast::fail(
            s,
            tr("Drafts", "Brouillons"),
            tr(
                "Could not update drafts. Your current message is unchanged.",
                "Impossible de mettre à jour les brouillons. Ton message actuel est intact.",
            ),
        );
    }
}

pub(crate) fn save(s: &mut App, tx: &mut Tx) -> bool {
    let Route::Session { id, .. } = &*s.route else {
        return false;
    };
    let Some(key) = scope(s, id) else {
        return false;
    };
    apply(s, tx, &key, Action::Save);
    true
}

pub(crate) fn panel(s: &App, p: &Pal, id: &str) -> Option<El> {
    let key = scope(s, id)?;
    let (page, confirm) = match s.kernel.slots.get(&PANEL) {
        Panel::Open(owner, page) if *owner == key => (Some(*page), None),
        Panel::Confirm(owner, page, target) if *owner == key => (Some(*page), Some(target)),
        _ => (None, None),
    };
    let raw = storage::text(STORE, &key);
    let items = serde_json::from_str::<Vec<Preview>>(raw.as_deref().unwrap_or("[]"));
    if items.as_ref().is_ok_and(Vec::is_empty) {
        return None;
    }
    let title = tr("Drafts", "Brouillons");
    let caption = match &items {
        Ok(list) => format!("{title}  {}", list.len()),
        Err(_) => title.to_owned(),
    };
    let toggle = key.clone();
    let mut body = col()
        .w_full()
        .max_w(session_view::style::dock_w())
        .px(12.0)
        .radius(12.0)
        .fill(p.layer1);
    if let Some(page) = page {
        if let Ok(items) = items {
            body = body.child(
                text(format!(
                    "{} ({})",
                    tr(
                        "Drafts in this conversation",
                        "Brouillons de cette conversation"
                    ),
                    items.len()
                ))
                .font(UI)
                .color(p.text),
            );
            for item in items.iter().skip(page * PAGE).take(PAGE) {
                let resume = tr("Resume", "Reprendre");
                let pending = confirm == Some(&item.id);
                let remove = if pending {
                    tr("Confirm deletion", "Confirmer la suppression")
                } else {
                    tr("Delete", "Supprimer")
                };
                let (owner, target) = (key.clone(), item.id.clone());
                let (source, other) = (key.clone(), item.id.clone());
                let mut detail = todo::ago(s, item.at);
                if item.files > 0 {
                    detail = format!("{} : {} · {detail}", tr("Files", "Fichiers"), item.files);
                }
                if item.quotes > 0 {
                    detail = format!("{} : {} · {detail}", tr("Quotes", "Citations"), item.quotes);
                }
                let name = if item.title.is_empty() {
                    tr("Untitled draft", "Brouillon sans titre").to_owned()
                } else {
                    item.title.clone()
                };
                body = body.child(
                    row()
                        .key(item.id.clone())
                        .w_full()
                        .h(36.0)
                        .center_y()
                        .child(
                            text(name)
                                .font(UI)
                                .color(p.text)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate_fade(),
                        )
                        .child(text(detail).font(UI).color(p.text))
                        .child(
                            button(p, "resume", resume)
                                .px(8.0)
                                .focusable(true)
                                .child(text(resume).font(UI).color(p.text))
                                .on_press(move |s: &mut App, tx: &mut Tx| {
                                    apply(s, tx, &owner, Action::Resume(target.clone()))
                                }),
                        )
                        .child(
                            button(p, "remove", remove)
                                .px(8.0)
                                .focusable(true)
                                .child(text(remove).font(UI).color(p.text))
                                .on_press(move |s: &mut App, tx: &mut Tx| {
                                    if pending {
                                        apply(s, tx, &source, Action::Delete(other.clone()));
                                    } else {
                                        *s.kernel.slots.get_mut(&PANEL) =
                                            Panel::Confirm(source.clone(), page, other.clone());
                                        tx.instant();
                                    }
                                }),
                        ),
                );
            }
            if items.len() > PAGE {
                let next = if (page + 1) * PAGE < items.len() {
                    page + 1
                } else {
                    0
                };
                let label = if next == 0 {
                    tr("First page", "Première page")
                } else {
                    tr("Next page", "Page suivante")
                };
                let owner = key.clone();
                body = body.child(
                    button(p, "next", label)
                        .focusable(true)
                        .child(text(label).font(UI).color(p.text))
                        .on_press(move |s: &mut App, tx: &mut Tx| {
                            *s.kernel.slots.get_mut(&PANEL) = Panel::Open(owner.clone(), next);
                            tx.instant();
                        }),
                );
            }
        } else {
            body = body.child(
                text(tr(
                    "Cannot read drafts",
                    "Lecture des brouillons impossible",
                ))
                .font(UI)
                .color(p.text),
            );
        }
    }
    let set_aside = tr(
        "Set current message aside  ⌘S",
        "Mettre le message actuel de côté  ⌘S",
    );
    body = body.child(
        row()
            .w_full()
            .h(30.0)
            .center_y()
            .child(
                button(p, "arc-drafts", title)
                    .focusable(true)
                    .px(8.0)
                    .child(text(caption).font(UI).color(p.text))
                    .on_press(move |s: &mut App, tx: &mut Tx| {
                        *s.kernel.slots.get_mut(&PANEL) = if page.is_some() {
                            Panel::Closed
                        } else {
                            Panel::Open(toggle.clone(), 0)
                        };
                        tx.instant();
                    }),
            )
            .children(page.map(|_| {
                button(p, "arc-save", set_aside)
                    .focusable(true)
                    .px(8.0)
                    .child(text(set_aside).font(UI).color(p.text))
                    .on_press(move |s: &mut App, tx: &mut Tx| apply(s, tx, &key, Action::Save))
            })),
    );
    Some(row().w_full().justify_center().child(body))
}
