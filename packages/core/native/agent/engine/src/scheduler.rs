//! Decisions at durable inbox boundaries. The host serializes admission and delivers events.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reach {
    Steer,
    Control,
    Input,
}

/// Each item represents either a queued or a steered delivery. Never pass message bodies here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item {
    Prompt,
    Compact,
    Move,
}

/// Select indices in admission order. A nonempty inbox with no selected item is parked.
/// A steered checkpoint preempts prompts but never crosses a steered move.
pub fn plan(pending: impl IntoIterator<Item = (Item, bool)>, reach: Reach) -> Vec<usize> {
    let mut queued = None;
    let mut prompts = Vec::new();
    for (index, (item, steered)) in pending.into_iter().enumerate() {
        if !steered {
            queued.get_or_insert((index, item));
            continue;
        }
        match item {
            Item::Prompt => prompts.push(index),
            Item::Move if !prompts.is_empty() => return prompts,
            Item::Compact | Item::Move => return vec![index],
        }
    }
    if !prompts.is_empty() {
        return prompts;
    }
    match (queued, reach) {
        (None, _) | (_, Reach::Steer) | (Some((_, Item::Prompt)), Reach::Control) => vec![],
        (Some((index, _)), _) => vec![index],
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Position {
    Fresh,
    Forced,
    Continue,
    BetweenTurns,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Boundary {
    Move,
    Compact,
    Promote,
    Empty,
    Parked,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Move,
    Compact,
    Complete,
    Idle,
    First,
    Step,
}

pub fn reach(position: Position, entering: bool, steer_only: bool) -> Reach {
    match position {
        Position::Continue if entering => Reach::Control,
        Position::Continue => Reach::Steer,
        _ if steer_only => Reach::Control,
        _ => Reach::Input,
    }
}

pub struct Drain {
    position: Position,
    step: u32,
    entering: bool,
    hooked: bool,
    steer_only: bool,
}

impl Drain {
    pub fn new(position: Position, step: u32, steer_only: bool) -> Self {
        Self {
            position,
            step: if position == Position::Continue {
                step
            } else {
                1
            },
            entering: true,
            hooked: false,
            steer_only,
        }
    }

    pub fn position(&self) -> Position {
        self.position
    }
    pub fn step(&self) -> u32 {
        self.step
    }
    pub fn reach(&self) -> Reach {
        reach(self.position, self.entering, self.steer_only)
    }

    pub fn accepts_queue(&self) -> bool {
        self.entering && self.position != Position::Continue && !self.steer_only
    }

    pub fn boundary(&mut self, pending: Boundary, steered: bool) -> Action {
        if self.position != Position::Continue && !steered {
            self.entering = true;
            self.step = 1;
        }
        if matches!(pending, Boundary::Move | Boundary::Compact) {
            if self.position == Position::Forced {
                self.position = Position::Fresh;
            }
            return if pending == Boundary::Move {
                Action::Move
            } else {
                Action::Compact
            };
        }
        if pending != Boundary::Promote
            && matches!(self.position, Position::BetweenTurns | Position::Fresh)
        {
            return if self.position == Position::BetweenTurns && pending == Boundary::Empty {
                Action::Idle
            } else {
                Action::Complete
            };
        }
        // A control can win the race with promotion. Never repeat the first-step hook.
        let first = !self.hooked
            && (matches!(self.position, Position::Fresh | Position::Forced)
                || (self.position == Position::BetweenTurns && !steered));
        self.hooked = true;
        if first { Action::First } else { Action::Step }
    }

    pub fn promoted(&mut self) {
        self.step = 1;
    }

    pub fn finish(&mut self, continuing: bool) {
        self.hooked = false;
        self.entering = false;
        self.step = self.step.saturating_add(1);
        self.position = if continuing {
            Position::Continue
        } else {
            Position::BetweenTurns
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{StepPolicy, settle};

    #[test]
    fn move_fences_compaction_and_queued_work() {
        let pending = [
            (Item::Compact, false),
            (Item::Prompt, true),
            (Item::Move, true),
            (Item::Compact, true),
        ];
        assert_eq!(plan(pending, Reach::Input), [1]);
        assert_eq!(plan(pending[2..].iter().copied(), Reach::Steer), [0]);
        assert_eq!(plan([pending[1], pending[3]], Reach::Steer), [1]);
        assert!(plan([pending[0]], Reach::Steer).is_empty());
        assert_eq!(plan([pending[0]], Reach::Control), [0]);
        assert!(plan([(Item::Prompt, false), pending[0]], Reach::Control).is_empty());
    }

    #[test]
    fn tool_continuation_handoff_and_idle() {
        let mut drain = Drain::new(Position::Fresh, 1, false);
        assert_eq!(plan([(Item::Prompt, false)], drain.reach()), [0]);
        assert_eq!(drain.boundary(Boundary::Promote, false), Action::First);
        assert!(drain.accepts_queue());
        drain.promoted();
        let mut policy = StepPolicy::new();
        let follow = settle("tool-calls", true, true, false, false) == "continue";
        drain.finish(policy.advance("Completed", follow, 0).unwrap() == "continue");
        assert_eq!(drain.reach(), Reach::Steer);
        assert_eq!(drain.boundary(Boundary::Move, true), Action::Move);
        let mut resumed = Drain::new(drain.position(), drain.step(), false);
        assert_eq!(resumed.reach(), Reach::Control);
        assert_eq!(resumed.boundary(Boundary::Parked, false), Action::Step);
        assert_eq!(resumed.step(), 2);
        assert!(!resumed.accepts_queue());
        resumed.finish(false);
        assert_eq!(resumed.boundary(Boundary::Empty, false), Action::Idle);
        assert_eq!(resumed.boundary(Boundary::Promote, false), Action::First);
        assert_eq!(resumed.step(), 1);
    }

    #[test]
    fn racing_control_never_repeats_first_hook() {
        let mut drain = Drain::new(Position::Forced, 1, true);
        assert_eq!(drain.boundary(Boundary::Empty, false), Action::First);
        assert_eq!(drain.boundary(Boundary::Compact, true), Action::Compact);
        assert_eq!(drain.position(), Position::Fresh);
        assert_eq!(drain.boundary(Boundary::Promote, true), Action::Step);
        assert!(!drain.accepts_queue());
        drain.finish(false);
        assert_eq!(drain.boundary(Boundary::Parked, false), Action::Complete);
    }
}
