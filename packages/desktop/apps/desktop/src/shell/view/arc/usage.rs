//! The inspector follows the selected account. Nothing is persisted in the workspace.
use super::*;
use opencode_kernel::Slot;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};
mod reader;
use reader::{Account, Snapshot, Target, Window};

const INTERVAL: Duration = Duration::from_secs(300);
const RETRY: Duration = Duration::from_secs(45);
static CACHE: Slot<Cache> = Slot::new();
static DETAILS: Slot<Details> = Slot::new();

#[derive(Default)]
enum Details {
    #[default]
    Closed,
    Open,
}
#[derive(Default)]
enum Cache {
    #[default]
    Empty,
    Fetching(Receiver<(Instant, Snapshot)>),
    Ready(Instant, Box<Snapshot>),
}
pub(crate) fn register(builder: &mut opencode_kernel::KernelBuilder<App>) {
    builder.register_slot(&CACHE);
    builder.register_slot(&DETAILS);
}

enum Event {
    Refresh,
    Complete(Instant, Box<Snapshot>),
}

fn target(s: &App) -> Option<Target> {
    if !crate::servers::runtime::is_local_sidecar(crate::servers::runtime::active(s)) {
        return None;
    }
    let directory = s.composer_directory();
    let integrations = s
        .integrations(Some(&directory))
        .or_else(|| s.integrations(None))?;
    let account = s.with_selection(|_, provider, model, _| {
        let integration = s
            .composer_ext
            .pickers
            .catalog
            .provider_integrations
            .get(provider)
            .map_or(provider, String::as_str);
        let conn = integrations
            .iter()
            .find(|item| item.id == integration)?
            .connections
            .first()?;
        if !conn.credential || conn.status.is_some() || conn.id.is_empty() {
            return None;
        }
        match (provider, integration, conn.method.as_str()) {
            ("openai" | "openai-plan" | "chatgpt", "openai", "oauth") => {
                Some(Account::ChatGpt(conn.id.clone()))
            }
            ("claude-agent", "claude-agent", "external") => Some(Account::Claude {
                id: conn.id.clone(),
                model: model.to_owned(),
            }),
            _ => None,
        }
    })?;
    Some(Target { directory, account })
}

fn interval(snapshot: &Snapshot) -> Duration {
    if snapshot.target.is_some() && snapshot.windows.is_empty() {
        return RETRY;
    }
    INTERVAL
}

fn step(s: &mut App, event: Event, tx: &mut Tx) {
    let state = match event {
        Event::Refresh => {
            let (send, recv) = mpsc::sync_channel(1);
            let wake = rune::Tracked::untracked(&s.waker).clone();
            let selected = target(s);
            let server = crate::servers::runtime::own_server().filter(|server| server.is_local());
            let worker = std::thread::Builder::new()
                .name("arc-usage".into())
                .spawn(move || {
                    let snapshot = reader::read(selected, server);
                    if send.send((Instant::now(), snapshot)).is_ok()
                        && let Some(wake) = wake
                    {
                        wake();
                    }
                });
            if worker.is_ok() {
                tx.wake_after(RETRY);
            } else {
                // A failed spawn drops the sender. Handle it like a disconnected worker.
                tx.instant();
            }
            Cache::Fetching(recv)
        }
        Event::Complete(read_at, snapshot) => {
            tx.wake_after(interval(&snapshot).saturating_sub(read_at.elapsed()));
            Cache::Ready(read_at, snapshot)
        }
    };
    *s.kernel.slots.get_mut(&CACHE) = state;
}

pub(crate) fn poll(s: &mut App, tx: &mut Tx) -> bool {
    if !enabled() || !s.live() || s.window.is_settings() || !s.shows_sidebar() || !*s.sidebar_open {
        return false;
    }
    let event = match s.kernel.slots.untracked(&CACHE) {
        Cache::Ready(at, snapshot)
            if at.elapsed() < interval(snapshot) && snapshot.target == target(s) =>
        {
            return false;
        }
        Cache::Fetching(rx) => match rx.try_recv() {
            // The sidebar may have been collapsed while the worker was reading.
            Ok((read_at, snapshot))
                if read_at.elapsed() >= interval(&snapshot) || snapshot.target != target(s) =>
            {
                Event::Refresh
            }
            Ok((read_at, snapshot)) => Event::Complete(read_at, Box::new(snapshot)),
            Err(TryRecvError::Disconnected) => Event::Complete(
                Instant::now(),
                Box::new(Snapshot {
                    target: target(s),
                    ..Snapshot::default()
                }),
            ),
            Err(TryRecvError::Empty) => return false,
        },
        _ => Event::Refresh,
    };
    step(s, event, tx);
    true
}

