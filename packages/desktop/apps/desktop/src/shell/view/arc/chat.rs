//! Independent, text-only conversations. Never submit to the coding session or tool runner.
use super::*;
use opencode_kernel::{AppOverlays, KernelBuilder, OverlayRegistration, Slot};
use opencode_ui::widgets;
use rune::TextEdit;
use rune_kit::{ButtonVariant, TextInput};
use serde::{Deserialize, Serialize};

const CHAT: &str = "dialog.arc-chat";
const STORE: &str = "opencode.global.dat";
const PREFIX: &str = "arc.chat.v1.";
static CHATS: Slot<Option<Space>> = Slot::new();

#[derive(Default, Serialize, Deserialize)]
struct Conversation {
    id: String,
    model: String,
    pinned: bool,
    updated: u64,
    messages: Vec<(String, String)>,
    #[serde(skip)]
    draft: TextEdit,
    #[serde(skip)]
    pending: Option<String>,
    #[serde(skip)]
    failed: bool,
}

struct Space {
    visible: bool,
    selected: usize,
    chats: Vec<Conversation>,
    search: TextEdit,
}

impl Space {
    fn new_chat(&mut self, model: String) {
        self.search = TextEdit::new("");
        self.selected = self
            .chats
            .iter()
            .position(|c| c.messages.is_empty() && c.draft.text.is_empty() && c.pending.is_none())
            .unwrap_or_else(|| {
                self.chats.push(Conversation {
                    id: opencode_kit::client::session_id(),
                    model,
                    draft: {
                        let mut draft = TextEdit::new("");
                        draft.focused = true;
                        draft
                    },
                    ..Default::default()
                });
                self.chats.len() - 1
            });
    }
}

pub(crate) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&CHATS);
    spaces::register(b);
    b.register_overlay(
        OverlayRegistration::<App>::new(CHAT)
            .with_render(crate::overlays::layer::ACTION_DIALOG, render)
            .with_dismiss(close),
    );
}

enum Change {
    Reply,
    Model,
    Pin,
}

fn save(s: &mut App, index: usize, change: Change) {
    if !s.persists() {
        return;
    }
    let Some(space) = s.kernel.slots.get_mut(&CHATS) else {
        return;
    };
    let chat = &mut space.chats[index];
    if chat.messages.is_empty() {
        return;
    }
    let mut key = format!("{PREFIX}{}", chat.id);
    let mut snapshot = None;
    // Other windows share the store. A stale pin or model change must never roll back a reply.
    if let Some(raw) = crate::storage::text(STORE, &key) {
        let Ok(mut latest) = serde_json::from_str::<Conversation>(&raw) else {
            crate::status_toast::fail(
                s,
                t!("common.requestFailed"),
                tr(
                    "Cannot save this conversation.",
                    "Impossible d’enregistrer cette conversation.",
                ),
            );
            return;
        };
        if !matches!(change, Change::Pin) {
            chat.pinned = latest.pinned;
        }
        if !matches!(change, Change::Model) {
            chat.model.clone_from(&latest.model);
        }
        if !matches!(change, Change::Reply) {
            if chat.pending.is_some() {
                // Preserve the exact history used by the in-flight request until its reply.
                latest.model.clone_from(&chat.model);
                latest.pinned = chat.pinned;
                snapshot = Some(latest);
            } else {
                chat.messages = latest.messages;
                chat.updated = latest.updated;
            }
        } else if !chat.messages.starts_with(&latest.messages) {
            // Concurrent replies to different prompts are distinct conversation branches.
            chat.id = opencode_kit::client::session_id();
            key = format!("{PREFIX}{}", chat.id);
        }
    }
    match serde_json::to_string(snapshot.as_ref().unwrap_or(chat)) {
        Ok(encoded) => crate::storage::set(STORE, &key, encoded),
        Err(_) => crate::status_toast::fail(
            s,
            t!("common.requestFailed"),
            tr(
                "Cannot save this conversation.",
                "Impossible d’enregistrer cette conversation.",
            ),
        ),
    }
}

