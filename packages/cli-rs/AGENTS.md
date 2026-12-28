# cli-rs

The OpenCode native CLI (`opencode-native`), in Rust on OpenTUI. The root `AGENTS.md` applies too. User-facing names
say "native"; crates, this directory, and `OPENCODE_RS_*` variables say "rs".

## Build

- Run cargo in this directory, which holds `.cargo/config.toml`, after `sh script/opentui-native.sh` once.
- `rust-toolchain.toml` pins the toolchain.
- OpenTUI is the crates.io `opentui` at an exact `version` in `Cargo.toml`. To re-pin it, change these together: the
  release's rows in `script/opentui-native.txt`, the `version`, `Cargo.lock`, and the directory in
  `.cargo/config.toml`. Send changes to OpenTUI's crates to `anomalyco/opentui`.

## Checks

- `cargo fmt --check`
- `cargo clippy --locked --workspace --all-targets -- -D warnings`
- `cargo test --locked --workspace --no-fail-fast`

A few tests of TypeScript plugins run Bun, or an `opencode` binary, and skip without it;
`OPENCODE_RS_REQUIRE_TS=1` makes them fail instead.

Each of `opencode-tui` and `opencode-tui-ui` has one integration test binary, `tests/all/main.rs`, with one module per
area. Add tests as a module there, not as a new `tests/*.rs`.

## Rules

- This client was written from OpenCode's TypeScript client, which left the repository; the tag `old-bun-code` still
  holds it. `parity/fixtures/` keeps what it drew, sent and answered, and tests compare with these recordings: a
  difference that is not intended is a mistake. `parity/deviations/` states the intended ones.
- Tables that were generated from it (types of the API, commands, keybinds, themes) are now edited by hand.
- OpenTUI handles are not `Send`. Run network work through `App::spawn`, and never block the UI thread.
- Bound every queue between tasks and the UI.
- Where the TypeScript TUI uses `flexGrow`, use `grow().basis(Length::Auto)`; `grow()` alone sets basis 0.
- Declare third-party crates once in the root `[workspace.dependencies]`. A change to `deps-allow.txt` needs a
  maintainer's approval.
