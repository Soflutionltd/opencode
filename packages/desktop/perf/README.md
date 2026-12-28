# Measures

Everything here runs from `packages/desktop` with Rust alone. The TypeScript benches that needed Bun and Strobe are in the history, before 0.0.148.

## Launch

```sh
cargo run --release -p opencode-dev-tools -- measure launch <build> [other build] [--runs 20] [--first] [--server <url>]
```

A build is an `.app` or an executable. Each launch gets a throwaway home, a mock keychain and none of your environment, so your profile, conversations and accounts are never read. The app starts without a server of its own. The window shows for a moment and may take the focus: leave the computer alone while it runs.

- Times come from the marks the app writes with `--launch-trace`, counted from the creation of its process by the system: `main.entered`, `window.created`, `frame.first.presented`, `input.ready`, `content.live`.
- Launches are later ones, of a profile made by one launch that is not counted. `--first` gives each launch a new profile.
- `content.live` needs a server that answers (`--server`, its password `measure`). Without one the line says `not reached`, and each launch takes about ten seconds: the time the app waits before it quits.
- With two builds the launches alternate, and the last column is the median of the differences between pairs with its 95 % range. A build is called `slower` or `faster` only when that whole range is on one side.
- The program starts the app itself, as a child. The Dock goes through Launch Services, which adds time that this does not see.

## Size

```sh
cargo run --release -p opencode-dev-tools -- measure size <build> [other build]
```

Bytes of the whole build and of each of its programs.

## Tabs

The time to switch between long conversations: [tab-switch.md](tab-switch.md), and [with many worktrees](tab-switch-worktrees.md).

## Not measured any more

Scrolling, typing, pane resizing, streaming, update restarts and idle wakes were timed by the old benches with Strobe. Nothing replaces them yet: the performance panel of the app and `--features frame-profile` show them by hand.