pub(super) fn open(s: &mut App, tx: &mut Tx) {
    if !projects::local(s) {
        return;
    }
    if s.kernel.slots.get(&CHATS).is_none() {
        let mut chats = Vec::new();
        if s.persists() {
            for name in crate::storage::keys(STORE)
                .unwrap_or_default()
                .into_iter()
                .filter(|name| name.starts_with(PREFIX))
            {
                let chat = crate::storage::text(STORE, &name)
                    .and_then(|raw| serde_json::from_str::<Conversation>(&raw).ok());
                if let Some(chat) = chat
                    && name.strip_prefix(PREFIX) == Some(chat.id.as_str())
                {
                    chats.push(chat);
                } else {
                    crate::status_toast::fail(
                        s,
                        t!("common.requestFailed"),
                        tr(
                            "Cannot read an Arc conversation.",
                            "Impossible de lire une conversation Arc.",
                        ),
                    );
                }
            }
        }
        let selected = s.selection().model;
        let model = s
            .composer_ext
            .pickers
            .catalog
            .models
            .find_first_ref(&selected.provider, &selected.id)
            .map(|m| m.key.to_string())
            .unwrap_or_default();
        let mut space = Space {
            visible: true,
            selected: 0,
            chats,
            search: TextEdit::new(""),
        };
        space.new_chat(model);
        *s.kernel.slots.get_mut(&CHATS) = Some(space);
    }
    if let Some(space) = s.kernel.slots.get_mut(&CHATS) {
        space.visible = true;
        space.search.focused = false;
        space.chats[space.selected].draft.focused = true;
    }
    s.on_overlay_opened(CHAT, None);
    tx.instant();
}

fn close(s: &mut App, tx: &mut Tx) {
    if let Some(space) = s.kernel.slots.get_mut(&CHATS)
        && space.visible
    {
        space.visible = false;
        s.on_overlay_closed(CHAT);
        tx.instant();
    }
}

pub(super) fn switcher(p: &Pal, arc: bool) -> El {
    let name = if arc { "Arc" } else { BRAND };
    let anchor = if arc {
        "arc-chat-switch"
    } else {
        "arc-code-switch"
    };
    button(p, anchor, name)
        .gap(7.0)
        .px(3.0)
        .h(32.0)
        .child(mark(p))
        .child(
            text(name)
                .font(TextStyle::new(17.0, BRAND_WEIGHT).lh(22.0))
                .color(p.text),
        )
        .child(icon(&ic::CHEVRON_DOWN, 12.0).color(p.faint))
        .menu_button(anchor, move |s: &mut App, tx: &mut Tx| {
            let menu = Menu::new(name)
                .min_width(290.0)
                .item(
                    Item::new("chat", "Arc")
                        .hint(tr("Chat, write, search", "Discuter, écrire, chercher"))
                        .radio(arc)
                        .enabled(projects::local(s)),
                )
                .item(
                    Item::new("code", BRAND)
                        .hint(tr("Work on your projects", "Travailler sur vos projets"))
                        .radio(!arc),
                );
            popup::open_drawn(
                s,
                menu,
                anchor.to_owned(),
                tx,
                move |s, choice, tx| match choice {
                    Some("chat") if !arc => spaces::enter(s, tx),
                    Some("chat") => close(s, tx),
                    Some("code") if arc => {
                        close(s, tx);
                        spaces::leave(s, tx);
                    }
                    _ => {}
                },
            )
        })
}

fn may_send(s: &App) -> bool {
    s.persists()
        && projects::local(s)
        && matches!(
            *s.source,
            crate::Source::Live {
                allow_send: true,
                ..
            }
        )
        && s.fixture_run.stage.is_none()
}

