//! One decision at a time: its question, its answers as lines, and the other decisions below it. An
//! answer is only kept here: all those that are ready leave together, so that each conversation goes
//! on once. The page of every project and the panel of one conversation both show it.
use super::*;
use opencode_ui::popup::{self, Align, Item, Menu};
use rune::PhysicalKeyCode as Code;

/// The page of every project, where a panel has its conversation.
pub(in crate::shell::view::arc) const PAGE: &str = "";
/// Older ones are folded, never hidden: a line says how many they are.
const OLD: i64 = 7 * 24 * 3_600_000;
const QUESTION: TextStyle = TextStyle::new(18.0, 600.0).lh(25.0);

const DIGITS: [Code; 9] =
    [Code::Digit1, Code::Digit2, Code::Digit3, Code::Digit4, Code::Digit5, Code::Digit6, Code::Digit7, Code::Digit8, Code::Digit9];

static BACK: Icon = Icon {
    name: "arc-ask-back",
    view: 16.0,
    body: r#"<path d="M9.5 4l-4 4 4 4" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static NEXT: Icon = Icon {
    name: "arc-ask-next",
    view: 16.0,
    body: r#"<path d="M6.5 4l4 4-4 4" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// What is being prepared, in every conversation.
#[derive(Default)]
pub(super) struct Prepared {
    /// Answers chosen and not sent yet, by point.
    answers: HashMap<String, String>,
    /// What each place shows: a point, or on the page also a conversation.
    at: HashMap<String, String>,
    /// The folds that are open.
    unfolded: HashSet<String>,
    /// The answers as they are on the disk, once they were read there.
    saved: Option<HashMap<String, String>>,
    /// The last conversation whose answers left.
    pub(super) left: Option<String>,
}

impl Prepared {
    pub(super) fn keep(&mut self, points: &[Point]) {
        self.answers.retain(|id, _| points.iter().any(|own| own.id == *id));
    }

    /// One put aside is not shown or answered any more.
    pub(super) fn forget(&mut self, id: &str) {
        self.answers.remove(id);
        self.at.retain(|_, at| at != id);
    }
}

/// Keeps on the disk what did not leave, also what is being written. Says whether it was read.
pub(super) fn kept(s: &mut App) -> bool {
    let space = s.kernel.slots.untracked(&SPACE);
    let Some(saved) = &space.prepared.saved else {
        if !crate::storage::is_loaded(STORE) {
            return false;
        }
        let text = crate::storage::text(STORE, ANSWERS);
        let saved = text.and_then(|text| serde_json::from_str::<HashMap<String, String>>(&text).ok()).unwrap_or_default();
        let prepared = &mut s.kernel.slots.get_mut(&SPACE).prepared;
        for (id, words) in &saved {
            prepared.answers.entry(id.clone()).or_insert_with(|| words.clone());
        }
        prepared.saved = Some(saved);
        return true;
    };
    let writing = space.writing.as_ref().map(|(id, edit)| (id, edit.text.trim())).filter(|(_, words)| !words.is_empty());
    let same = match writing {
        None => *saved == space.prepared.answers,
        Some((id, words)) => {
            let others = space.prepared.answers.iter().filter(|(own, _)| *own != id);
            saved.get(id).is_some_and(|own| own == words)
                && others.clone().count() + 1 == saved.len()
                && others.clone().all(|(own, words)| saved.get(own) == Some(words))
        }
    };
    if same {
        return true;
    }
    let mut answers = space.prepared.answers.clone();
    answers.extend(writing.map(|(id, words)| (id.clone(), words.to_owned())));
    if answers.is_empty() {
        crate::storage::delete(STORE, ANSWERS);
    } else {
        crate::storage::set_json(STORE, ANSWERS, &json!(answers));
    }
    s.kernel.slots.get_mut(&SPACE).prepared.saved = Some(answers);
    true
}

/// The points of a place, in the order they are gone through.
pub(in crate::shell::view::arc) struct Queue<'a> {
    pub(in crate::shell::view::arc) fresh: Vec<&'a Point>,
    pub(in crate::shell::view::arc) old: Vec<&'a Point>,
    pub(in crate::shell::view::arc) aside: Vec<&'a Point>,
}

