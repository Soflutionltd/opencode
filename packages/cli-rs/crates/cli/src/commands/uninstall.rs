use opencode_service::delegate;
use opencode_util::error;

use super::Context;
use crate::args::UninstallArgs;

pub fn run(_context: &Context, _args: &UninstallArgs) -> error::Result<()> {
    if opencode_util::ARCCODE {
        opencode_util::bail!("This command comes with ArcCode; remove the app to remove it");
    }
    // The TypeScript binary replaces this process, so this process's queued records go first.
    crate::telemetry::flush();
    Err(delegate::forward().into())
}
