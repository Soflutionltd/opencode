# OpenCode native CLI

The command line and terminal interface in Rust, built on OpenTUI's Rust crates. It is a client of the service
(`packages/core/native/agent`) and talks to it over HTTP. Its binary is `opencode-native`, which ArcCode ships as `arccode`.

## Build and run

```sh
cd packages/cli-rs
sh script/opentui-native.sh   # OpenTUI's native library, once for each release of it
cargo build --release --bin opencode-native
```

Run cargo inside `packages/cli-rs`: it reads `.cargo/config.toml` only there.

Run `target/release/opencode-native` in a project directory to open the TUI, or add `-c` to continue the last
session there.

## Server

The client runs the server from `OPENCODE_TS_BIN`, else the `opencode` beside its own executable, else `opencode` on
`PATH`. It shares sessions, the background service, and `cli.json` with the TypeScript client.

## ArcCode

With the `arccode` feature the client is `arccode`, which ArcCode carries in `Contents/MacOS` beside `arccode-server`. It only
uses that service, on the channel `arccode-internal`, and leaves updates, removal and plugin changes to the app
(`opencode_util::ARCCODE`):

```sh
cd packages/cli-rs
OPENTUI_LIB_DIR=$(script/opentui-native.sh) cargo build --bin opencode-native --no-default-features --features arccode,script
```

OpenTUI's library links LGPL code (FFmpeg) statically: its licenses are copied into the app, and a public release must also
let people relink it.

## Editor

rust-analyzer finds no project at the repository root. Open `packages/cli-rs`, or set
`"rust-analyzer.linkedProjects": ["packages/cli-rs/Cargo.toml"]`.

## Plugins

With the feature `ts`, which ArcCode leaves out, the client runs TypeScript TUI plugins in a process of Bun. Script
plugins run in its own process: a directory with a `plugin.toml` and an `init.js`, in a confined JavaScript.

- [`docs/plugins.md`](docs/plugins.md): how plugins work and how to write one.
- [`docs/plugin-abi.md`](docs/plugin-abi.md): the full plugin contract.

## More

- [`docs/architecture.md`](docs/architecture.md): the crates, the server connection, the store, and the TUI.
- [`docs/testing.md`](docs/testing.md): the recordings of the original TypeScript client and the other checks.
