- ArcCode is written in Rust. Its parts: `packages/desktop` (the app), `packages/core/native/agent` (the service), `packages/cli-rs` (the `arccode` command), `packages/ai-rs` (connections to model providers) and `packages/process-daemon` (terminals). The iPhone app, `packages/mobile`, is written in Flutter.
- The original TypeScript code, run by Bun, left the repository. The tag `old-bun-code` holds its last version: read it with `git show old-bun-code:<path>` when a behavior has to be compared. Do not bring Bun, Node.js or a similar runtime back.
- `packages/protocol/openapi.json` describes the HTTP API as the original service had it. The schemas of plugins point to it.
- This repository does not use Changesets. Each delivered change has its version in `CHANGELOG.md`.

## Desktop (OpenCode Rune)

- `packages/desktop` is a self-contained Rust/Rune Cargo workspace (native desktop app, WebGPU browser app, Windows installer, and shared Rune crates) with its own `Cargo.toml`, `Cargo.lock`, `AGENTS.md`, `ARCHITECTURE.md`, and `scripts/guardrails.sh` / `scripts/guardrails.ps1`.
- Always run Cargo commands and Rune scripts with working directory set to `packages/desktop` (for example, `cd packages/desktop && cargo run -p opencode-desktop` or `cd packages/desktop && pwsh scripts/guardrails.ps1`). Never pass `--manifest-path packages/desktop/Cargo.toml` from the monorepo root: Rune's `.cargo/config.toml` and workspace scripts expect `packages/desktop` as the current working directory.
- Read `packages/desktop/AGENTS.md` before making changes inside `packages/desktop`.

## Branch Names

Use a short branch name of at most three words, separated by hyphens. Do not use slashes or type prefixes such as `feat/` or `fix/`.

Examples: `session-recovery`, `fix-scroll-state`, `regenerate-sdk`.

## Commits and PR Titles

Use conventional commit-style messages and PR titles: `type(scope): summary`.

Valid types are `feat`, `fix`, `docs`, `chore`, `refactor`, and `test`. Scopes are optional and must be a single `[a-zA-Z0-9-]+` package or area name (for example `core`, `opencode`, `tui`, `desktop`, `ui`, `sdk`, or `plugin`). Do not use comma-separated or multi-package scopes such as `feat(tui,desktop):` — pick the primary package or omit the scope.

Examples: `fix(tui): simplify thinking toggle styling`, `docs: update contributing guide`, `chore(sdk): regenerate types`.

## Style

- Keep things in one function unless composable or reusable. Do not extract single-use helpers preemptively.
- Validate unknown values once at the boundary that owns them, and pass typed values inward.
- Before adding complexity for a speculative race or security edge case, explain the concrete failure mode, its likelihood and the cost, and get agreement.
- Prefer early returns to `else`, and iterator chains to loops with accumulators.
- Comments say what is not obvious: constraints and surprising behavior.
- No `#[allow]` or `#[expect]`, and no `unwrap` outside tests: errors are explicit.

## Checks

- `.husky/pre-push` runs the format and clippy checks of the workspaces a push changes. Set it up once with `git config core.hooksPath .husky`.
- Run cargo inside each workspace. Their README or AGENTS file has its commands.
- Tests use the real implementation, isolated folders and scripted models. They never touch the user's profile, conversations or accounts.

## Session Core

- Keep durable events minimal: record irreducible new facts and do not repeat state derivable by folding the ordered aggregate history. Enrich projections and read models with previous or derived state when consumers need self-contained views.
- Keep durable prompt admission separate from model execution. `Session.prompt(...)` publishes `session.inbox.enqueued`, whose projection inserts one durable `session_inbox` row, before scheduling advisory `SessionExecution.wake(sessionID)` unless `resume: false` requests admit-only behavior. Delivery publishes `session.inbox.delivered`; its projection consumes the inbox row and inserts the visible message in the same transaction. `session_inbox` stores only unconsumed work.
- Reusing a Session ID adopts the existing Session. Reusing a user or synthetic inbox item ID is idempotent when Session and type match: the first admission wins and the retried payload, metadata, and delivery mode are ignored, whether the item is still pending or already delivered (reconciled from the projected message without retained enqueue history). Cross-Session or cross-type reuse fails. Control items keep their operation-specific conflict behavior.
- Keep `SessionExecution` process-global and Session-ID based. Its local implementation owns the process-local Session coordinator and discovers placement through `SessionStore` plus `LocationServiceMap.get(session.location)` only when a drain starts; no layer should take a Session ID. Interruption targets the active process-local ownership chain for that Session; interruption of a known but idle or locally unowned Session is a no-op, while the public API rejects an unknown Session.
- Keep `SessionRunner`, model resolution, tool registry, permissions, and filesystem Location-scoped. Omitted `Location.workspaceID` means implicit-local placement; explicit workspace identity remains reserved for future placement semantics.
- Each step is one explicit `llm.stream` call that continues from reloaded history. Do not add an in-memory tool loop.
- Keep local Session drains process-local until clustering is implemented. `SessionRunCoordinator` joins explicit same-Session resumes, coalesces prompt wakeups, and allows different Sessions to run concurrently. A write-ahead execution claim marks a process-local busy period for restart recovery: terminal completion, failure, or user interruption releases it, while shutdown interruption and process death preserve it. Startup recovery resumes claimed Sessions with durable per-execution attempt accounting. Running subagent Jobs own recovery of the children they represent. The claim is a recovery marker, not clustered ownership, fencing, or an exactly-once guarantee.
- Keep delivery vocabulary explicit. Prompts steer by default. At safe step boundaries, steered compaction takes priority up to the first steered move control; other steers retain enqueue order. At an idle boundary, steers take priority; otherwise exactly one queued item delivers before the runner reevaluates continuation. Inbox items may be cancelled or changed between queue and steer before delivery. Promoting new user input resets the selected agent's step allowance; a batch of steers resets it once.
- One step is one logical LLM call; its durable record covers only the model-visible span. Do not write "provider turn", and do not use bare "turn" for a single call: "turn" is reserved for the future assistant-turn unit containing all steps from prompt promotion until the session would go idle.
- Keep event replay ownership separate from clustered Session execution ownership.
