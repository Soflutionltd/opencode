//! Prepares the first window while the app starts.
use super::*;

pub(super) enum LaunchPrewarmEvent {
    Start,
    Spawned(std::thread::JoinHandle<LaunchPrewarm>),
    Take,
    Drop,
}

pub(super) enum LaunchPrewarmEffect {
    Spawn,
    RunSync,
    Join(std::thread::JoinHandle<LaunchPrewarm>),
    Reap(std::thread::JoinHandle<LaunchPrewarm>),
    Noop,
}

/// Pure transition function for [`LaunchPrewarmState`]: callers execute the returned effect so
/// `Taken` never re-runs launch initialization and drop always reaps any in-flight worker.
pub(super) fn step_launch_prewarm(
    state: &mut LaunchPrewarmState,
    event: LaunchPrewarmEvent,
) -> LaunchPrewarmEffect {
    match (std::mem::replace(state, LaunchPrewarmState::Taken), event) {
        (LaunchPrewarmState::Cold, LaunchPrewarmEvent::Start) => {
            *state = LaunchPrewarmState::Cold;
            LaunchPrewarmEffect::Spawn
        }
        (LaunchPrewarmState::Cold, LaunchPrewarmEvent::Spawned(handle)) => {
            *state = LaunchPrewarmState::Running(handle);
            LaunchPrewarmEffect::Noop
        }
        (LaunchPrewarmState::Cold, LaunchPrewarmEvent::Take) => LaunchPrewarmEffect::RunSync,
        (LaunchPrewarmState::Running(handle), LaunchPrewarmEvent::Take) => {
            LaunchPrewarmEffect::Join(handle)
        }
        (LaunchPrewarmState::Running(handle), LaunchPrewarmEvent::Drop) => {
            LaunchPrewarmEffect::Reap(handle)
        }
        (LaunchPrewarmState::Running(handle), LaunchPrewarmEvent::Start) => {
            *state = LaunchPrewarmState::Running(handle);
            LaunchPrewarmEffect::Noop
        }
        (LaunchPrewarmState::Running(prev), LaunchPrewarmEvent::Spawned(extra)) => {
            *state = LaunchPrewarmState::Running(prev);
            LaunchPrewarmEffect::Reap(extra)
        }
        (LaunchPrewarmState::Cold, LaunchPrewarmEvent::Drop)
        | (
            LaunchPrewarmState::Taken,
            LaunchPrewarmEvent::Start | LaunchPrewarmEvent::Take | LaunchPrewarmEvent::Drop,
        ) => LaunchPrewarmEffect::Noop,
        (LaunchPrewarmState::Taken, LaunchPrewarmEvent::Spawned(extra)) => {
            LaunchPrewarmEffect::Reap(extra)
        }
    }
}

/// RAII slot wrapping [`LaunchPrewarmState`] so an in-flight `"desktop-boot-prewarm"` worker is
/// joined and reaped cleanly if launch aborts or unwinds before [`Self::take`].
pub(super) struct LaunchPrewarmSlot(pub(super) LaunchPrewarmState);

impl LaunchPrewarmSlot {
    pub(super) fn start(&mut self) {
        if let LaunchPrewarmEffect::Spawn =
            step_launch_prewarm(&mut self.0, LaunchPrewarmEvent::Start)
            && let Ok(handle) = std::thread::Builder::new()
                .name("desktop-boot-prewarm".into())
                .spawn(LaunchPrewarm::run)
            && let LaunchPrewarmEffect::Reap(extra) =
                step_launch_prewarm(&mut self.0, LaunchPrewarmEvent::Spawned(handle))
        {
            let _reaped = extra.join().is_ok();
        }
    }

    pub(super) fn take(mut self) -> Option<LaunchPrewarm> {
        match step_launch_prewarm(&mut self.0, LaunchPrewarmEvent::Take) {
            LaunchPrewarmEffect::RunSync => Some(LaunchPrewarm::run()),
            LaunchPrewarmEffect::Join(handle) => match handle.join() {
                Ok(prewarm) => Some(prewarm),
                Err(payload) => std::panic::resume_unwind(payload),
            },
            LaunchPrewarmEffect::Spawn
            | LaunchPrewarmEffect::Reap(_)
            | LaunchPrewarmEffect::Noop => None,
        }
    }
}

impl Drop for LaunchPrewarmSlot {
    fn drop(&mut self) {
        if let LaunchPrewarmEffect::Reap(handle) =
            step_launch_prewarm(&mut self.0, LaunchPrewarmEvent::Drop)
        {
            let _reaped = handle.join().is_ok();
        }
    }
}