impl<'a> Queue<'a> {
    pub(super) fn new(s: &App, points: Vec<&'a Point>, aside: Vec<&'a Point>) -> Self {
        let limit = s.now_minute_ms() - OLD;
        let (mut old, mut fresh): (Vec<_>, Vec<_>) = points.into_iter().partition(|own| own.created < limit);
        if fresh.is_empty() {
            std::mem::swap(&mut old, &mut fresh);
        }
        Self { fresh, old, aside }
    }

    pub(super) fn shown(&self, s: &App, place: &str) -> Vec<&'a Point> {
        let open = |part: &str| unfolded(s, place, part);
        let old = self.old.iter().filter(|_| open("old"));
        self.fresh.iter().chain(old).copied().collect()
    }

    pub(in crate::shell::view::arc) fn all(&self) -> impl Iterator<Item = &'a Point> {
        self.fresh.iter().chain(&self.old).chain(&self.aside).copied()
    }

    /// The one to answer now.
    pub(super) fn now(&self, s: &App, place: &str) -> Option<&'a Point> {
        let at = chosen(s, place);
        let known = at.and_then(|id| self.all().find(|own| own.id == id));
        known.or_else(|| self.fresh.iter().copied().find(|own| answer_of(s, own).is_none())).or_else(|| self.fresh.first().copied())
    }
}

pub(in crate::shell::view::arc) fn chosen<'a>(s: &'a App, place: &str) -> Option<&'a str> {
    s.kernel.slots.get(&SPACE).prepared.at.get(place).map(String::as_str)
}

pub(super) fn answer_of<'a>(s: &'a App, own: &Point) -> Option<&'a String> {
    s.kernel.slots.get(&SPACE).prepared.answers.get(&own.id)
}

fn unfolded(s: &App, place: &str, part: &str) -> bool {
    s.kernel.slots.get(&SPACE).prepared.unfolded.contains(&format!("{part}:{place}"))
}

fn queue<'a>(s: &'a App, place: &str) -> Queue<'a> {
    if place == PAGE { everywhere(s) } else { beside::queue(s, place) }
}

/// Shows something else. What was being written stays with its point.
pub(in crate::shell::view::arc) fn go(s: &mut App, place: &str, id: &str, tx: &mut Tx) {
    keep_written(s);
    s.kernel.slots.get_mut(&SPACE).prepared.at.insert(place.to_owned(), id.to_owned());
    tx.instant();
}

/// The next one without an answer, after the one that was just answered.
fn advance(s: &mut App, place: &str, id: &str) {
    let shown = queue(s, place).shown(s, place);
    let at = shown.iter().position(|own| own.id == id).map_or(0, |at| at + 1);
    let (before, after) = shown.split_at(at);
    let mut rest = after.iter().chain(before);
    let next = rest.find(|own| own.id != id && answer_of(s, own).is_none()).map_or(id, |own| own.id.as_str()).to_owned();
    s.kernel.slots.get_mut(&SPACE).prepared.at.insert(place.to_owned(), next);
}

fn choose(s: &mut App, place: &str, id: &str, words: &str, tx: &mut Tx) {
    let space = s.kernel.slots.get_mut(&SPACE);
    if space.sent.contains(id) {
        return;
    }
    space.writing.take_if(|(own, _)| own == id);
    if space.prepared.answers.get(id).is_some_and(|own| own == words) {
        space.prepared.answers.remove(id);
    } else {
        space.prepared.answers.insert(id.to_owned(), words.to_owned());
        advance(s, place, id);
    }
    tx.instant();
}

fn keep_written(s: &mut App) -> Option<String> {
    let space = s.kernel.slots.get_mut(&SPACE);
    let (id, edit) = space.writing.take()?;
    let words = edit.text.trim();
    if words.is_empty() {
        // What was written is taken back. An option chosen before stays.
        let options = space.points.iter().find(|own| own.id == id).map(|own| &own.options);
        if space.prepared.answers.get(&id).is_some_and(|own| options.is_none_or(|options| !options.contains(own))) {
            space.prepared.answers.remove(&id);
        }
        return None;
    }
    space.prepared.answers.insert(id.clone(), words.to_owned());
    Some(id)
}