fn send(s: &mut App, tx: &mut Tx) {
    if !may_send(s) {
        return;
    }
    let Some(space) = s.kernel.slots.get_mut(&CHATS) else {
        return;
    };
    let index = space.selected;
    let chat = &mut space.chats[index];
    let input = chat.draft.text.trim().to_owned();
    if chat.pending.is_some() || input.is_empty() {
        return;
    }
    let Some(model) = s.composer_ext.pickers.catalog.models.find_key(&chat.model) else {
        return;
    };
    let mut budget = 64 * 1024usize;
    let mut context: Vec<_> = chat
        .messages
        .iter()
        .rev()
        .take_while(|(q, a)| {
            if q.len() + a.len() > budget {
                return false;
            }
            budget -= q.len() + a.len();
            true
        })
        .collect();
    context.reverse();
    let history = serde_json::json!({"pastUserAssistantPairs":context,"user":input});
    let body = serde_json::json!({
        "prompt":format!("You are Arc, a conversational assistant. Reply to the last user in their language. You have no tools or access to a project. Conversation as JSON:\n{history}"),
        "model":{"id":model.id(),"providerID":model.provider()}
    });
    let id = chat.id.clone();
    chat.pending = Some(input);
    chat.failed = false;
    chat.draft = TextEdit::new("");
    tx.instant();
    s.job_async(move |server| async move {
        let answer = server
            .write("POST", "/api/experimental/generate/text", Some(body))
            .await
            .ok()
            .and_then(|v| {
                v["data"]["text"]
                    .as_str()
                    .filter(|v| !v.trim().is_empty())
                    .map(str::to_owned)
            });
        Box::new(move |s: &mut App, tx: &mut Tx| {
            let Some(space) = s.kernel.slots.get_mut(&CHATS) else {
                return;
            };
            let Some((index, chat)) = space.chats.iter_mut().enumerate().find(|(_, c)| c.id == id)
            else {
                return;
            };
            let Some(question) = chat.pending.take() else {
                return;
            };
            if let Some(reply) = answer {
                chat.messages.push((question, reply));
                chat.updated = crate::wall_ms().max(0) as u64;
                save(s, index, Change::Reply);
            } else {
                chat.failed = true;
                chat.draft = TextEdit::new(&question);
            }
            tx.instant();
        }) as crate::jobs::Apply
    });
}

fn picker(s: &App, p: &Pal, chat: &Conversation) -> El {
    let models = &s.composer_ext.pickers.catalog.models;
    let label = models
        .find_key(&chat.model)
        .map(|m| m.name.as_ref())
        .unwrap_or(tr("Choose a model", "Choisir un modèle"));
    button(p, "arc-chat-model", label)
        .gap(5.0)
        .px(7.0)
        .h(28.0)
        .shrink()
        .min_w(0.0)
        .child(
            text(label.to_owned())
                .font(UI)
                .color(p.text)
                .shrink()
                .truncate_fade(),
        )
        .child(icon(&ic::CHEVRON_DOWN, 12.0).color(p.muted))
        .menu_button("arc-chat-model", |s: &mut App, tx: &mut Tx| {
            let Some(space) = s.kernel.slots.get(&CHATS) else {
                return;
            };
            let active = &space.chats[space.selected].model;
            let menu = Menu::new(tr("Models", "Modèles")).items(
                s.composer_ext
                    .pickers
                    .catalog
                    .models
                    .iter()
                    .filter(|m| !m.hidden() && !m.is_speed())
                    .map(|m| {
                        Item::new(m.key.to_string(), m.name.to_string())
                            .hint(m.provider())
                            .radio(active == m.key.as_ref())
                    }),
            );
            popup::open_drawn(s, menu, "arc-chat-model".to_owned(), tx, |s, choice, tx| {
                if let Some(key) = choice
                    && let Some(space) = s.kernel.slots.get_mut(&CHATS)
                {
                    let index = space.selected;
                    space.chats[index].model = key.to_owned();
                    save(s, index, Change::Model);
                    tx.instant();
                }
            });
        })
}

