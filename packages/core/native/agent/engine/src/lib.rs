//! One policy per step and one scheduler per session drain. No runtime or I/O dependencies.
#![forbid(unsafe_code)]

pub mod accounts;
pub mod control;
pub mod provider;
pub mod scheduler;
pub mod tools;

/// Called only after stream, tool and permission failures have been handled.
pub fn settle(
    finish: &str,
    visible: bool,
    pending: bool,
    ends_turn: bool,
    last_step: bool,
) -> &'static str {
    let follow = pending && !ends_turn && !last_step;
    match finish {
        "length" if follow => "length-continue",
        "length" => "length",
        "stop" if !visible => "empty",
        _ if follow => "continue",
        _ => "idle",
    }
}

/// One instance per logical step, retained across attempts but never shared by agents.
pub struct StepPolicy {
    overflow: bool,
    signature: bool,
    continuation: bool,
    media: u8,
}

impl StepPolicy {
    pub fn new() -> Self {
        Self {
            overflow: true,
            signature: true,
            continuation: true,
            media: 4,
        }
    }

    pub fn can_compact(&self) -> bool {
        self.overflow
    }

    pub fn can_trim_media(&self) -> bool {
        self.media > 0
    }

    pub fn can_require_signature(&self) -> bool {
        self.signature
    }

    pub fn can_recover_full(&self) -> bool {
        self.continuation
    }

    /// The streak includes the current response. It comes from durable history
    /// so that moving or reopening a session cannot reset the continuation cap.
    pub fn advance(
        &mut self,
        event: &str,
        needs_continuation: bool,
        streak: u32,
    ) -> Result<&'static str, String> {
        match event {
            "Completed" if needs_continuation => Ok("continue"),
            "Completed" => Ok("idle"),
            "Retry" => Ok("wait"),
            "OutputLimit" if streak >= 3 => Ok("fail-length"),
            "OutputLimit" if needs_continuation => Ok("continue"),
            "OutputLimit" => Ok("resume-length"),
            "EmptyResponse" if streak >= 3 => Ok("fail-empty"),
            "EmptyResponse" => Ok("resume-empty"),
            "Compacted" if self.overflow => {
                self.overflow = false;
                Ok("reload")
            }
            "TrimMedia" if self.media > 0 => {
                self.media -= 1;
                Ok("retry")
            }
            "RequireSignature" if self.signature => {
                self.signature = false;
                Ok("retry")
            }
            "RecoverFull" if self.continuation => {
                self.continuation = false;
                Ok("retry")
            }
            _ => Err(format!("Unexpected agent transition: {event}")),
        }
    }
}

impl Default for StepPolicy {
    fn default() -> Self {
        Self::new()
    }
}
