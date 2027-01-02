//! The projects in Arc's sidebar, where a dragged chat is dropped.
use super::*;

/// How many show before the rest is left to the page.
const MOST: usize = 12;
/// How many chats of a project show under it.
const CHATS: usize = 8;

/// A chat on its way to a project.
struct Chat(String);

/// Makes a chat's row one that can be dragged into a project.
pub(in super::super) fn chat_source(s: &App, row: El, own: &NavSession) -> El {
    let id = own.id.to_string();
    let away = away(s, &id);
    let row = row
        .drag_payload(Chat(id.clone()))
        .drag_preview_label(crate::tabs::tab_title(&own.title))
        .on_payload_drag_start(move |s: &mut App, _: &DragPayload, tx: &mut Tx| {
            s.kernel.slots.get_mut(&SPACE).dragged = Some(id.clone());
            tx.instant();
        })
        .on_payload_drag_end(|s: &mut App, _, tx: &mut Tx| {
            let space = s.kernel.slots.get_mut(&SPACE);
            (space.dragged, space.over) = (None, None);
            tx.instant();
        });
    if away { row.opacity(0.4) } else { row }
}

/// Lets a chat be dropped on `place`, which lights up under it.
fn receive(s: &App, p: &Pal, place: El, over: Over, drop: impl Fn(&mut App, &str, &mut Tx) + 'static) -> El {
    let space = s.kernel.slots.get(&SPACE);
    let lit = space.over.as_ref() == Some(&over);
    let place = place
        .on_payload_hover(move |s: &mut App, hover, tx: &mut Tx| {
            let now = &s.kernel.slots.untracked(&SPACE).over;
            let next = match hover.phase() {
                // Going from one to the next can tell of the new one first.
                PayloadHoverPhase::Leave if now.as_ref() == Some(&over) => None,
                PayloadHoverPhase::Leave => return,
                _ => Some(over.clone()),
            };
            if *now != next {
                s.kernel.slots.get_mut(&SPACE).over = next;
                tx.instant();
            }
        })
        .on_payload_drop_as(move |s: &mut App, chat: &Chat, _, tx: &mut Tx| drop(s, &chat.0, tx));
    match lit {
        true => place.radius(7.0).fill(tint(p).alpha(0.13)).box_shadow(Pal::ring_in(tint(p))),
        false => place,
    }
}

/// The chats without a project: one dropped there leaves its own.
pub(in super::super) fn loose(s: &App, p: &Pal, list: El) -> El {
    let space = s.kernel.slots.get(&SPACE);
    // Only a filed chat has something to leave.
    if !space.dragged.as_ref().is_some_and(|id| space.kept.chats.contains_key(id)) {
        return list;
    }
    receive(s, p, list, Over::Loose, |s, chat, tx| file(s, chat, None, tx))
}

/// The projects between the pinned chats and the others. `line` draws one of their chats.
pub(in super::super) fn section(s: &App, p: &Pal, input: &ViewInput, line: impl Fn(&NavSession) -> El) -> El {
    let space = s.kernel.slots.get(&SPACE);
    let shelves: Vec<Shelf> = shelves(s, input).into_iter().filter(|own| !own.binder.archived).collect();
    let chevron = icon(&ic::CHEVRON_DOWN, 12.0)
        .color(p.icon_muted)
        .icon_rotation(if space.folded { -std::f32::consts::FRAC_PI_2 } else { 0.0 });
    let new = button(p, "arc-binder-new", t!("rune.arc.newProject"))
        .size(22.0, 22.0)
        .justify_center()
        .child(icon(&ic::PLUS, 14.0).color(p.icon_muted))
        .on_press(|s: &mut App, tx: &mut Tx| editor::create(s, None, tx));
    let heading = row()
        .key("arc-binders-heading")
        .role("button")
        .label(name())
        .expanded(!space.folded)
        .w_full()
        .h(28.0)
        .pl(9.0)
        .pr(5.0)
        .gap(4.0)
        .center_y()
        .radius(7.0)
        .focus_inset(p)
        .hover(p.hover)
        .on_press(|s: &mut App, tx: &mut Tx| {
            let folded = &mut s.kernel.slots.get_mut(&SPACE).folded;
            *folded = !*folded;
            tx.instant();
        })
        .child(text(name()).font(UI_SMALL).color(p.muted))
        .child(chevron)
        .child(spacer())
        .child(new);
    let heading = receive(s, p, heading, Over::New, |s, chat, tx| editor::create(s, Some(chat.to_owned()), tx));
    let mut list = col().key("arc-binders").w_full().gap(3.0).pt(8.0).child(heading);
    if space.folded {
        return list;
    }
    let on_page = current(s).map(|own| own.id.as_str()).filter(|_| !s.settings_open());
    for own in shelves.iter().take(MOST) {
        list = list.child(shelf(s, p, own, on_page == Some(own.binder.id.as_str()), &line));
    }
    let more = (shelves.len() > MOST).then(|| quiet(p, "arc-binders-all", tr("See all projects", "Voir tous les projets"), 9.0).on_press(show));
    list.children(more)
}

