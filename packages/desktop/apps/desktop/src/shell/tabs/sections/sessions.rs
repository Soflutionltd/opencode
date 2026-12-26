//! Sections from the Recent sidebar, which lists every session, open as a tab or not: a session
//! goes into a section, a new one or out of its own by its uid (`tabs::session_uid`, its tab's).
//! A section folds there under the list's own collapse state (`section:<id>`).

use opencode_i18n::t;
use rune::Tx;

use super::{Section, naming, naming_step, state, update};
use crate::App;

pub(crate) fn toggle_project_pin(s: &mut App, key: String) {
    let pins = &mut super::state_mut(s).pinned_groups;
    if let Some(index) = pins.iter().position(|id| *id == key) {
        pins.remove(index);
    } else {
        pins.insert(0, key);
    }
    super::save(s);
}

/// Pinned groups precede the manual order without changing it when unpinned.
pub(crate) fn ordered_groups(s: &App) -> impl Iterator<Item = &String> {
    let groups = state(s);
    groups.pinned_groups.iter().chain(groups.group_order.iter().filter(|id| !groups.pinned_groups.contains(id)))
}

/// Session `uid` to the end of section `id`.
pub fn add(s: &mut App, uid: &str, id: &str) {
    let doc = &state(s).doc;
    if doc.get(id).is_none() || doc.section_of(uid).is_some_and(|x| x.id == id) {
        return;
    }
    let uid = uid.to_owned();
    update(s, |d| {
        d.pull(std::slice::from_ref(&uid));
        if let Some(sec) = d.get_mut(id) {
            sec.members.push(uid);
        }
    });
}

/// A new section of session `uid`, after the others, its name field open in its header.
pub fn create(s: &mut App, uid: &str, tx: &mut Tx) {
    place_many(s, vec![uid.to_owned()], None, tx);
}

/// Move a project's chats in one update.
pub(crate) fn place_many(s: &mut App, members: Vec<String>, destination: Option<&str>, tx: &mut Tx) {
    if members.is_empty() {
        return;
    }
    if let Some(id) = destination {
        let Some(section) = state(s).doc.get(id) else { return };
        // Doc::pull prunes empty sections. Keep existing destination members in place.
        let existing: std::collections::HashSet<_> = section.members.iter().collect();
        let additions: Vec<_> = members.into_iter().filter(|uid| !existing.contains(uid)).collect();
        if !additions.is_empty() {
            update(s, |doc| {
                doc.pull(&additions);
                if let Some(section) = doc.get_mut(id) {
                    section.members.extend(additions);
                }
            });
        }
        return;
    }
    let (id, name) = gather(s, members, t!("rune.sections.new"));
    naming_step(s, naming::Event::Start { section: &id, text: "", before: &name, created: true }, tx);
    tx.scroll_into_view_in(crate::shell::navigation::list::SCROLL_KEY, format!("nav-vhdr-{}", list_id(&id)));
}

/// A new section of `members` after the others: its id, and `name` or a numbered one if it's taken.
pub(crate) fn gather(s: &mut App, members: Vec<String>, name: &str) -> (String, String) {
    let id = crate::windows::store::new_id();
    let name = state(s).doc.unique_name(name, &id);
    let section = Section { id: id.clone(), name: name.clone(), collapsed: false, members };
    update(s, |d| {
        d.pull(&section.members);
        d.sections.push(section);
    });
    (id, name)
}

/// Section `id` takes `name`.
pub(crate) fn rename(s: &mut App, id: &str, name: String) {
    update(s, |d| {
        if let Some(sec) = d.get_mut(id) {
            sec.name = name;
        }
    });
}

/// Session `uid` out of its section.
pub fn remove(s: &mut App, uid: &str) {
    if state(s).doc.section_of(uid).is_some() {
        let gone = [uid.to_owned()];
        update(s, |d| d.pull(&gone));
    }
}

/// Folds or unfolds section `id` in the Recent sidebar.
pub fn fold(s: &mut App, id: &str) {
    let key = list_id(id);
    let c = &mut crate::shell::navigation::state_mut(s).collapsed;
    if !c.remove(&key) {
        c.insert(key);
    }
}

/// Section `id`'s own id among the Recent sidebar's sections.
pub fn list_id(id: &str) -> String {
    format!("section:{id}")
}
