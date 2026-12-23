# ArcCode agent engine

The `engine` crate runs without Bun, Node-API or third-party dependencies. It
selects inbox entries by admission index, schedules the next action at each
session boundary and handles step completion and recovery. Each drain owns its
own scheduler. Retries share a step policy only within one logical step.
Each attempt has a separate tool batch. Provider-executed tools bypass local
dispatch. Local tools report success by slot, independent of completion order.
The engine resolves competing failures and selects UTF-8 output boundaries.

Connection policy selects session WebSocket timeouts, classifies one-shot
failures and tracks retry budgets per request. The host supplies timestamps,
jitter samples and failure metadata. A certificate error stops before retry.

Internal ArcCode macOS builds embed the Node-API adapter and a worker-based
Zstandard codec for code execution snapshots. The scheduler only receives tags,
counts and flags. The codec owns a copy of the input bytes until its worker
finishes. Existing frames without a declared size are read as streams.

The TypeScript host still requires Bun. It serializes inbox changes, commits
events, runs hooks, enforces permissions and owns authentication, network I/O,
tool implementations and cancellation. Keep the portable implementations in sync.
To switch back, rebuild
with the portable modules before starting a session. Never replay effects
through another implementation after an error.

## Local verification on macOS

From the repository root, use a temporary target directory. The preload checks
that the tests actually resolve the Rust class bundled by the CLI plugin.

```sh
set -eu
test "$(uname -s)" = Darwin
work=$(mktemp -d)
cd packages/desktop
cargo test --locked --manifest-path ../core/native/agent/Cargo.toml -p arccode-agent-engine --target-dir "$work"
cargo build --locked --manifest-path ../core/native/agent/Cargo.toml --target-dir "$work"
cp "$work/debug/libarccode_agent.dylib" "$work/agent.node"
cd ../core
set -- ./test/session-agent-policy.test.ts ./test/session-runner.test.ts \
  ./test/session-step.test.ts ./test/session-runner-retry.test.ts \
  ./test/session-step-duplicate-tool-id.test.ts ./test/session-inbox-plan.test.ts \
  ./test/session-runner-tool-events.test.ts ./test/codemode/snapshot-codec.test.ts \
  ./test/codemode/repl.test.ts ./test/codemode/snapshot-sweep.test.ts \
  ./test/codemode/snapshot-file.test.ts ./test/session-model-request-hooks.test.ts \
  ./test/session-model-request.test.ts ./test/session-model-transport.test.ts \
  ./test/session-model-transport-live.test.ts ./test/tool-output.test.ts \
  ./test/tool-cancel.test.ts ./test/tool-execute.test.ts ./test/session-tool-progress.test.ts \
  ./test/session-compaction-transport.test.ts ./test/session-checkpoint-transport.test.ts
bun test --timeout 30000 "$@"
ARCCODE_AGENT_BINARY="$work/agent.node" bun test --timeout 30000 \
  --preload ../cli/script/agent-policy-preload.ts "$@"
```

The test provider replays scripted responses. Suite time and peak memory include
the test harness. They do not measure production latency or desktop memory.