fn sidebar(p: &Pal, space: &Space, width: f32) -> El {
    let kit = &opencode_ui::palette::kit(p);
    let new_label = match opencode_i18n::locale().id() {
        "en" | "fr" => t!("rune.arc.new"),
        _ => t!("command.session.new"),
    };
    let search = tr("Search conversations", "Rechercher une conversation");
    let field = TextInput::new(&space.search)
        .width(None)
        .label(search)
        .placeholder(search)
        .selection_style(p.field_selection)
        .on_edit_opt(|s: &mut App| {
            s.kernel
                .slots
                .get_mut(&CHATS)
                .as_mut()
                .map(|space| &mut space.search)
        })
        .build(kit)
        .key("arc-chat-search");
    let mut list = col().w_full().gap(4.0);
    let term = space.search.text.trim().to_lowercase();
    let mut entries: Vec<_> = space
        .chats
        .iter()
        .enumerate()
        .filter(|(_, chat)| {
            !chat.messages.is_empty() || chat.pending.is_some() || !chat.draft.text.is_empty()
        })
        .filter(|(_, chat)| {
            term.is_empty()
                || chat.draft.text.to_lowercase().contains(&term)
                || chat.messages.iter().any(|(q, a)| {
                    q.to_lowercase().contains(&term) || a.to_lowercase().contains(&term)
                })
        })
        .collect();
    entries.sort_by_key(|(_, chat)| (!chat.pinned, std::cmp::Reverse(chat.updated)));
    let mut previous = None;
    for (index, chat) in entries {
        if previous != Some(chat.pinned) {
            previous = Some(chat.pinned);
            let section = if chat.pinned {
                tr("Pinned", "Épinglés")
            } else {
                tr("Recent", "Récents")
            };
            list = list.child(
                col()
                    .pt(14.0)
                    .px(8.0)
                    .child(text(section).font(UI_SMALL).color(p.muted)),
            );
        }
        let title = chat
            .messages
            .first()
            .map(|(q, _)| q.as_str())
            .or(chat.pending.as_deref())
            .unwrap_or(&chat.draft.text);
        let pin = if chat.pinned {
            tr("Unpin", "Désépingler")
        } else {
            tr("Pin", "Épingler")
        };
        let entry = row()
            .key(format!("arc-chat-row-{index}"))
            .role("button")
            .label(title.to_owned())
            .grow(1.0)
            .min_w(0.0)
            .center_y()
            .h(31.0)
            .px(8.0)
            .radius(7.0)
            .focus_inset(p)
            .hover(p.hover)
            .fill(if index == space.selected {
                p.row_active
            } else {
                Color::TRANSPARENT
            })
            .child(
                text(title.lines().next().unwrap_or_default().to_owned())
                    .font(UI)
                    .color(p.text)
                    .shrink()
                    .truncate_fade(),
            )
            .on_press(move |s: &mut App, tx: &mut Tx| {
                if let Some(space) = s.kernel.slots.get_mut(&CHATS) {
                    space.selected = index;
                    tx.instant();
                }
            });
        list = list.child(
            row().w_full().center_y().child(entry).child(
                widgets::button(pin, ButtonVariant::Ghost)
                    .on_press(move |s: &mut App, tx: &mut Tx| {
                        if let Some(space) = s.kernel.slots.get_mut(&CHATS) {
                            let chat = &mut space.chats[index];
                            chat.pinned = !chat.pinned;
                            save(s, index, Change::Pin);
                            tx.instant();
                        }
                    })
                    .build(kit)
                    .key(format!("arc-pin-{index}")),
            ),
        );
    }
    if previous.is_none() && !term.is_empty() {
        list = list.child(
            text(tr("No matches", "Aucun résultat"))
                .font(UI)
                .color(p.muted),
        );
    }
    col()
        .w(width)
        .h_full()
        .fill(p.layer1)
        .padding(10.0)
        .gap(9.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(switcher(p, true))
                .child(spacer())
                .child(
                    button(p, "arc-chat-guide", t!("sidebar.help"))
                        .padding(6.0)
                        .child(icon(&ic::HELP, 16.0).color(p.muted))
                        .on_press(|s: &mut App, tx: &mut Tx| guide::open(s, tx, 0)),
                ),
        )
        .child(
            button(p, "arc-chat-new", new_label)
                .w_full()
                .gap(8.0)
                .padding(7.0)
                .child(icon(&ic::EDIT, 16.0).color(p.text))
                .child(text(new_label).font(UI).color(p.text))
                .on_press(|s: &mut App, tx: &mut Tx| {
                    if let Some(space) = s.kernel.slots.get_mut(&CHATS) {
                        space.new_chat(space.chats[space.selected].model.clone());
                        tx.instant();
                    }
                }),
        )
        .child(field)
        .child(divider(p))
        .child(opencode_ui::scroller::scroller("arc-chat-list").build::<App>(p, col().w_full().grow(1.0).shrink().min_h(0.0), list))
}

