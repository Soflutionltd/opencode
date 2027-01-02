//! What one conversation left the user to decide, beside it: a tab of its side panel, a count in its
//! header, and a reminder under each reply that raised a point. Answers are chosen here one by one,
//! then sent together, so that the agent is asked to go on only once.
use super::*;
use opencode_feature_panels::{PanelLauncherDesc, PanelRegistration, PanelSessionCtx, PanelTabDesc, PanelViewCtx, SessionPane};
use opencode_kit::model::Message;
use session_view::timeline::MessageFooterInfo;

pub(crate) const PLUGIN: &str = "arc-points";
const TAB: &str = "open";
const KEY: &str = "arc-points:open";
/// Before Review (10).
const ORDER: i32 = 5;
const WIDTH: f32 = 400.0;
/// Points kept before replies were recorded come from the same one when they are this close.
const TOGETHER: i64 = 60_000;
/// A written answer shows its start on its button.
const WRITTEN: usize = 32;

/// What is being prepared, in every conversation.
#[derive(Default)]
pub(super) struct Prepared {
    /// Answers chosen and not sent yet, by point.
    answers: HashMap<String, String>,
    /// Older points shown whole.
    unfolded: HashSet<String>,
}

impl Prepared {
    pub(super) fn keep(&mut self, points: &[Point]) {
        self.answers.retain(|id, _| points.iter().any(|own| own.id == *id));
        self.unfolded.retain(|id| points.iter().any(|own| own.id == *id));
    }
}

pub(crate) fn registration() -> PanelRegistration {
    PanelRegistration::new(PLUGIN, ORDER, SessionPane::Side, true).with_default_width(WIDTH)
}

/// Changes with everything the panel shows.
pub(crate) fn version(s: &App) -> u64 {
    s.kernel.slots.version(&SPACE)
}

/// Changes with the points alone, and is 0 without any.
pub(crate) fn stamp(s: &App) -> u64 {
    let space = s.kernel.slots.get(&SPACE);
    if space.points.is_empty() { 0 } else { space.revision }
}

/// Those of a conversation, the newest first.
fn of<'a>(s: &'a App, session: &str, later: bool) -> Vec<&'a Point> {
    let mut points = points(s, later);
    points.retain(|own| own.session == session);
    points.reverse();
    points
}

pub(crate) fn launchers(s: &App, ctx: &PanelSessionCtx<'_>) -> Vec<PanelLauncherDesc> {
    let count = of(s, s.panel_root(ctx.session_id), false).len();
    if count == 0 {
        return Vec::new();
    }
    let about = match count {
        1 => tr("1 decision waits in this conversation", "1 décision attend dans cette conversation").to_owned(),
        _ => format!("{count} {}", tr("decisions wait in this conversation", "décisions attendent dans cette conversation")),
    };
    vec![PanelLauncherDesc::new(TAB, todo::name(), &todo::TRAY, ORDER).description(Some(about)).opened(!ctx.open_ids.is_empty())]
}

pub(crate) fn list(s: &App, ctx: &PanelSessionCtx<'_>) -> Vec<PanelTabDesc> {
    let count = of(s, s.panel_root(ctx.session_id), false).len();
    let own = ctx.open_ids.iter().take(1);
    own.map(|id| {
        let tab = PanelTabDesc::new(id.clone(), todo::name()).icon(&todo::TRAY);
        if count > 0 { tab.badge(count.to_string()) } else { tab }
    })
    .collect()
}

fn show(s: &mut App, session: &str, tx: &mut Tx) {
    let root = s.panel_root(session).to_owned();
    s.show_side_tab(&root, KEY, Some(SessionPane::Side));
    tx.follow_edge();
}

/// How many points wait, in the header of their conversation.
pub(in crate::shell::view) fn count(s: &App, p: &Pal, session: &str) -> Option<El> {
    let count = of(s, session, false).len();
    if count == 0 {
        return None;
    }
    let sid = session.to_owned();
    let name = format!("{}, {count}", todo::name());
    let button = row()
        .key("arc-points-count")
        .role("button")
        .label(name)
        .help(tr("What this conversation left you to decide", "Ce que cette conversation vous laisse à décider"))
        .h(28.0)
        .px(6.0)
        .gap(5.0)
        .radius(6.0)
        .center_y()
        .focus_inset(p)
        .hover(p.hover)
        .press(p.pressed)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            if s.side_tab_visible(KEY) {
                s.hide_side_tab(KEY, tx);
            } else {
                show(s, &sid, tx);
            }
        })
        .child(icon(&todo::TRAY, 16.0).color(p.icon_muted))
        .child(text(count.to_string()).font(UI_MED).color(p.text));
    Some(button)
}

