//! The binding carries no credentials, provider frames, tool inputs or permissions.
use arccode_agent_engine::provider;
use arccode_agent_engine::tools::{Batch, Completion, Dispatch, Exits, output_bounds};
use napi::bindgen_prelude::{Error, Result};
use napi_derive::napi;

#[napi]
pub struct ToolBatch {
    inner: Batch,
}

#[napi]
impl ToolBatch {
    #[napi(constructor)]
    pub fn new(last_step: bool) -> Self {
        Self {
            inner: Batch::new(last_step),
        }
    }

    #[napi]
    pub fn dispatch(&mut self, hosted: bool, terminal: bool) -> &'static str {
        match self.inner.dispatch(hosted, terminal) {
            Dispatch::Hosted => "hosted",
            Dispatch::Blocked => "blocked",
            Dispatch::Execute => "execute",
        }
    }

    #[napi]
    pub fn succeeded(&mut self, slot: u32) -> Result<()> {
        self.inner
            .succeeded(slot as usize)
            .map_err(Error::from_reason)
    }

    #[napi(getter)]
    pub fn ended(&self) -> bool {
        self.inner.ended
    }
}

#[napi(object)]
pub struct ToolExits {
    pub retry: bool,
    pub stream_failed: bool,
    pub interaction: bool,
    pub user: bool,
    pub closed: bool,
    pub interrupted: bool,
    pub tool_failed: bool,
    pub join_failed: bool,
}

#[napi]
pub fn complete_tools(exits: ToolExits) -> &'static str {
    match (Exits {
        retry: exits.retry,
        stream_failed: exits.stream_failed,
        interaction: exits.interaction,
        user: exits.user,
        closed: exits.closed,
        interrupted: exits.interrupted,
        tool_failed: exits.tool_failed,
        join_failed: exits.join_failed,
    })
    .completion()
    {
        Completion::Retry => "retry",
        Completion::StreamFailure => "stream",
        Completion::UserStop => "stop",
        Completion::Resume => "resume",
        Completion::Interrupt => "interrupt",
        Completion::ToolFailure => "tool",
        Completion::JoinFailure => "join",
        Completion::Settle => "settle",
    }
}

#[napi]
pub fn native_bounds(bytes: &[u8], max_bytes: u32, max_lines: u32) -> Result<Vec<u32>> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| Error::from_reason("Invalid UTF-8 output"))?;
    let (start, end) = output_bounds(text, max_bytes as usize, max_lines as usize);
    Ok(vec![start as u32, end as u32])
}

#[napi]
pub fn socket_timeout(
    session: bool,
    websocket: bool,
    default_timeout: f64,
    timeout: Option<f64>,
) -> Option<f64> {
    provider::websocket_timeout(session, websocket, timeout, default_timeout)
}

#[napi]
pub fn native_not_run(
    kind: String,
    hint: String,
    not_sent: bool,
    code: String,
    status: Option<u32>,
) -> bool {
    provider::not_run(&kind, status, &hint, not_sent, &code)
}

#[napi(object)]
pub struct RetryDecision {
    pub attempt: u32,
    pub retry: bool,
    pub delay: u32,
}

#[napi]
#[derive(Default)]
pub struct NativeReconnect {
    inner: provider::Reconnect,
}

#[napi]
impl NativeReconnect {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    #[napi]
    pub fn decide(
        &mut self,
        now: f64,
        offline: bool,
        timeout: bool,
        retryable: bool,
        random: f64,
        retry_after: Option<f64>,
    ) -> Option<RetryDecision> {
        self.inner
            .next(
                provider::Failure {
                    now,
                    offline,
                    timeout,
                    retryable,
                    retry_after,
                },
                random,
            )
            .map(|step| RetryDecision {
                attempt: step.attempt,
                retry: step.retry,
                delay: step.delay,
            })
    }
}

#[napi]
pub struct AccountCycle {
    inner: arccode_agent_engine::accounts::Accounts,
}

#[napi]
impl AccountCycle {
    #[napi(constructor)]
    pub fn new(count: u32, preferred: Option<u32>) -> Self {
        Self {
            inner: arccode_agent_engine::accounts::Accounts::new(count, preferred),
        }
    }
    #[napi(getter)]
    pub fn current(&self) -> u32 {
        self.inner.current()
    }
    #[napi]
    pub fn advance(&mut self, limited: bool, visible: bool) -> Option<u32> {
        self.inner.advance(limited, visible)
    }
}