fn bubble(p: &Pal, question: &str) -> El {
    row().w_full().justify_end().child(
        col()
            .max_w(530.0) // dialog-size: ok
            .shrink()
            .padding(13.0)
            .fill(p.layer2)
            .radius(16.0)
            .child(text(question.to_owned()).font(UI).color(p.text).wrap()),
    )
}

fn render(s: &App, cx: &mut Cx<App>) -> Vec<El> {
    let Some(space) = s.kernel.slots.get(&CHATS) else {
        return vec![];
    };
    if !space.visible {
        return vec![];
    }
    let [width, height] = widgets::dialog_window(cx, s.effective_zoom());
    let p = &crate::palette::pal(s.dark(cx));
    let kit = &opencode_ui::palette::kit(p);
    let chat = &space.chats[space.selected];
    let mut main = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .padding(20.0)
        .gap(18.0)
        .items_center();
    if chat.messages.is_empty() && chat.pending.is_none() {
        main = main.justify_center().child(mark(p)).child(
            text(tr("How can I help?", "Comment puis-je vous aider ?"))
                .font(TextStyle::new(26.0, 580.0).lh(34.0))
                .color(p.text)
                .wrap(),
        );
    } else {
        let mut messages = col().w_full().gap(22.0).padding(12.0);
        for (question, answer) in &chat.messages {
            messages = messages.child(bubble(p, question)).child(
                text(answer.clone())
                    .font(TextStyle::new(15.0, 410.0).lh(23.0))
                    .color(p.text)
                    .w_full()
                    .wrap(),
            );
        }
        if let Some(question) = &chat.pending {
            messages = messages.child(bubble(p, question)).child(
                text(tr("Thinking…", "Réflexion en cours…"))
                    .font(UI)
                    .color(p.muted),
            );
        }
        main = main.child(
            opencode_ui::scroller::scroller(format!("arc-thread-{}", chat.id))
                .stick_bottom()
                .build::<App>(
                    p,
                    col().grow(1.0).min_h(0.0).w_full().max_w(760.0), // dialog-size: ok
                    messages,
                ),
        );
    }
    if chat.failed {
        main = main.child(
            text(tr(
                "No response. Check the model and try again.",
                "Aucune réponse. Vérifiez le modèle et réessayez.",
            ))
            .font(UI)
            .color(p.danger)
            .wrap(),
        );
    }
    let hint = tr("Ask anything…", "Demandez ce que vous voulez…");
    let live = chat.pending.is_none()
        && !chat.draft.text.trim().is_empty()
        && may_send(s)
        && s.composer_ext
            .pickers
            .catalog
            .models
            .find_key(&chat.model)
            .is_some();
    let mut composer = col()
        .w_full()
        .max_w(760.0) // dialog-size: ok
        .radius(17.0)
        .fill(p.layer1)
        .padding(13.0)
        .gap(8.0);
    if chat.pending.is_none() {
        composer = composer.child(
            TextInput::new(&chat.draft)
                .label(hint)
                .placeholder(hint)
                .width(None)
                .large()
                .selection_style(p.field_selection)
                .on_edit_opt(|s: &mut App| {
                    s.kernel
                        .slots
                        .get_mut(&CHATS)
                        .as_mut()
                        .map(|space| &mut space.chats[space.selected].draft)
                })
                .on_submit(send)
                .build(kit)
                .key(format!("arc-draft-{}", chat.id))
                .autofocus(),
        );
    }
    composer = composer.child(
        row()
            .w_full()
            .center_y()
            .gap(8.0)
            .child(spacer())
            .child(picker(s, p, chat))
            .child(
                widgets::submit_button(p, live)
                    .key("arc-chat-send")
                    .label_static(tr("Send", "Envoyer"))
                    .child(icon(&ic::ARROW_UP, 16.0).color(p.bg_base))
                    .on_press(send),
            ),
    );
    main = main.child(composer);
    vec![
        row()
            .absolute(0.0, 0.0)
            .size(width, height)
            .key("arc-conversation")
            .role("dialog")
            .label_static("Arc")
            .fill(p.bg_base)
            .pt(32.0)
            .modal_tx(true, close)
            .child(sidebar(p, space, (width * 0.25).clamp(170.0, 248.0)))
            .child(main)
            .raise(),
    ]
}