fn quiet(p: &Pal, key: impl Into<String>, words: &'static str, start: f32) -> El {
    row()
        .key(key.into())
        .role("button")
        .label_static(words)
        .w_full()
        .h(28.0)
        .pl(start)
        .center_y()
        .radius(7.0)
        .focus_inset(p)
        .hover(p.hover)
        .child(text(words).font(UI).color(p.faint))
}

fn shelf(s: &App, p: &Pal, own: &Shelf, selected: bool, line: &impl Fn(&NavSession) -> El) -> El {
    let id = own.binder.id.clone();
    let unfolded = s.kernel.slots.get(&SPACE).open.contains(&id);
    let (to_fold, to_open, to_menu, to_file) = (id.clone(), id.clone(), id.clone(), id.clone());
    let toggle = move |s: &mut App, tx: &mut Tx| {
        let open = &mut s.kernel.slots.get_mut(&SPACE).open;
        if !open.remove(&to_fold) {
            open.insert(to_fold.clone());
        }
        tx.instant();
    };
    // What a folded project hides still shows that it calls for the user.
    let calling = |status: Status| own.chats.iter().find(|chat| chat.status == status).copied();
    let mark = [Status::Question, Status::Approval, Status::Failed, Status::Unread, Status::Working].into_iter().find_map(calling);
    let unseen = own.chats.iter().find(|chat| chat.unseen).copied();
    let mark = mark.filter(|chat| chat.status != Status::Working).or(unseen).or(mark);
    let end = match mark.filter(|_| !unfolded) {
        Some(chat) => spaces::marks(p, chat),
        None => vec![text(own.chats.len().to_string()).font(UI_SMALL).color(p.faint)],
    };
    // The folder folds it, its name opens its page.
    let folder = el()
        .key(format!("arc-binder-fold-{id}"))
        .role("button")
        .label_static(if unfolded { t!("rune.navigation.section.collapse") } else { t!("rune.navigation.section.expand") })
        .expanded(unfolded)
        .size(22.0, 22.0)
        .ml(-3.0)
        .center()
        .radius(5.0)
        .focus_inset(p)
        .hover(p.layer2)
        .on_press(toggle)
        .child(icon(&ic::FOLDER, 15.0).color(p.icon_muted).group_opacity(1.0, 0.0))
        .child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center().group_opacity(0.0, 1.0).child(
                icon(&ic::CHEVRON_DOWN, 14.0)
                    .color(p.icon_muted)
                    .icon_rotation(if unfolded { 0.0 } else { -std::f32::consts::FRAC_PI_2 }),
            ),
        );
    let head = row()
        .key(format!("arc-binder-{id}"))
        .role("button")
        .label(format!("{}, {}", own.binder.name, count(own.chats.len())))
        .w_full()
        .h(32.0)
        .px(9.0)
        .gap(6.0)
        .center_y()
        .radius(7.0)
        .focus_inset(p)
        .hover_group_focus()
        .hover(p.hover)
        .fill(if selected { p.row_active } else { Color::TRANSPARENT })
        .on_press(move |s: &mut App, tx: &mut Tx| {
            s.kernel.slots.get_mut(&SPACE).open.insert(to_open.clone());
            open(s, &to_open, tx);
        })
        .on_secondary_press(move |s: &mut App, press: rune::PointerPress, tx: &mut Tx| open_menu(s, &to_menu, press, tx))
        .child(folder)
        .child(text(own.binder.name.clone()).font(UI_MED).color(p.text).grow(1.0).shrink().min_w(0.0).truncate_fade())
        .children(end);
    let mut block = col().key(format!("arc-binder-block-{id}")).w_full().gap(3.0).child(head);
    if unfolded {
        block = block.children(own.chats.iter().take(CHATS).map(|chat| line(chat)));
        if own.chats.is_empty() {
            let words = text(tr("No chats", "Aucun chat")).font(UI).color(p.faint);
            block = block.child(row().h(28.0).pl(31.0).center_y().child(words));
        }
        if own.chats.len() > CHATS {
            let id = id.clone();
            let all = quiet(p, format!("arc-binder-all-{id}"), tr("See all chats", "Voir tous les chats"), 31.0);
            block = block.child(all.on_press(move |s: &mut App, tx: &mut Tx| open(s, &id, tx)));
        }
    }
    receive(s, p, block, Over::Binder(id), move |s, chat, tx| {
        s.kernel.slots.get_mut(&SPACE).open.insert(to_file.clone());
        file(s, chat, Some(&to_file), tx);
    })
}
