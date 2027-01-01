//! ArcCode's projects: real folders. A conversation dropped on another one works there from then on.
use super::*;
use crate::shell::navigation::view_model::{Section, SectionHeading};
use crate::status_toast::{self, DesktopToastAction};
use crate::view::sidebar::project_head;
use opencode_kit::model::Project;
use opencode_kit::path;
use opencode_kit::servers::ServerKey;
use std::rc::Rc;

/// Where a moved conversation was, for Undo.
#[derive(Clone, Debug)]
pub struct Moved {
    session: String,
    directory: String,
}

impl Moved {
    pub(crate) fn estimated_bytes(&self) -> usize {
        self.session.capacity() + self.directory.capacity()
    }
}

/// A conversation on its way to another project.
struct Dragged {
    server: ServerKey,
    id: String,
    directory: String,
}

static OVER: Slot<Option<String>> = Slot::new();

pub(super) fn register(b: &mut KernelBuilder<App>) {
    b.register_slot(&OVER);
}

/// Every project once: those that gather folders, then the others in use.
fn projects(s: &App) -> impl Iterator<Item = &Project> {
    let groups = projects::groups(s);
    s.projects.iter().filter(move |own| {
        !own.directory.is_empty()
            && !path::is_scratch(&own.directory)
            && !s.is_project_closed(&own.id)
            && projects::find(groups, &own.directory).is_none()
    })
}

/// Whether the user works in a project: a folder that was only opened once is not one of theirs.
pub(crate) fn in_use(s: &App, own: &Project) -> bool {
    projects::find(projects::groups(s), &own.directory).is_some()
        || s.sessions.iter().any(|chat| {
            chat.parent.is_none() && !chat.is_archived() && s.project_for_session(chat).is_some_and(|home| home.id == own.id)
        })
}

pub(super) fn cards(s: &App, p: &Pal, input: &ViewInput) -> Vec<Card> {
    let here = crate::servers::runtime::active(s).clone();
    let pinned = &crate::tabs::sections::state(s).pinned_groups;
    let roots: Vec<&NavSession> =
        input.sessions.iter().map(|own| &**own).filter(|own| own.server == here && !own.archived && own.parent_id.as_deref().is_none()).collect();
    let about = |held: Vec<&NavSession>| {
        let at = held.iter().map(|own| own.activity).max().unwrap_or_default();
        let words = if held.is_empty() { count(0) } else { format!("{} · {}", count(held.len()), todo::ago(s, at)) };
        (at, words)
    };
    let pin = |key: String| -> Act { Rc::new(move |s, tx| {
        crate::tabs::sections::sessions::toggle_project_pin(s, key.clone());
        tx.instant();
    }) };
    let groups = projects::groups(s).iter().map(|group| {
        let held = roots.iter().copied().filter(|own| projects::find(std::slice::from_ref(group), &own.directory).is_some());
        let (at, about) = about(held.collect());
        let key = projects::pin_key(&here, &group.id);
        let (first, own) = (group.folders.first().cloned(), group.clone());
        Card {
            key: format!("project-{}", group.id),
            name: group.name.clone(),
            about,
            at,
            pinned: pinned.contains(&key),
            lead: folder_tile(p),
            open: Rc::new(move |s, tx| {
                if let Some(first) = first.clone() {
                    projects::select(s, first, tx);
                }
            }),
            pin: pin(key),
            menu: Rc::new(move |s, _, tx| projects::edit(s, Some(own.clone()), tx)),
        }
    });
    let mut cards: Vec<Card> = groups.collect();
    for own in projects(s) {
        let held: Vec<_> = roots.iter().copied().filter(|chat| chat.project_id.as_deref() == Some(own.id.as_str())).collect();
        let key = projects::pin_key(&here, &own.id);
        if held.is_empty() && !pinned.contains(&key) {
            continue;
        }
        let (at, about) = about(held);
        let (id, server, project, section) = (own.id.clone(), here.clone(), own.clone(), key.clone());
        let name = if own.name.is_empty() { path::basename(&own.directory).to_owned() } else { own.name.clone() };
        let title = name.clone();
        cards.push(Card {
            key: format!("project-{}", own.id),
            about,
            at,
            pinned: pinned.contains(&key),
            lead: folder_tile(p),
            name,
            // Its conversations are in the workspace.
            open: Rc::new(move |s, tx| {
                s.open_home(tx);
                if s.home_selected_id().as_ref() != Some(&id) {
                    s.toggle_home_project(&id, tx);
                }
            }),
            pin: pin(key),
            menu: Rc::new(move |s, at, tx| {
                let section = section.clone();
                let collapsed = navigation::state(s).collapsed.contains(&section);
                let group = project_head::Group {
                    server: server.clone(),
                    name: title.clone(),
                    place: Some(project_head::Place::Project(project.clone())),
                    unread: vec![],
                    clear: project_head::Clear::Hide(vec![]),
                    collapsed,
                    fold: Rc::new(move |s, _| {
                        let collapsed = &mut navigation::state_mut(s).collapsed;
                        if !collapsed.remove(&section) {
                            collapsed.insert(section.clone());
                        }
                    }),
                };
                project_head::open_menu(s, group, at, tx);
            }),
        });
    }
    cards
}

