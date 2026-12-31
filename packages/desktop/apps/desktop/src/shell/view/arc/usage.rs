//! The inspector follows the selected account. Nothing is persisted in the workspace.
use super::*;
use opencode_kernel::Slot;
use opencode_ui::{popover, widgets};
use rune_kit::ButtonVariant;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};
mod profile;
mod reader;
#[cfg(feature = "stories")]
mod stories;
use reader::{Account, Credential, FreeReset, Kept, Snapshot, Target, Usage, Window};

/// How often limits are read again: while the details show, while a chat runs, and at rest.
const OPEN: Duration = Duration::from_secs(30);
const WORKING: Duration = Duration::from_secs(60);
const IDLE: Duration = Duration::from_secs(300);
const RETRY: Duration = Duration::from_secs(45);
/// Limits older than this say when they were read.
const OLD: Duration = Duration::from_secs(900);
static CACHE: Slot<Cache> = Slot::new();
static DETAILS: Slot<Details> = Slot::new();
static KEPT: Slot<Readings> = Slot::new();

/// Each provider's last reading.
#[derive(Default)]
struct Readings(std::collections::HashMap<&'static str, Kept>);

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
    /// The last reading stays on screen while the next one loads.
    Fetching {
        reply: Receiver<Reading>,
        shown: Option<Box<Snapshot>>,
    },
    Ready(Box<Reading>),
}
struct Reading {
    at: Instant,
    /// A chat was running when the read began, so its end calls for one more.
    working: bool,
    snapshot: Snapshot,
}
impl Cache {
    fn snapshot(&self) -> Option<&Snapshot> {
        match self {
            Cache::Empty => None,
            Cache::Fetching { shown, .. } => shown.as_deref(),
            Cache::Ready(reading) => Some(&reading.snapshot),
        }
    }
}
pub(crate) fn register(builder: &mut opencode_kernel::KernelBuilder<App>) {
    builder.register_slot(&CACHE);
    builder.register_slot(&DETAILS);
    builder.register_slot(&KEPT);
}

enum Event {
    Refresh,
    Complete(Box<Reading>),
}

fn working(s: &App) -> bool {
    !rune::Tracked::untracked(&s.running).is_empty()
}

fn target(s: &App) -> Option<Target> {
    if !crate::servers::runtime::is_local_sidecar(crate::servers::runtime::active(s)) {
        return None;
    }
    let directory = s.composer_directory();
    let (account, credential) = s.with_selection(|_, provider, _, _| {
        let account = match provider {
            "openai" | "openai-plan" | "chatgpt" => Account::ChatGpt,
            "claude-agent" => Account::Claude,
            _ => return None,
        };
        let integration = s
            .composer_ext
            .pickers
            .catalog
            .provider_integrations
            .get(provider)
            .map_or(account.provider(), String::as_str);
        if integration != account.provider() {
            return None;
        }
        // Idle sessions may have no picker catalog. The limits service can identify
        // the active subscription without starting a conversation or a model call.
        let connection = s.integrations(Some(&directory))
            .and_then(|items| items.iter().find(|item| item.id == integration))
            .and_then(|item| item.connections.first());
        let Some(conn) = connection else {
            return Some((account, Credential::Discover(s.catalogs_stamp())));
        };
        let method = match account { Account::ChatGpt => "oauth", Account::Claude => "external" };
        if !conn.credential || conn.status.is_some() || conn.id.is_empty() || conn.method != method {
            return None;
        }
        Some((account, Credential::Known(conn.id.clone())))
    })?;
    Some(Target { directory, account, credential })
}

/// How long `reading` stands before the next one.
fn remaining(s: &App, reading: &Reading) -> Duration {
    let running = working(s);
    let interval = if reading.snapshot.target.is_some() && matches!(reading.snapshot.usage, reader::Reading::Unavailable | reader::Reading::Identified(_)) {
        RETRY
    } else if reading.working && !running {
        Duration::ZERO
    } else if matches!(s.kernel.slots.untracked(&DETAILS), Details::Open) {
        OPEN
    } else if running {
        WORKING
    } else {
        IDLE
    };
    interval.saturating_sub(reading.at.elapsed())
}