/// A number answers, unless it is being typed somewhere.
pub(crate) fn key(s: &mut App, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    let rune::Key::Text(text) = &ev.key else { return false };
    // A French keyboard gives a sign for the key of a number, unless it is shifted.
    let place = || DIGITS.iter().position(|own| tx.physical_key() == Some(*own)).filter(|_| !ev.mods.shift).map(|at| at + 1);
    let Some(at) = text.parse::<usize>().ok().filter(|at| (1..=9).contains(at)).or_else(place) else { return false };
    let held = ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || s.composer.focused;
    let menus = s.kernel.slots.get(&crate::session_menu::MENUS);
    let covered = crate::keys::covers_input(s) || menus.confirming().is_some() || menus.rename_dialog_open();
    if held || covered || s.settings_open() || s.kernel.slots.untracked(&SPACE).writing.is_some() {
        return false;
    }
    let place = if todo::shown(s) {
        PAGE.to_owned()
    } else {
        let inside = tx.focused().is_some_and(|own| own.contains("arc-ask") || own.contains("arc-points"));
        let crate::Route::Session { id, .. } = &*s.route else { return false };
        if !inside || !s.side_tab_visible(beside::KEY) {
            return false;
        }
        s.panel_root(id).to_owned()
    };
    // The page may show a conversation instead.
    let own = if place == PAGE { todo::decision(s) } else { queue(s, &place).now(s, &place) };
    let Some(own) = own else { return false };
    let Some(words) = own.options.get(at - 1).cloned() else { return false };
    let id = own.id.clone();
    choose(s, &place, &id, &words, tx);
    true
}

/// The agent's own mark of what it recommends is said by the line.
fn plain(option: &str) -> &str {
    let marks = ["(recommandé)", "(recommandée)", "(recommended)", "(conseillé)"];
    let text = option.trim_end();
    let cut = marks.iter().find_map(|mark| text.strip_suffix(mark));
    cut.map_or(text, str::trim_end)
}

fn small(p: &Pal, key: &str, name: &'static str, glyph: &'static Icon) -> El {
    el().key(key.to_owned())
        .role("button")
        .label_static(name)
        .size(28.0, 28.0)
        .center()
        .radius(6.0)
        .focus_default(p)
        .hover(p.hover)
        .press(p.pressed)
        .child(icon(glyph, 16.0).color(p.icon_muted))
}