pub(in crate::shell::view) fn stamp(s: &App) -> u64 {
    use std::hash::{Hash, Hasher};
    if !enabled() || !s.shows_sidebar() {
        return 0;
    }
    let mut stamp = std::collections::hash_map::DefaultHasher::new();
    s.with_selection(|_, provider, id, _| (provider, id).hash(&mut stamp));
    (
        s.kernel.slots.version(&CACHE),
        s.kernel.slots.version(&DETAILS),
        s.catalogs_stamp(),
    )
        .hash(&mut stamp);
    stamp.finish()
}

struct Quota<'a> {
    provider: &'static str,
    windows: Vec<&'a Window>,
    identity: &'static str,
}

fn matched<'a>(
    s: &App,
    provider: &str,
    id: &str,
    snapshot: &'a Snapshot,
) -> Result<Quota<'a>, &'static str> {
    let Some(selected) = &snapshot.target else {
        return Err(t!("rune.arc.missing"));
    };
    if target(s).as_ref() != Some(selected) {
        return Err(t!("rune.arc.missing"));
    }
    let name = match (&selected.account, provider) {
        (Account::ChatGpt(_), "openai" | "openai-plan" | "chatgpt") => "ChatGPT",
        (Account::Claude { model, .. }, "claude-agent") if model == id => "Claude",
        _ => return Err(t!("rune.arc.missing")),
    };
    let model = id.to_ascii_lowercase();
    let mut visible: Vec<_> = snapshot
        .windows
        .iter()
        .filter(|w| w.scope.as_ref().is_none_or(|tag| model.contains(tag)))
        .collect();
    visible.sort_by(|a, b| a.remaining.total_cmp(&b.remaining));
    if visible.is_empty() {
        return Err(t!("rune.arc.unknown"));
    }
    Ok(Quota {
        provider: name,
        windows: visible,
        identity: t!("rune.arc.local"),
    })
}

fn toggle(s: &mut App, tx: &mut Tx) {
    let state = s.kernel.slots.get_mut(&DETAILS);
    *state = match state {
        Details::Closed => Details::Open,
        Details::Open => Details::Closed,
    };
    tx.instant();
}

fn tint(p: &Pal) -> Color {
    rune::color::hex(if p.dark { "#a99cff" } else { "#6152d7" }).unwrap_or(p.accent)
}

fn ring(p: &Pal, remaining: f32) -> El {
    let mut meter = el()
        .size(18.0, 18.0)
        .radius(9.0)
        .border(2.0, p.border)
        .a11y_hidden();
    for index in 0..(remaining * 0.48).round() as u32 {
        let angle = index as f32 * std::f32::consts::TAU / 48.0;
        meter = meter.child(
            el().absolute(8.0 + 8.0 * angle.sin(), 8.0 - 8.0 * angle.cos())
                .size(2.2, 2.2)
                .radius(1.1)
                .fill(tint(p)),
        );
    }
    meter
}
fn period(window: &Window) -> &'static str {
    if window.weekly {
        t!("rune.arc.week")
    } else {
        t!("rune.arc.current")
    }
}
fn detail(p: &Pal, window: &Window) -> El {
    let title = match &window.scope {
        Some(scope) => format!("{} · {}", period(window), model::capitalize(scope)),
        None => period(window).to_owned(),
    };
    let remaining = window.remaining;
    col()
        .w_full()
        .gap(5.0)
        .mt(5.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(text(title).font(UI_SMALL).color(p.text).truncate_fade())
                .child(spacer())
                .child(
                    text(opencode_i18n::percent(f64::from(remaining) / 100.0))
                        .font(UI_MED)
                        .color(p.text),
                ),
        )
        .child(
            row().w_full().h(5.0).fill(p.border).radius(2.5).child(
                el().w_frac(remaining / 100.0)
                    .h(5.0)
                    .radius(2.5)
                    .fill(tint(p)),
            ),
        )
        .children(window.reset.map(|seconds| {
            let at = rune::LocalTime::at((seconds * 1000) as i64);
            let reset = opencode_i18n::date::format(
                opencode_i18n::date::Style::MonthDayTime,
                opencode_ui::style::moment(at),
            );
            text(format!("{} · {reset}", t!("rune.arc.reset")))
                .font(UI_SMALL)
                .color(p.muted)
                .truncate_fade()
        }))
}

