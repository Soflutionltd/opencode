//! Node-API adapter. All decisions live in the runtime-independent engine.
pub mod authorization;
pub mod control;
pub mod execution;
pub mod extension;
pub mod io;
pub mod snapshot;
pub mod storage;
pub mod transfer;

use arccode_agent_engine::scheduler::{self, Action, Boundary, Drain, Item, Position, Reach};
use napi::bindgen_prelude::{Error, Result};
use napi_derive::napi;

#[napi]
pub fn settle(
    finish: String,
    visible: bool,
    pending: bool,
    ends_turn: bool,
    last_step: bool,
) -> &'static str {
    arccode_agent_engine::settle(&finish, visible, pending, ends_turn, last_step)
}

#[napi]
#[derive(Default)]
pub struct StepPolicy {
    inner: arccode_agent_engine::StepPolicy,
}

#[napi]
impl StepPolicy {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    #[napi(getter)]
    pub fn can_compact(&self) -> bool {
        self.inner.can_compact()
    }

    #[napi(getter)]
    pub fn can_trim_media(&self) -> bool {
        self.inner.can_trim_media()
    }

    #[napi(getter)]
    pub fn can_require_signature(&self) -> bool {
        self.inner.can_require_signature()
    }

    #[napi(getter)]
    pub fn can_recover_full(&self) -> bool {
        self.inner.can_recover_full()
    }

    #[napi]
    pub fn advance(
        &mut self,
        event: String,
        needs_continuation: bool,
        streak: u32,
    ) -> Result<&'static str> {
        self.inner
            .advance(&event, needs_continuation, streak)
            .map_err(Error::from_reason)
    }
}

fn position(tag: &str) -> Result<Position> {
    match tag {
        "Fresh" => Ok(Position::Fresh),
        "Forced" => Ok(Position::Forced),
        "Continue" => Ok(Position::Continue),
        "BetweenTurns" => Ok(Position::BetweenTurns),
        _ => Err(Error::from_reason("Unknown session position")),
    }
}

fn reach_tag(reach: Reach) -> &'static str {
    match reach {
        Reach::Steer => "steer",
        Reach::Control => "control",
        Reach::Input => "input",
    }
}

#[napi]
pub fn inbox_reach(tag: String, entering: bool, steer_only: bool) -> Result<&'static str> {
    Ok(reach_tag(scheduler::reach(
        position(&tag)?,
        entering,
        steer_only,
    )))
}

#[napi]
pub fn native_plan(kinds: String, reach: String) -> Result<Vec<u32>> {
    let scope = match reach.as_str() {
        "steer" => Reach::Steer,
        "control" => Reach::Control,
        "input" => Reach::Input,
        _ => return Err(Error::from_reason("Unknown inbox scope")),
    };
    // ASCII uppercase denotes steered work. Indices refer to the original host array.
    let pending = kinds
        .bytes()
        .map(|code| {
            let item = match code.to_ascii_lowercase() {
                b'p' => Item::Prompt,
                b'c' => Item::Compact,
                b'm' => Item::Move,
                _ => return Err(Error::from_reason("Unknown inbox item")),
            };
            Ok((item, code.is_ascii_uppercase()))
        })
        .collect::<Result<Vec<_>>>()?;
    scheduler::plan(pending, scope)
        .into_iter()
        .map(|index| {
            u32::try_from(index).map_err(|_| Error::from_reason("Inbox index out of range"))
        })
        .collect()
}

#[napi]
pub struct DrainPolicy {
    inner: Drain,
}

#[napi]
impl DrainPolicy {
    #[napi(constructor)]
    pub fn new(tag: String, step: u32, steer_only: bool) -> Result<Self> {
        Ok(Self {
            inner: Drain::new(position(&tag)?, step, steer_only),
        })
    }

    #[napi(getter)]
    pub fn phase(&self) -> &'static str {
        match self.inner.position() {
            Position::Fresh => "Fresh",
            Position::Forced => "Forced",
            Position::BetweenTurns => "BetweenTurns",
            Position::Continue => "Continue",
        }
    }

    #[napi(getter)]
    pub fn step(&self) -> u32 {
        self.inner.step()
    }

    #[napi(getter)]
    pub fn reach(&self) -> &'static str {
        reach_tag(self.inner.reach())
    }

    #[napi(getter)]
    pub fn promotion(&self) -> &'static str {
        if self.inner.accepts_queue() {
            "input"
        } else {
            "steer"
        }
    }

    #[napi]
    pub fn boundary(&mut self, tag: String, steered: bool) -> Result<&'static str> {
        let pending = match tag.as_str() {
            "move" => Boundary::Move,
            "compaction" => Boundary::Compact,
            "Promote" => Boundary::Promote,
            "Parked" => Boundary::Parked,
            "Empty" => Boundary::Empty,
            _ => return Err(Error::from_reason("Unknown inbox boundary")),
        };
        Ok(match self.inner.boundary(pending, steered) {
            Action::First => "first",
            Action::Step => "step",
            Action::Complete => "complete",
            Action::Idle => "idle",
            Action::Move => "move",
            Action::Compact => "compact",
        })
    }

    #[napi]
    pub fn promoted(&mut self) {
        self.inner.promoted()
    }

    #[napi]
    pub fn finish(&mut self, continuing: bool) {
        self.inner.finish(continuing)
    }
}
