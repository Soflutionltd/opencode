# ArcCode agent step policy

Internal ArcCode macOS builds embed this Node-API module at compile time. The portable
host uses `src/session/runner/agent-policy.ts` in the core package. Keep both
implementations in sync. The module receives only finish reasons, flags, outcome
tags and streak counts. Each logical step owns a new policy. Retries reuse it.
The host owns tool execution, approvals, cancellation, model requests and durable
history. Never store allowances on the shared module.

## Local verification on macOS

From the repository root, use a temporary target directory. The preload checks
that the tests actually resolve the Rust class bundled by the CLI plugin.

```sh
set -eu
test "$(uname -s)" = Darwin
work=$(mktemp -d)
cd packages/desktop
cargo build --locked --manifest-path ../core/native/agent/Cargo.toml --target-dir "$work"
cp "$work/debug/libarccode_agent.dylib" "$work/agent.node"
cd ../core
set -- ./test/session-agent-policy.test.ts ./test/session-runner.test.ts \
  ./test/session-step.test.ts ./test/session-runner-retry.test.ts \
  ./test/session-step-duplicate-tool-id.test.ts ./test/session-inbox-plan.test.ts \
  ./test/session-runner-tool-events.test.ts
bun test --timeout 30000 "$@"
ARCCODE_AGENT_BINARY="$work/agent.node" bun test --timeout 30000 \
  --preload ../cli/script/agent-policy-preload.ts "$@"
```

The test provider replays scripted responses. Suite time and peak memory include
the test harness. They do not measure production latency or desktop memory.