fn step(s: &mut App, event: Event, tx: &mut Tx) {
    let state = match event {
        Event::Refresh => {
            let (send, reply) = mpsc::sync_channel(1);
            let wake = rune::Tracked::untracked(&s.waker).clone();
            let selected = target(s);
            let working = working(s);
            let persists = s.persists();
            let server = crate::servers::runtime::own_server().filter(|server| server.is_local());
            let worker = std::thread::Builder::new()
                .name("arc-usage".into())
                .spawn(move || {
                    let snapshot = reader::read(selected, server);
                    if persists
                        && let Some((family, kept)) = snapshot.kept()
                        && let Err(err) = reader::keep(family, &kept)
                    {
                        eprintln!("usage: the last limits were not saved: {err}");
                    }
                    let reading = Reading { at: Instant::now(), working, snapshot };
                    if send.send(reading).is_ok()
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
            let shown = match std::mem::take(s.kernel.slots.get_mut(&CACHE)) {
                Cache::Empty => None,
                Cache::Fetching { shown, .. } => shown,
                Cache::Ready(reading) => Some(Box::new(reading.snapshot)),
            };
            Cache::Fetching { reply, shown }
        }
        Event::Complete(mut reading) => {
            if matches!(reading.snapshot.usage, reader::Reading::Unavailable)
                && let Some(previous) = s.kernel.slots.untracked(&CACHE).snapshot()
                && previous.target == reading.snapshot.target
                && let Some(id) = previous.verified_id()
            {
                reading.snapshot.usage = reader::Reading::Identified(id.to_owned());
            }
            tx.wake_after(remaining(s, &reading));
            if let Some((family, kept)) = reading.snapshot.kept() {
                s.kernel.slots.get_mut(&KEPT).0.insert(family, kept);
            }
            Cache::Ready(reading)
        }
    };
    *s.kernel.slots.get_mut(&CACHE) = state;
}

pub(crate) fn poll(s: &mut App, tx: &mut Tx) -> bool {
    if !enabled() || !s.live() || s.window.is_settings() || !s.shows_sidebar() || !*s.sidebar_open {
        return false;
    }
    let event = match s.kernel.slots.untracked(&CACHE) {
        Cache::Ready(reading) => {
            let left = remaining(s, reading);
            if !left.is_zero() && reading.snapshot.target == target(s) {
                tx.wake_after(left);
                return false;
            }
            Event::Refresh
        }
        Cache::Fetching { reply, .. } => match reply.try_recv() {
            // The sidebar may have been collapsed while the worker was reading.
            Ok(reading) if reading.at.elapsed() >= IDLE || reading.snapshot.target != target(s) => {
                Event::Refresh
            }
            Ok(reading) => Event::Complete(Box::new(reading)),
            Err(TryRecvError::Disconnected) => Event::Complete(Box::new(Reading {
                at: Instant::now(),
                working: false,
                snapshot: Snapshot {
                    target: target(s),
                    ..Snapshot::default()
                },
            })),
            Err(TryRecvError::Empty) => return false,
        },
        Cache::Empty => {
            if s.persists() {
                let saved = ["chatgpt", "claude"].into_iter().filter_map(|family| Some((family, reader::kept(family)?)));
                s.kernel.slots.get_mut(&KEPT).0.extend(saved);
            }
            Event::Refresh
        }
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
        s.kernel.slots.version(&KEPT),
        s.catalogs_stamp(),
    )
        .hash(&mut stamp);
    stamp.finish()
}

struct Quota {
    provider: &'static str,
    maker: &'static str,
    /// Where the provider lets a reset be used.
    page: &'static str,
    usage: Usage,
    /// The window that stops the selected model first.
    limit: Window,
    /// When the limits were read, once that is no longer recent.
    old: Option<u64>,
}

/// The account's last reading, whatever the next one is doing.
fn matched(s: &App, provider: &str, id: &str) -> Result<Quota, &'static str> {
    let (family, name, maker, page) = match provider {
        "openai" | "openai-plan" | "chatgpt" => {
            ("chatgpt", "ChatGPT", "OpenAI", "https://chatgpt.com/codex/settings/usage")
        }
        "claude-agent" => ("claude", "Claude", "Anthropic", "https://claude.ai/settings/usage"),
        _ => return Err(t!("rune.arc.missing")),
    };
    let selected = target(s).ok_or(t!("rune.arc.missing"))?;
    let snapshot = s.kernel.slots.get(&CACHE).snapshot().filter(|snapshot| snapshot.target.as_ref() == Some(&selected));
    if snapshot.is_some_and(|snapshot| matches!(snapshot.usage, reader::Reading::NoSubscription)) {
        return Err(t!("rune.arc.missing"));
    }
    let account = match &selected.credential {
        Credential::Known(id) => id.as_str(),
        Credential::Discover(_) => snapshot.and_then(Snapshot::verified_id).ok_or(t!("rune.arc.unknown"))?,
    };
    let kept = s
        .kernel
        .slots
        .get(&KEPT)
        .0
        .get(family)
        .filter(|kept| account == kept.account)
        .ok_or(t!("rune.arc.unknown"))?;
    let now = u64::try_from(crate::wall_ms() / 1000).unwrap_or_default();
    let mut usage = kept.usage.clone();
    // A limit starts over at its reset, even before the next reading says so.
    for window in &mut usage.windows {
        if window.reset.is_some_and(|at| at <= now) {
            (window.used, window.reset) = (0.0, None);
        }
    }
    usage.free_reset = usage.free_reset.filter(|reset| reset.expires.is_none_or(|at| at > now));
    let model = id.to_ascii_lowercase();
    let limit = usage
        .windows
        .iter()
        .filter(|w| w.scope.as_ref().is_none_or(|tag| model.contains(&tag.to_ascii_lowercase())))
        .max_by(|a, b| a.used.total_cmp(&b.used))
        .cloned()
        .ok_or(t!("rune.arc.unknown"))?;
    Ok(Quota {
        provider: name,
        maker,
        page,
        usage,
        limit,
        old: (now.saturating_sub(kept.at) > OLD.as_secs()).then_some(kept.at),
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

fn close(s: &mut App, tx: &mut Tx) {
    if matches!(s.kernel.slots.untracked(&DETAILS), Details::Open) {
        toggle(s, tx);
    }
}

fn tint(p: &Pal) -> Color {
    rune::color::hex(if p.dark { "#a99cff" } else { "#6152d7" }).unwrap_or(p.accent)
}

fn ring(p: &Pal, used: f32) -> El {
    let mut meter = el()
        .size(18.0, 18.0)
        .radius(9.0)
        .border(2.0, p.border)
        .a11y_hidden();
    for index in 0..(used * 0.48).round() as u32 {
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
fn percent(used: f32) -> String {
    opencode_i18n::percent(f64::from(used) / 100.0)
}
fn period(window: &Window) -> &'static str {
    if window.weekly {
        t!("rune.arc.week")
    } else {
        t!("rune.arc.current")
    }
}
fn moment(seconds: u64) -> opencode_i18n::date::Moment {
    opencode_ui::style::moment(rune::LocalTime::at((seconds * 1000) as i64))
}
/// A reset within the week reads as its weekday and time, a later one as its date.
fn reset_label(seconds: u64) -> String {
    use opencode_i18n::date;
    let at = moment(seconds);
    let now = opencode_ui::style::moment(rune::LocalTime::at(crate::wall_ms()));
    let day = |m: &date::Moment| date::days_from_civil(m.year, m.month, m.day);
    let days = day(&at) - day(&now);
    if days == 0 {
        return t!("rune.arc.resetAt", time = date::format(date::Style::Time, at));
    }
    if days >= 7 {
        return t!("rune.arc.resetOn", time = date::format(date::Style::MonthDayTime, at));
    }
    // 1970-01-01 was a Thursday.
    let weekday = date::weekday_name((day(&at) + 4).rem_euclid(7) as u32, date::Width::Short);
    let time = format!("{weekday} {}", date::format(date::Style::Time, at));
    t!("rune.arc.resetOn", time = time)
}
fn limit_row(p: &Pal, window: &Window, scoped: bool) -> El {
    let title = match &window.scope {
        Some(scope) => format!("{} · {scope}", period(window)),
        None if scoped && window.weekly => format!("{} · {}", period(window), t!("rune.arc.allModels")),
        None => period(window).to_owned(),
    };
    col()
        .w_full()
        .gap(6.0)
        .child(text(title).font(UI_MED).color(p.text).truncate_fade())
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .children(window.reset.map(|at| {
                    text(reset_label(at)).font(UI_SMALL).color(p.muted).shrink().min_w(0.0).truncate_fade()
                }))
                .child(spacer())
                .child(text(percent(window.used)).font(UI_SMALL).color(p.muted)),
        )
        .child(
            row().w_full().h(4.0).fill(p.border).radius(2.0).child(
                el().w_frac(window.used / 100.0)
                    .h(4.0)
                    .radius(2.0)
                    .fill(tint(p)),
            ),
        )
}
fn open_page(url: &'static str) -> impl Fn(&mut App, &mut Tx) + 'static {
    move |s, tx| {
        close(s, tx);
        crate::open_in::open_external(tx, url);
    }
}
fn offer(p: &Pal, reset: &FreeReset, page: &'static str) -> El {
    use opencode_i18n::date;
    col()
        .key("arc-offer")
        .w_full()
        .padding(12.0)
        .gap(6.0)
        .radius(10.0)
        .fill(p.layer2)
        .child(text(t!("rune.arc.freeReset")).font(UI_MED).color(p.text))
        .children(reset.expires.map(|at| {
            let time = date::format(date::Style::MonthDayTime, moment(at));
            text(t!("rune.arc.freeResetUntil", time = time)).font(UI_SMALL).color(p.muted).w_full().wrap()
        }))
        .child(
            widgets::button(t!("rune.arc.freeResetUse"), ButtonVariant::Contrast)
                .on_press(open_page(page))
                .build(&opencode_ui::palette::kit(p))
                .key("arc-offer-open")
                .w_full()
                .mt(4.0),
        )
}

fn details(s: &App, p: &Pal, quota: Result<Quota, &'static str>) -> El {
    let title = match &quota {
        Ok(info) => format!("{} · {}", t!("rune.arc.limits"), info.usage.plan.as_deref().unwrap_or(info.provider)),
        Err(_) => t!("rune.arc.limits").to_owned(),
    };
    let heading = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(text(title.clone()).font(UI_SMALL).color(p.muted).shrink().min_w(0.0).truncate_fade())
        .child(spacer())
        .child(
            button(p, "arc-usage-page", t!("rune.arc.viewAll"))
                .h(24.0)
                .px(6.0)
                .child(text(format!("{} →", t!("rune.arc.viewAll"))).font(UI_SMALL).color(p.text))
                .on_press(|s: &mut App, tx: &mut Tx| {
                    close(s, tx);
                    // The page of the statistics, on the limits.
                    s.run_command("library.limits", tx);
                }),
        );
    let mut panel = popover::surface::<App>(p, popover::MENU, "arc-details", title)
        .w(340.0)
        .padding(14.0)
        .gap(14.0)
        .child(heading);
    match quota {
        Ok(info) => {
            let scoped = info.usage.windows.iter().any(|w| w.scope.is_some());
            panel = panel
                .children(info.usage.free_reset.as_ref().map(|reset| offer(p, reset, info.page)))
                .children(info.usage.windows.iter().map(|window| limit_row(p, window, scoped)))
                .children(info.old.map(|at| {
                    use opencode_i18n::date;
                    let time = date::format(date::Style::MonthDayTime, moment(at));
                    let words = match opencode_i18n::locale().id() {
                        "fr" => format!("Dernière lecture : {time}"),
                        _ => format!("Last read: {time}"),
                    };
                    text(words).font(UI_SMALL).color(p.muted)
                }));
        }
        Err(reason) => panel = panel.child(text(reason).font(UI_SMALL).color(p.muted)),
    }
    let panel = panel
        .escape_band(rune::EscapeBand::POPOVER)
        .on_escape(|s: &mut App, tx: &mut Tx| {
            close(s, tx);
            tx.focus("arc-quota", true);
        });
    popover::place(&s.diag.knobs, panel, "arc-quota", rune::Side::Top, Align::End, 8.0)
}

/// `panel` over the window: a press anywhere outside closes it.
fn overlay(s: &App, trigger: El, panel: El) -> El {
    let scrim = popover::scrim(&s.diag.knobs, "arc-details-dismiss", close);
    trigger
        .portal(opencode_ui::portal::POPOVERS, scrim)
        .portal(opencode_ui::portal::POPOVERS, panel)
}

pub(in crate::shell::view) fn footer(s: &App, p: &Pal) -> El {
    let cache = s.kernel.slots.get(&CACHE);
    let selected = s.selection().model;
    let name = s.composer_ext.pickers.model_name(&selected);
    let profile = cache.snapshot().map_or("", |snapshot| snapshot.profile.as_str());
    let quota = matched(s, &selected.provider, &selected.id);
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
    let full = if profile.is_empty() { profile_label } else { profile }.to_owned();
    let plan = quota.as_ref().ok().map(|info| match info.usage.plan.as_deref() {
        Some(plan) => format!("{} · {plan}", info.maker),
        None => info.maker.to_owned(),
    });
    let open = matches!(s.kernel.slots.get(&DETAILS), Details::Open);
    let title = t!("rune.arc.quota");
    let summary = match &quota {
        Ok(info) => {
            format!(
                "{} · {name} · {title} · {} · {}",
                info.provider,
                period(&info.limit),
                percent(info.limit.used)
            )
        }
        Err(reason) => format!("{name} · {reason}"),
    };
    let mut trigger = button(p, "arc-quota", &summary)
        .h(32.0)
        .px(7.0)
        .expanded(open)
        .on_press(toggle);
    trigger = match &quota {
        // The figure is in what a press opens.
        Ok(info) => trigger.child(ring(p, info.limit.used)),
        Err(reason) => trigger
            .help(*reason)
            .child(ring(p, 0.0))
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
            close(s, tx);
            profile::open(s, &full, plan.clone(), tx);
        });
    if open {
        trigger = overlay(s, trigger, details(s, p, quota));
    }
    row()
        .key("arc-footer")
        .w_full()
        .pr(7.0)
        .center_y()
        .child(profile)
        .child(spacer())
        .child(trigger)
}
