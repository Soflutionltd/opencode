//! Storybook story for the plan limits popover (`Sidebar/Plan limits`).
use super::*;
use crate::stories::{Story, stage};

const VARIANTS: &[(&str, usize)] = &[("Per-model limits", 0), ("Free reset", 1), ("Unavailable", 2)];

fn usage(free_reset: bool) -> Usage {
    let now = (crate::wall_ms() / 1000).max(0) as u64;
    let window = |weekly: bool, used: f32, after: u64, scope: Option<&str>| Window {
        weekly,
        used,
        reset: Some(now + after),
        scope: scope.map(str::to_owned),
    };
    if free_reset {
        return Usage {
            plan: Some("Pro".to_owned()),
            windows: vec![window(true, 55.0, 2 * 86400, None)],
            free_reset: Some(FreeReset { expires: Some(now + 86400) }),
        };
    }
    Usage {
        plan: Some("Max".to_owned()),
        windows: vec![
            window(false, 72.0, 3600, None),
            window(true, 18.0, 5 * 86400, None),
            window(true, 4.0, 5 * 86400, Some("Fable")),
        ],
        free_reset: None,
    }
}

fn view(s: &App, p: &Pal) -> El {
    let variant = *s.fixture_run.variant;
    let usage = usage(variant == 1);
    let quota = if variant == 2 {
        Err(t!("rune.arc.unknown"))
    } else {
        Ok(Quota {
            provider: "Claude",
            page: "https://example.com",
            limit: usage.windows[0].clone(),
            usage: usage.clone(),
            old: None,
        })
    };
    let mut trigger = button(p, "arc-quota", t!("rune.arc.quota"))
        .h(32.0)
        .gap(7.0)
        .px(6.0)
        .child(ring(p, usage.windows[0].used))
        .child(text(percent(usage.windows[0].used)).font(UI).color(p.text))
        .on_press(toggle);
    if matches!(s.kernel.slots.get(&DETAILS), Details::Open) {
        trigger = overlay(s, trigger, details(s, p, quota));
    }
    col().w(296.0).h_full().child(spacer()).child(row().w_full().child(spacer()).child(trigger))
}

fn open(s: &mut App) {
    *s.kernel.slots.get_mut(&DETAILS) = Details::Open;
    stage(s, view);
}

rune_register::register!(crate::stories::STORY_LIST: Story = [
    Story { path: "Sidebar/Plan limits", scene: open, knobs: &[], keys: &[], variants: VARIANTS },
]);