/// Under a finished reply, the points it raised that still wait.
pub(in crate::shell::view) fn reminder(s: &App, p: &Pal, info: &MessageFooterInfo<'_>) -> Option<El> {
    let _paused = rune::tracked::Paused::new();
    if !info.completed {
        return None;
    }
    let points = of(s, info.session_id, false);
    if points.iter().all(|own| own.message.is_none()) {
        return None;
    }
    let told = s.transcripts.get(info.session_id)?;
    let from = told.hot_index_of(info.message_id)?;
    let turn = told.messages[from..].iter().take_while(|own| !matches!(own, Message::User { .. } | Message::Note { .. }));
    let turn = turn.map(Message::id).collect::<HashSet<_>>();
    let raised = points.iter().filter(|own| own.message.as_deref().is_some_and(|id| turn.contains(id)));
    let raised = raised.map(|own| own.id.clone()).collect::<Vec<_>>();
    let words = match raised.len() {
        0 => return None,
        1 => tr("1 decision for you", "1 point à trancher").to_owned(),
        count => format!("{count} {}", tr("decisions for you", "points à trancher")),
    };
    let sid = info.session_id.to_owned();
    let chip = row()
        .key("arc-points-reminder")
        .role("button")
        .label(words.clone())
        .h(28.0)
        .px(10.0)
        .gap(7.0)
        .radius(7.0)
        .center_y()
        .fill(p.layer1)
        .focus_default(p)
        .hover(p.hover)
        .press(p.pressed)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            s.kernel.slots.get_mut(&SPACE).prepared.unfolded.extend(raised.iter().cloned());
            show(s, &sid, tx);
        })
        .child(icon(&todo::TRAY, 15.0).color(p.icon_muted))
        .child(text(words).font(UI_MED).color(p.muted).nowrap());
    Some(row().w_full().child(chip))
}

pub(crate) fn render(s: &App, p: &Pal, ctx: &PanelViewCtx<'_>) -> El {
    let sid = s.panel_root(ctx.session_id);
    let (waiting, aside) = (of(s, sid, false), of(s, sid, true));
    let pane = col().key("arc-points").w_full().h_full();
    if waiting.is_empty() && aside.is_empty() {
        let empty = col()
            .key("arc-points-empty")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(24.0)
            .gap(4.0)
            .center()
            .child(text(tr("Nothing is waiting for you", "Rien ne vous attend")).font(UI_MED).color(p.text))
            .child(text(tr("The decisions of this conversation arrive here.", "Les décisions de cette conversation arrivent ici.")).font(UI).color(p.muted).wrap());
        return pane.child(empty);
    }
    let newest = waiting.first().copied();
    let latest = |own: &Point| {
        newest.is_some_and(|new| match (&new.message, &own.message) {
            (Some(new), Some(own)) => new == own,
            (None, None) => new.created - own.created < TOGETHER,
            _ => false,
        })
    };
    let (new, old): (Vec<&Point>, Vec<&Point>) = waiting.iter().partition(|own| latest(own));
    // A few of them need no order.
    let split = !old.is_empty() && waiting.len() > 3;
    // Those of one reply stay in the order it gave them.
    let new = new.into_iter().rev();
    let (new, old) = if split { (new.collect(), old) } else { (new.chain(old).collect::<Vec<_>>(), vec![]) };
    let part = |key: &'static str, name: Option<&'static str>, points: Vec<&Point>, whole: bool| {
        let name = name.map(|own| text(own).role("heading").font(UI).color(p.faint).px(10.0).pb(4.0));
        let rows = points.into_iter().enumerate().map(|(index, own)| {
            let line = (index > 0).then(|| rune::hairline(p.border_muted));
            col().key(format!("arc-point-{}", own.id)).w_full().children(line).child(point(s, p, own, whole))
        });
        col().key(key).w_full().children(name).children(rows)
    };
    let mut body = col().key("arc-points-body").w_full().px(10.0).py(12.0).gap(16.0);
    if !new.is_empty() {
        let name = split.then(|| tr("Most recent", "Les plus récents"));
        body = body.child(part("arc-points-new", name, new, true));
    }
    if !old.is_empty() {
        body = body.child(part("arc-points-old", Some(tr("Earlier", "Plus anciens")), old, false));
    }
    if !aside.is_empty() {
        body = body.child(part("arc-points-aside", Some(tr("Later", "Plus tard")), aside, false));
    }
    let view = col().w_full().grow(1.0).shrink().min_h(0.0);
    let list = opencode_ui::scroller::scroller("arc-points-scroll").build::<App>(p, view, body);
    pane.child(list).children(foot(s, p, sid))
}