/// The decision to take now. `start` is what its first line begins with.
pub(in crate::shell::view::arc) fn card(s: &App, p: &Pal, own: &Point, place: &str, start: El) -> El {
    let space = s.kernel.slots.get(&SPACE);
    let sent = space.sent.contains(&own.id);
    let answer = space.prepared.answers.get(&own.id);
    let shown = queue(s, place).shown(s, place);
    let at = shown.iter().position(|one| one.id == own.id);
    let mut head = row().w_full().h(28.0).center_y().child(start.grow(1.0).shrink().min_w(0.0));
    if place != PAGE && shown.len() > 1 {
        let step = |key: &str, name, glyph, to: Option<&Point>| {
            let button = small(p, key, name, glyph);
            match to.map(|own| (place.to_owned(), own.id.clone())) {
                Some((place, id)) => button.on_press(move |s: &mut App, tx: &mut Tx| go(s, &place, &id, tx)),
                None => button.disabled(true).opacity(0.35),
            }
        };
        let before = at.and_then(|at| at.checked_sub(1)).map(|at| shown[at]);
        let after = at.map_or(0, |at| at + 1);
        head = head
            .child(step("arc-ask-back", tr("Previous", "Précédente"), &BACK, before))
            .child(step("arc-ask-next", tr("Next", "Suivante"), &NEXT, shown.get(after).copied()));
    }
    let anchor = format!("arc-ask-more-{}", own.id);
    let (one, to) = (own.clone(), anchor.clone());
    let more = small(p, &anchor, tr("More", "Plus"), &ic::OUTLINE_DOTS);
    head = head.child(more.menu_button(anchor, move |s: &mut App, tx: &mut Tx| manage(s, one.clone(), to.clone(), tx)).mr(-6.0));

    let mut body = col().w_full().child(head).child(
        text(own.question.clone()).role("heading").font(QUESTION).color(p.text).w_full().wrap().mt(6.0),
    );
    if !own.context.is_empty() {
        body = body.child(text(own.context.clone()).font(UI).color(p.muted).w_full().wrap().mt(6.0));
    }
    let line = |key: String, number: Option<usize>, on: bool| {
        let number = number.map(|own| own.to_string()).unwrap_or_default();
        row()
            .key(key)
            .w_full()
            .min_h(44.0)
            .px(14.0)
            .gap(12.0)
            .center_y()
            .fill(if on { p.layer1 } else { Color::TRANSPARENT })
            .child(text(number).font(UI).color(p.faint).w(9.0).a11y_hidden())
    };
    let check = || icon(&ic::CHECK, 16.0).color(p.success);
    let press = |own: El| own.role("button").focus_inset(p).hover(p.hover).press(p.pressed).disabled(sent);
    let mut lines = Vec::new();
    for (index, option) in own.options.iter().enumerate() {
        let on = answer == Some(option);
        let (place, id, words) = (place.to_owned(), own.id.clone(), option.clone());
        // The first one is what the agent recommends.
        let end = if on {
            Some(check())
        } else {
            (index == 0 && own.options.len() > 1).then(|| text(tr("Advised", "Conseillé")).font(UI).color(p.faint).nowrap())
        };
        let label = text(plain(option).to_owned()).font(UI).color(p.text).grow(1.0).shrink().min_w(0.0).wrap().py(10.0);
        let option = press(line(format!("arc-ask-option-{index}"), Some(index + 1), on))
            .label(plain(option).to_owned())
            .checked(on)
            .on_press(move |s: &mut App, tx: &mut Tx| choose(s, &place, &id, &words, tx));
        lines.push(option.child(label).children(end));
    }
    let hint = if own.options.is_empty() { tr("Your answer…", "Votre réponse…") } else { tr("Another answer…", "Autre réponse…") };
    let written = answer.filter(|words| !own.options.contains(words));
    if let Some((_, edit)) = space.writing.as_ref().filter(|(id, _)| *id == own.id) {
        let to = place.to_owned();
        let field = TextInput::new(edit)
            .label(hint)
            .placeholder(hint)
            .width(None)
            .plain()
            .selection_style(p.field_selection)
            .on_edit_opt(|s: &mut App| s.kernel.slots.get_mut(&SPACE).writing.as_mut().map(|(_, edit)| edit))
            .on_submit(move |s: &mut App, tx: &mut Tx| {
                if let Some(id) = keep_written(s) {
                    advance(s, &to, &id);
                }
                tx.instant();
            })
            .build(&opencode_ui::palette::kit(p))
            .key("arc-ask-field")
            .autofocus();
        lines.push(line("arc-ask-writing".into(), None, false).child(field.grow(1.0).shrink().min_w(0.0)));
    } else {
        let (id, before) = (own.id.clone(), written.cloned().unwrap_or_default());
        let ink = if written.is_some() { p.text } else { p.faint };
        let label = written.cloned().unwrap_or_else(|| hint.to_owned());
        let write = press(line("arc-ask-write".into(), None, written.is_some()))
            .label(label.clone())
            .on_press(move |s: &mut App, tx: &mut Tx| {
                let mut edit = TextEdit::new(before.as_str());
                edit.focused = true;
                s.composer.focused = false;
                keep_written(s);
                s.kernel.slots.get_mut(&SPACE).writing = Some((id.clone(), edit));
                tx.instant();
            })
            .child(text(label).font(UI).color(ink).grow(1.0).shrink().min_w(0.0).wrap().py(10.0))
            .children(written.map(|_| check()));
        lines.push(write);
    }
    let lines = lines.into_iter().enumerate().map(|(index, own)| {
        let rule = (index > 0).then(|| rune::hairline(p.border_muted));
        col().key(format!("arc-ask-line-{index}")).w_full().children(rule).child(own)
    });
    let frame = col().key("arc-ask-options").w_full().mt(16.0).radius(10.0).box_shadow(Pal::ring_in(p.border)).clip_corners([10.0; 4]);
    body.key(format!("arc-ask-{}", own.id)).child(frame.children(lines))
}