/// Whether a conversation is being dragged now.
pub(crate) fn away(s: &App, id: &str) -> bool {
    s.kernel.slots.get(&SPACE).dragged.as_deref() == Some(id)
}

/// Makes a conversation's row in ArcCode one that can be dragged onto another project.
pub(crate) fn session_source(row: El, own: &NavSession, away: bool) -> El {
    if !enabled() || !own.server.is_sidecar() {
        return row;
    }
    let dragged = Dragged { server: own.server.clone(), id: own.id.to_string(), directory: own.directory.to_string() };
    let id = dragged.id.clone();
    let row = row
        .drag_payload(dragged)
        .drag_preview_label(crate::tabs::tab_title(&own.title))
        .on_payload_drag_start(move |s: &mut App, _, tx: &mut Tx| {
            s.kernel.slots.get_mut(&SPACE).dragged = Some(id.clone());
            tx.instant();
        })
        .on_payload_drag_end(|s: &mut App, _, tx: &mut Tx| {
            s.kernel.slots.get_mut(&SPACE).dragged = None;
            *s.kernel.slots.get_mut(&OVER) = None;
            tx.instant();
        });
    if away { row.opacity(0.4) } else { row }
}

/// Lets a conversation be dropped on a project of the list.
pub(crate) fn target(s: &App, p: &Pal, block: El, section: &Section) -> El {
    let Some(SectionHeading::Project { project_id: Some(project), .. }) = &section.heading else { return block };
    if !projects::local(s) {
        return block;
    }
    let groups = projects::groups(s);
    let folders = match groups.iter().find(|own| own.id == **project) {
        Some(group) => group.folders.clone(),
        None => s.project(project).map(|own| own.directory.clone()).into_iter().collect(),
    };
    let Some(first) = folders.first().cloned() else { return block };
    let (id, project) = (section.id.clone(), project.to_string());
    let lit = s.kernel.slots.get(&OVER).as_ref() == Some(&id);
    let block = block
        .accepts_payload(move |s: &App, payload| {
            payload.downcast_ref::<Dragged>().is_some_and(|own| {
                let home = s.session(&own.id).and_then(|chat| s.project_for_session(chat));
                own.server == *crate::servers::runtime::active(s)
                    && home.is_none_or(|home| home.id != project)
                    && !folders.iter().any(|dir| path::same_directory(dir, &own.directory))
            })
        })
        .on_payload_hover(move |s: &mut App, hover, tx: &mut Tx| {
            let now = s.kernel.slots.untracked(&OVER);
            let next = match hover.phase() {
                PayloadHoverPhase::Leave if now.as_ref() == Some(&id) => None,
                PayloadHoverPhase::Leave => return,
                _ => Some(id.clone()),
            };
            if *now != next {
                *s.kernel.slots.get_mut(&OVER) = next;
                tx.instant();
            }
        })
        .on_payload_drop_as(move |s: &mut App, own: &Dragged, _, _: &mut Tx| {
            move_to(s, &own.server, &own.id, &first);
        });
    match lit {
        true => block.radius(7.0).fill(tint(p).alpha(0.13)).box_shadow(Pal::ring_in(tint(p))),
        false => block,
    }
}

/// Makes a conversation work in `directory`, unless it is at work now. Offers to undo it.
pub(crate) fn move_to(s: &mut App, server: &ServerKey, id: &str, directory: &str) {
    let (session, directory) = (id.to_owned(), directory.to_owned());
    let asked = crate::servers::runtime::with_server(s, server, |s| {
        let own = s.session(&session).filter(|own| !own.is_archived() && own.parent.is_none())?;
        let back = Moved { session: session.clone(), directory: own.directory.to_string() };
        if s.run_expected(&session) {
            status_toast::fail(s, t!("session.location.moveFailed"), t!("plugin.details.move.running"));
            return Some(());
        }
        let live = matches!(&*s.source, crate::Source::Live { writes: Some(_), .. });
        live.then(|| go(s, session, directory, Some(back)))
    });
    if asked.flatten().is_none() {
        status_toast::fail(s, t!("session.location.moveFailed"), t!("common.retry"));
    }
}

fn go(s: &mut App, session: String, directory: String, back: Option<Moved>) {
    s.job_async(move |server| async move {
        let moved = server.move_session(&session, &directory).await;
        Box::new(move |s: &mut App, _: &mut Tx| match (moved, back) {
            (Err(error), _) => status_toast::failed_wire(s, t!("session.location.moveFailed"), &error),
            (Ok(()), Some(back)) => {
                let name = path::basename(&directory);
                let title = format!("{} {name}", tr("Moved to", "Déplacé dans"));
                let entry = status_toast::Entry {
                    action: Some(status_toast::ToastAction::Custom(DesktopToastAction::MoveBack(back))),
                    ..status_toast::Entry::new(&title, None, false)
                };
                status_toast::show(s, entry, Some(crate::undo::SECS));
            }
            (Ok(()), None) => {}
        }) as crate::jobs::Apply
    });
}

pub(crate) fn move_back(s: &mut App, moved: Moved) {
    if s.run_expected(&moved.session) {
        return status_toast::fail(s, t!("session.location.moveFailed"), t!("plugin.details.move.running"));
    }
    go(s, moved.session, moved.directory, None);
}