fn point(s: &App, p: &Pal, own: &Point, whole: bool) -> El {
    let kit = &opencode_ui::palette::kit(p);
    let space = s.kernel.slots.get(&SPACE);
    let chosen = space.prepared.answers.get(&own.id);
    let open = whole || chosen.is_some() || space.prepared.unfolded.contains(&own.id);
    let sent = space.sent.contains(&own.id);
    let when = text(todo::ago(s, own.created)).font(UI).color(p.faint).nowrap();
    let asked = text(own.question.clone()).font(UI_MED).color(p.text).grow(1.0).shrink().min_w(0.0);
    let heading = row().w_full().gap(12.0);
    if !open {
        let id = own.id.clone();
        return heading
            .key("fold")
            .role("button")
            .label(own.question.clone())
            .expanded(false)
            .px(10.0)
            .py(10.0)
            .radius(8.0)
            .focus_inset(p)
            .hover(p.hover)
            .press(p.pressed)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                s.kernel.slots.get_mut(&SPACE).prepared.unfolded.insert(id.clone());
                tx.instant();
            })
            .child(asked.wrap())
            .child(when);
    }
    let mut body = col().key("open").w_full().px(10.0).py(10.0).gap(4.0).child(heading.child(asked.wrap()).child(when));
    if !own.context.is_empty() {
        body = body.child(text(own.context.clone()).font(UI).color(p.muted).w_full().wrap());
    }
    let choose = |words: String, on: bool| {
        let id = own.id.clone();
        move |s: &mut App, tx: &mut Tx| {
            let space = s.kernel.slots.get_mut(&SPACE);
            space.writing.take_if(|(own, _)| *own == id);
            if on {
                space.prepared.answers.remove(&id);
            } else {
                space.prepared.answers.insert(id.clone(), words.clone());
            }
            tx.instant();
        }
    };
    let button = |words: &str, on: bool| {
        let name = if on { format!("✓ {words}") } else { words.to_owned() };
        widgets::button(name, if on { ButtonVariant::Contrast } else { ButtonVariant::Neutral }).disabled(sent)
    };
    let mut answers = row().w_full().gap(7.0).flex_wrap().center_y();
    for (index, option) in own.options.iter().enumerate() {
        let on = chosen == Some(option);
        let option = button(option, on).on_press(choose(option.clone(), on));
        answers = answers.child(option.build(kit).key(format!("option-{index}")));
    }
    // One of the user's own, which can be written again.
    let written = chosen.filter(|own_words| !own.options.contains(own_words));
    let writing = space.writing.as_ref().filter(|(id, _)| *id == own.id);
    if writing.is_none() {
        let (id, before) = (own.id.clone(), written.cloned().unwrap_or_default());
        let name = written.map_or_else(
            || tr("Answer…", "Répondre…").to_owned(),
            |words| match words.chars().count() > WRITTEN {
                true => format!("{}…", words.chars().take(WRITTEN).collect::<String>().trim_end()),
                false => words.clone(),
            },
        );
        let write = button(&name, written.is_some()).on_press(move |s: &mut App, tx: &mut Tx| {
            let mut edit = TextEdit::new(before.as_str());
            edit.focused = true;
            s.composer.focused = false;
            // What is being written for another point stays with it.
            keep_written(s, tx);
            s.kernel.slots.get_mut(&SPACE).writing = Some((id.clone(), edit));
            tx.instant();
        });
        answers = answers.child(write.build(kit).key("write"));
    }
    body = body.child(answers.pt(5.0));
    if let Some((_, edit)) = writing {
        let hint = tr("Your answer", "Votre réponse");
        let field = TextInput::new(edit)
            .label(hint)
            .placeholder(hint)
            .width(None)
            .large()
            .selection_style(p.field_selection)
            .on_edit_opt(|s: &mut App| s.kernel.slots.get_mut(&SPACE).writing.as_mut().map(|(_, edit)| edit))
            .on_submit(keep_written)
            .build(kit)
            .key("field")
            .autofocus();
        let done = widgets::button(tr("OK", "OK"), ButtonVariant::Contrast)
            .disabled(sent || edit.text.trim().is_empty())
            .on_press(keep_written)
            .build(kit)
            .key("field-ok");
        body = body.child(row().w_full().pt(4.0).gap(8.0).center_y().child(field.grow(1.0).shrink().min_w(0.0)).child(done));
    }
    let quiet = |key: &str, name: &'static str| todo::action(p, key.to_owned(), name).disabled(sent);
    let mut foot = row().w_full().pt(2.0).ml(-8.0).gap(2.0).center_y();
    if let Some(message) = own.message.clone() {
        let sid = own.session.clone();
        foot = foot.child(quiet("see", tr("See the reply", "Voir la réponse")).on_press(move |s: &mut App, tx: &mut Tx| {
            let server = crate::servers::runtime::active(s).clone();
            crate::plugin_host::services::timeline::scroll_to_message(s, server, sid.clone(), message.clone(), true, tx);
        }));
    }
    let (id, later) = (own.id.clone(), !own.later);
    let name = if own.later { tr("Bring back", "Remettre") } else { tr("Later", "Plus tard") };
    foot = foot.child(quiet("later", name).on_press(move |s: &mut App, tx: &mut Tx| {
        if later {
            let space = s.kernel.slots.get_mut(&SPACE);
            space.prepared.answers.remove(&id);
            space.writing.take_if(|(own, _)| *own == id);
        }
        send(s, &id, "PUT", "", Some(json!({"later":later})), tx);
    }));
    let id = own.id.clone();
    foot = foot.child(quiet("drop", tr("Give up", "Abandonner")).on_press(move |s: &mut App, tx: &mut Tx| send(s, &id, "DELETE", "", None, tx)));
    body.child(foot)
}