fn manage(s: &mut App, own: Point, anchor: String, tx: &mut Tx) {
    let page = todo::shown(s);
    let mut menu = Menu::new(own.question.clone()).align(Align::End).min_width(230.0);
    if own.message.is_some() && !page {
        menu = menu.item(Item::new("see", tr("See the reply it comes from", "Voir la réponse d’origine")));
    }
    if page {
        menu = menu.item(Item::new("open", tr("Open the conversation", "Ouvrir la conversation")));
    }
    let wait = if own.later { tr("Bring it back now", "Remettre maintenant") } else { tr("Ask me again tomorrow", "Me le redemander demain") };
    let menu = menu.item(Item::new("later", wait)).item(Item::new("drop", tr("Stop asking me", "Ne plus me le demander")));
    popup::open_drawn(s, menu, anchor, tx, move |s: &mut App, picked, tx| {
        let server = crate::servers::runtime::active(s).clone();
        match picked {
            Some("see") => {
                if let Some(message) = own.message.clone() {
                    crate::plugin_host::services::timeline::scroll_to_message(s, server, own.session.clone(), message, true, tx);
                }
            }
            Some("open") => s.open_session(&server, &own.session, tx),
            Some("later") => {
                send(s, &own.id, "PUT", Some(json!({"later":!own.later})), tx);
            }
            Some("drop") => send(s, &own.id, "DELETE", None, tx),
            _ => {}
        }
    });
}

/// A decision in a list: its question, then its answer once it has one.
pub(in crate::shell::view::arc) fn title(s: &App, p: &Pal, own: &Point, place: &str, on: bool) -> El {
    let answer = answer_of(s, own);
    let (to, id) = (place.to_owned(), own.id.clone());
    let sign = answer.map(|_| icon(&ic::CHECK, 16.0).color(p.success));
    let end = match answer {
        Some(words) => text(plain(words).to_owned()).font(UI).color(p.faint).truncate_fade().max_w(130.0),
        None => text(todo::ago(s, own.created)).font(UI).color(p.faint).nowrap(),
    };
    let end = (answer.is_some() || place == PAGE).then_some(end);
    entry(p, format!("arc-ask-title-{}", own.id), &own.question, on)
        .on_press(move |s: &mut App, tx: &mut Tx| go(s, &to, &id, tx))
        .children(sign)
        .child(text(own.question.clone()).font(UI).color(p.text).truncate_fade().grow(1.0).shrink().min_w(0.0))
        .children(end)
}

/// A line of a list that shows something else.
pub(in crate::shell::view::arc) fn entry(p: &Pal, key: String, label: &str, on: bool) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .w_full()
        .h(36.0)
        .px(10.0)
        .gap(9.0)
        .radius(8.0)
        .center_y()
        .fill(if on { p.pressed } else { Color::TRANSPARENT })
        .focus_inset(p)
        .hover(p.hover)
        .press(p.pressed)
}

pub(in crate::shell::view::arc) fn heading(p: &Pal, name: String) -> El {
    text(name).role("heading").font(UI).color(p.faint).truncate_fade().w_full().px(10.0).pb(3.0)
}