pub(in crate::shell::view) fn footer(s: &App, p: &Pal) -> El {
    let cache = s.kernel.slots.get(&CACHE);
    let selected = s.selection().model;
    let name = s.composer_ext.pickers.model_name(&selected);
    let (profile, quota) = match cache {
        Cache::Ready(_, snapshot) => (
            snapshot.profile.as_str(),
            matched(s, &selected.provider, &selected.id, snapshot),
        ),
        _ => ("", Err(t!("rune.arc.loading"))),
    };
    let profile_label = match opencode_i18n::locale().id() {
        "en" | "fr" => t!("rune.arc.profile"),
        _ => t!("settings.providers.tag.account"),
    };
    let first = profile.split_whitespace().next().unwrap_or(profile_label);
    let initials: String = profile
        .split_whitespace()
        .filter_map(|part| part.chars().next())
        .take(2)
        .collect();
    let open = matches!(s.kernel.slots.get(&DETAILS), Details::Open);
    let title = t!("rune.arc.quota");
    let summary = match &quota {
        Ok(info) => {
            let limit = info.windows[0];
            format!(
                "{} · {name} · {title} · {} · {}",
                info.provider,
                period(limit),
                opencode_i18n::percent(f64::from(limit.remaining) / 100.0)
            )
        }
        Err(reason) => format!("{name} · {reason}"),
    };
    let quota_status = |reason: &'static str| {
        if matches!(cache, Cache::Ready(..)) {
            return icon(&ic::CIRCLE_BAN_SIGN, 21.0)
                .color(p.icon_muted)
                .label(reason);
        }
        text(reason).truncate_fade().font(UI_SMALL).color(p.muted)
    };
    let mut trigger = button(p, "arc-quota", &summary)
        .h(32.0)
        .gap(7.0)
        .px(6.0)
        .expanded(open)
        .on_press(toggle);
    trigger = match &quota {
        Ok(info) => {
            let remaining = info.windows[0].remaining;
            trigger.child(ring(p, remaining)).child(
                text(opencode_i18n::percent(f64::from(remaining) / 100.0))
                    .font(UI)
                    .color(p.text),
            )
        }
        Err(reason) => trigger
            .help(title)
            .child(quota_status(reason))
            .shrink()
            .min_w(0.0),
    };
    let profile = button(p, "arc-profile", profile_label)
        .gap(8.0)
        .px(5.0)
        .h(38.0)
        .shrink()
        .min_w(0.0)
        .child(
            el().size(28.0, 28.0)
                .radius(14.0)
                .center()
                .fill(p.accent.alpha(0.13))
                .child(text(initials).font(UI_SMALL).color(p.text)),
        )
        .child(
            text(first.to_owned())
                .font(UI)
                .color(p.text)
                .truncate_fade(),
        )
        .child(icon(&ic::CHEVRON_DOWN, 11.0).color(p.icon_muted))
        .menu_button("arc-profile", move |s: &mut App, tx: &mut Tx| {
            if matches!(s.kernel.slots.untracked(&DETAILS), Details::Open) {
                toggle(s, tx);
            }
            let menu = Menu::new(profile_label)
                .item(Item::new("settings", t!("sidebar.settings")).icon(&ic::SETTINGS_GEAR))
                .item(Item::new("connect", t!("session.freeLimit.connect")).icon(&ic::PLUS));
            popup::open_drawn(s, menu, "arc-profile".to_owned(), tx, |s, choice, tx| {
                match choice {
                    Some("settings") => s.toggle_settings(tx),
                    Some("connect") => s.open_connect(None, false, tx),
                    _ => {}
                }
            });
        });
    let details = open.then(|| {
        let close = button(p, "arc-close", t!("rune.arc.quotaClose"))
            .size(22.0, 22.0)
            .center()
            .child(icon(&ic::CLOSE, 14.0).color(p.icon))
            .on_press(toggle);
        let mut panel = col()
            .key("arc-details")
            .w_full()
            .padding(12.0)
            .gap(7.0)
            .radius(13.0)
            .border(1.0, p.border)
            .fill(p.bg_base)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .child(text(title).font(UI_SMALL).color(p.muted))
                    .child(spacer())
                    .child(close),
            )
            .child(text(name).font(UI_MED).color(p.text).truncate_fade());
        match quota {
            Ok(info) => {
                panel = panel
                    .child(
                        text(format!("{} · {}", info.provider, t!("rune.arc.plan")))
                            .font(UI_SMALL)
                            .color(p.muted),
                    )
                    .children(info.windows.into_iter().map(|window| detail(p, window)))
                    .child(text(info.identity).font(UI_SMALL).color(p.muted));
            }
            Err(reason) => {
                panel = panel.child(quota_status(reason));
            }
        }
        if !matches!(cache, Cache::Fetching(_)) {
            panel = panel.child(
                button(p, "arc-refresh", t!("rune.arc.refresh"))
                    .h(24.0)
                    .px(4.0)
                    .child(text(t!("rune.arc.refresh")).font(UI_SMALL).color(tint(p)))
                    .on_press(|s: &mut App, tx: &mut Tx| {
                        if !matches!(s.kernel.slots.untracked(&CACHE), Cache::Fetching(_)) {
                            step(s, Event::Refresh, tx);
                        }
                    }),
            );
        }
        panel
    });
    col()
        .key("arc-footer")
        .w_full()
        .pr(7.0)
        .gap(8.0)
        .children(details)
        .child(
            row()
                .w_full()
                .center_y()
                .child(profile)
                .child(spacer())
                .child(trigger),
        )
}