/// Takes the written words as the answer, to be sent with the others.
fn keep_written(s: &mut App, tx: &mut Tx) {
    let space = s.kernel.slots.get_mut(&SPACE);
    if let Some((id, edit)) = space.writing.take_if(|(_, edit)| !edit.text.trim().is_empty()) {
        space.prepared.answers.insert(id, edit.text.trim().to_owned());
    }
    tx.instant();
}

/// The answers ready to leave. Nothing is there before the first one.
fn foot(s: &App, p: &Pal, session: &str) -> Option<El> {
    let space = s.kernel.slots.get(&SPACE);
    let ready = ready(space, session);
    let count = ready.len();
    if count == 0 {
        return None;
    }
    let sent = ready.iter().any(|(id, _)| space.sent.contains(id));
    let (words, name) = match count {
        1 => (tr("1 answer ready", "1 réponse prête").to_owned(), tr("Send", "Envoyer")),
        _ => (format!("{count} {}", tr("answers ready", "réponses prêtes")), tr("Send together", "Envoyer ensemble")),
    };
    let sid = session.to_owned();
    let button = widgets::button(name, ButtonVariant::Contrast).disabled(sent).on_press(move |s: &mut App, tx: &mut Tx| leave(s, &sid, tx));
    let line = row()
        .key("arc-points-ready")
        .w_full()
        .px(16.0)
        .py(10.0)
        .center_y()
        .child(text(words).role("status").font(UI).color(p.muted).grow(1.0))
        .child(button.build(&opencode_ui::palette::kit(p)).key("arc-points-send"));
    Some(col().key("arc-points-foot").w_full().child(rune::hairline(p.border_muted)).child(line))
}

/// In the order they were raised. What is being written counts as it stands.
fn ready(space: &Space, session: &str) -> Vec<(String, String)> {
    let mut points = space.points.iter().filter(|own| own.session == session).collect::<Vec<_>>();
    points.sort_by_key(|own| own.created);
    let writing = |id: &str| {
        let text = space.writing.as_ref().filter(|(own, _)| own == id).map(|(_, edit)| edit.text.trim());
        text.filter(|text| !text.is_empty()).map(str::to_owned)
    };
    let answers = points.into_iter().filter_map(|own| {
        let text = writing(&own.id).or_else(|| space.prepared.answers.get(&own.id).cloned())?;
        Some((own.id.clone(), text))
    });
    answers.collect()
}

fn leave(s: &mut App, session: &str, tx: &mut Tx) {
    let space = s.kernel.slots.get_mut(&SPACE);
    let answers = ready(space, session);
    if answers.is_empty() || answers.iter().any(|(id, _)| space.sent.contains(id)) {
        return;
    }
    let ids = answers.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
    space.sent.extend(ids.iter().cloned());
    let answers = answers.iter().map(|(id, text)| json!({"id":id,"text":text})).collect::<Vec<_>>();
    s.job_async(move |server| async move {
        let done = server.write("POST", "/api/experimental/point", Some(json!({"answers":answers}))).await;
        Box::new(move |s: &mut App, tx: &mut Tx| {
            let space = s.kernel.slots.get_mut(&SPACE);
            space.sent.retain(|id| !ids.contains(id));
            space.stale = true;
            match done {
                Ok(_) => space.replace(|own| !ids.contains(&own.id)),
                Err(error) => {
                    let why = crate::errors::said(s, "", &error);
                    crate::status_toast::fail(s, tr("Your answers did not leave", "Vos réponses ne sont pas parties"), why);
                }
            }
            tx.instant();
        }) as crate::jobs::Apply
    });
    tx.instant();
}