/// The older ones and those put aside, each behind a line that says how many they are.
pub(in crate::shell::view::arc) fn folds(s: &App, p: &Pal, queue: &Queue, place: &str, now: Option<&str>) -> Option<El> {
    let parts = [
        ("old", &queue.old, tr("older than a week", "de plus d’une semaine")),
        ("aside", &queue.aside, tr("put aside", "à revoir plus tard")),
    ];
    let parts = parts.into_iter().filter(|(_, points, _)| !points.is_empty());
    let parts = parts.map(|(part, points, name)| {
        let key = format!("{part}:{place}");
        let open = unfolded(s, place, part);
        let name = format!("{} {name}", points.len());
        let glyph = if open { &ic::CHEVRON_DOWN } else { &NEXT };
        let fold = entry(p, format!("arc-ask-fold-{part}"), &name, false)
            .expanded(open)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                let unfolded = &mut s.kernel.slots.get_mut(&SPACE).prepared.unfolded;
                if !unfolded.remove(&key) {
                    unfolded.insert(key.clone());
                }
                tx.instant();
            })
            .child(text(name).font(UI).color(p.muted).grow(1.0))
            .child(icon(glyph, 16.0).color(p.icon_muted));
        let rows = points.iter().filter(|_| open).map(|own| title(s, p, own, place, now == Some(&own.id)));
        col().w_full().child(fold).children(rows)
    });
    let parts = parts.collect::<Vec<_>>();
    (!parts.is_empty()).then(|| col().key("arc-ask-folds").w_full().children(parts))
}

/// In the order they were raised. What is being written counts as it stands.
fn ready(space: &Space, place: &str) -> Vec<(String, String, String)> {
    let mut points = space.points.iter().filter(|own| place == PAGE || own.session == place).collect::<Vec<_>>();
    points.sort_by_key(|own| own.created);
    let answers = points.into_iter().filter_map(|own| {
        let writing = space.writing.as_ref().filter(|(id, _)| *id == own.id).map(|(_, edit)| edit.text.trim());
        let kept = space.prepared.answers.get(&own.id);
        let text = match writing {
            Some("") => kept.filter(|text| own.options.contains(text)).cloned(),
            Some(text) => Some(text.to_owned()),
            None => kept.cloned(),
        }?;
        Some((own.session.clone(), own.id.clone(), text))
    });
    answers.collect()
}

/// The only button, which is not there before the first answer.
pub(in crate::shell::view::arc) fn foot(s: &App, p: &Pal, place: &str) -> Option<El> {
    let space = s.kernel.slots.get(&SPACE);
    let ready = ready(space, place);
    let name = match ready.len() {
        0 => return None,
        1 => tr("Send my answer", "Envoyer ma réponse").to_owned(),
        count => format!("{} {count} {}", tr("Send my", "Envoyer mes"), tr("answers", "réponses")),
    };
    let sent = ready.iter().any(|(_, id, _)| space.sent.contains(id));
    let to = place.to_owned();
    let button = widgets::button(name, ButtonVariant::Contrast)
        .disabled(sent)
        .on_press(move |s: &mut App, tx: &mut Tx| leave(s, &to, tx))
        .build(&opencode_ui::palette::kit(p))
        .key("arc-ask-send")
        .h(40.0)
        .w_full();
    Some(row().key("arc-ask-foot").w_full().child(button))
}

/// One message for each conversation.
fn leave(s: &mut App, place: &str, tx: &mut Tx) {
    let space = s.kernel.slots.get_mut(&SPACE);
    let mut sessions = HashMap::<String, Vec<(String, String)>>::new();
    for (session, id, text) in ready(space, place) {
        if space.sent.insert(id.clone()) {
            sessions.entry(session).or_default().push((id, text));
        }
    }
    for (session, answers) in sessions {
        let ids = answers.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
        let answers = answers.iter().map(|(id, text)| json!({"id":id,"text":text})).collect::<Vec<_>>();
        s.job_async(move |server| async move {
            let done = server.write("POST", "/api/experimental/point", Some(json!({"answers":answers}))).await;
            Box::new(move |s: &mut App, tx: &mut Tx| {
                let space = s.kernel.slots.get_mut(&SPACE);
                space.sent.retain(|id| !ids.contains(id));
                space.stale = true;
                match done {
                    Ok(_) => {
                        space.replace(|own| !ids.contains(&own.id));
                        space.prepared.left = Some(session);
                    }
                    Err(error) => {
                        let why = crate::errors::said(s, "", &error);
                        crate::status_toast::fail(s, tr("Your answers did not leave", "Vos réponses ne sont pas parties"), why);
                    }
                }
                tx.instant();
            }) as crate::jobs::Apply
        });
    }
    tx.instant();
}
