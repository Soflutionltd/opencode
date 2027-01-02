//! What one conversation left the user to decide, beside it: a tab of its side panel, a count in its
//! header, and a reminder under each reply that raised a point. Answers are chosen here one by one,
//! then sent together, so that the agent is asked to go on only once.
use super::*;
use opencode_feature_panels::{PanelLauncherDesc, PanelRegistration, PanelSessionCtx, PanelTabDesc, PanelViewCtx, SessionPane};
use opencode_kit::model::Message;
use session_view::timeline::MessageFooterInfo;

pub(crate) const PLUGIN: &str = "arc-points";
const TAB: &str = "open";
pub(super) const KEY: &str = "arc-points:open";
/// Before Review (10).
const ORDER: i32 = 5;
const WIDTH: f32 = 420.0;
/// Points kept before replies were recorded come from the same one when they are this close.
const TOGETHER: i64 = 60_000;

pub(crate) fn registration() -> PanelRegistration {
    PanelRegistration::new(PLUGIN, ORDER, SessionPane::Side, true).with_default_width(WIDTH)
}

/// Changes with everything the panel shows.
pub(crate) fn version(s: &App) -> u64 {
    s.kernel.slots.version(&SPACE)
}

/// Changes with the points and when one comes back, and is 0 without any.
pub(crate) fn stamp(s: &App) -> u64 {
    let space = s.kernel.slots.get(&SPACE);
    if space.points.is_empty() { 0 } else { (space.revision << 16) + points(s, false).len() as u64 }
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
    // The first one it gave comes first.
    let raised = raised.rev().map(|own| own.id.clone()).collect::<Vec<_>>();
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
        .ml(-10.0)
        .focus_default(p)
        .hover(p.hover)
        .press(p.pressed)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            if let Some(first) = raised.first() {
                card::go(s, &sid, first, tx);
            }
            show(s, &sid, tx);
        })
        .child(icon(&todo::TRAY, 15.0).color(p.icon_muted))
        .child(text(words).font(UI_MED).color(p.muted).nowrap());
    Some(row().w_full().child(chip))
}

/// Those of the last reply first. Each reply keeps the order it gave them.
pub(super) fn queue<'a>(s: &'a App, session: &str) -> card::Queue<'a> {
    let mut points = of(s, session, false);
    points.reverse();
    let together = |a: &Point, b: &Point| match (&a.message, &b.message) {
        (Some(a), Some(b)) => a == b,
        (None, None) => (a.created - b.created).abs() < TOGETHER,
        _ => false,
    };
    let raised = |own: &Point| points.iter().find(|one| together(one, own)).map_or(own.created, |one| one.created);
    let mut ordered = points.iter().map(|own| (raised(own), *own)).collect::<Vec<_>>();
    ordered.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    card::Queue::new(s, ordered.into_iter().map(|(_, own)| own).collect(), of(s, session, true))
}

pub(crate) fn render(s: &App, p: &Pal, ctx: &PanelViewCtx<'_>) -> El {
    let sid = s.panel_root(ctx.session_id);
    let queue = queue(s, sid);
    let pane = col().key("arc-points").w_full().h_full();
    let chosen = card::chosen(s, sid).and_then(|id| queue.aside.iter().find(|own| own.id == id));
    let Some(own) = queue.now(s, sid).filter(|_| !queue.fresh.is_empty() || chosen.is_some()) else {
        let left = s.kernel.slots.get(&SPACE).prepared.left.as_deref() == Some(sid);
        let (name, about) = match left {
            true => (tr("All done", "Tout est traité"), tr("The agent has your answers.", "L’agent a reçu vos réponses.")),
            false => (
                tr("Nothing is waiting for you", "Rien ne vous attend"),
                tr("The decisions of this conversation arrive here.", "Les décisions de cette conversation arrivent ici."),
            ),
        };
        let empty = col()
            .key("arc-points-empty")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(24.0)
            .gap(4.0)
            .center()
            .children(left.then(|| icon(&ic::CHECK, 24.0).color(p.success).mb(6.0)))
            .child(text(name).font(TextStyle::new(15.0, 600.0).lh(22.0)).color(p.text))
            .child(text(about).font(UI).color(p.muted).wrap());
        let folds = card::folds(s, p, &queue, sid, None).map(|own| col().w_full().px(10.0).pb(12.0).child(own));
        return pane.child(empty).children(folds);
    };
    let shown = queue.shown(s, sid);
    let start = match shown.iter().position(|one| one.id == own.id) {
        Some(at) if shown.len() > 1 => format!("{} {} {}", at + 1, tr("of", "sur"), shown.len()),
        _ => String::new(),
    };
    let start = text(start).font(UI).color(p.faint);
    let card = card::card(s, p, own, sid, start);
    // The others: those to answer, then those that are ready.
    let others = queue.fresh.iter().filter(|one| one.id != own.id);
    let (done, next): (Vec<_>, Vec<_>) = others.partition(|own| card::answer_of(s, own).is_some());
    let part = |name: &str, points: Vec<&&Point>| {
        let rows = points.iter().map(|own| card::title(s, p, own, sid, false)).collect::<Vec<_>>();
        (!rows.is_empty()).then(|| col().w_full().child(card::heading(p, name.to_owned())).children(rows))
    };
    let rest = col()
        .key("arc-points-rest")
        .w_full()
        .mx(-10.0)
        .gap(14.0)
        .children(part(tr("Next", "Ensuite"), next))
        .children(part(tr("Your answers", "Vos réponses"), done))
        .children(card::folds(s, p, &queue, sid, Some(&own.id)));
    let body = col().key("arc-points-body").w_full().px(22.0).pt(14.0).pb(18.0).gap(24.0).child(card).child(rest);
    let view = col().w_full().grow(1.0).shrink().min_h(0.0);
    let list = opencode_ui::scroller::scroller("arc-points-scroll").build::<App>(p, view, body);
    pane.child(list).children(card::foot(s, p, sid).map(|own| own.px(22.0).pt(10.0).pb(16.0)))
}
