# Testing

The client was written from OpenCode's TypeScript client, which left the repository (tag `old-bun-code`). What that
client drew, sent and answered is recorded in `parity/fixtures/`, and the tests compare with it. An intended difference
is a file in `parity/deviations/` that states both behaviors and the reason. Paths are relative to `packages/cli-rs`,
and commands run there.

| Recording | Compares | Read by |
| --- | --- | --- |
| `recorded/`, `<group>/*.json` | A function's answers over a corpus | the crates' tests (`opencode_parity::recorded`) |
| `<group>/<name>.json` with `lines` | One widget's cells | `opencode_parity::assert_fixture` |
| `<group>/<name>.app.json` | The whole TUI's screens and requests, over an in-memory server | `crates/tui/tests/all/app.rs` |

Nothing records them again: when a behavior changes on purpose, change its test, and its recording if it has one.

## Running

```sh
sh script/opentui-native.sh                       # OpenTUI's native library, once for each release of it
cargo fmt --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --no-fail-fast
cargo test -p opencode-tui --test all tabs::      # one area of the TUI's tests
cargo deny --workspace --locked check --hide-inclusion-graph
```

`opencode-tui` and `opencode-tui-ui` link the static OpenTUI library, so each has one integration test binary,
`tests/all/main.rs`, with a module for each area and shared helpers in `tests/all/support`. Add a module there, not a
new `tests/*.rs`. A few tests of TypeScript plugins run Bun and skip without it; `OPENCODE_RS_REQUIRE_TS=1` makes them fail
instead. `sh script/check-windows.sh` and `sh script/check-target.sh <target>` check that the workspace compiles for
another system.

## Cells

Screens are compared cell by cell: symbol, foreground, background and attributes. A recording is JSON with the size and
style table on its first line, then one line per row with its text and its `[style, cell count]` runs
(`crates/parity/src/fixture.rs`):

```json
{"width":100,"height":30,"styles":["#eeeeeeff #0a0a0aff 0",…],"lines":[
["  ┃ text…",[[4,2],[5,1],[0,95]]],
…
]}
```

On a difference the test writes the cells it got to `$TMPDIR/opencode-parity/`, to diff with the recording. A checkpoint
of the whole TUI blanks its `masks`, and its `deviation` names the files of `parity/deviations/` and how many cells each
lets differ. Every write must match in order, and every read must be in the recording.

## Plugin twins

Two in-repo script plugins ([`plugins.md`](plugins.md#script-plugins)) are held to frozen traces in
`parity/fixtures/script/<plugin>.json`, with no allow-list entries, at two levels of `cargo test`:

- **Plugin calls (`crates/plugin/src/twin.rs`).** A recording `abi::Read`/`abi::Host` answers reads from a table,
  drives a list of steps, and asserts the trace (manifest, setup, per-step return value and host log) equals the
  fixture as JSON regardless of key order.
- **TUI (`crates/tui/tests/all/plugin_twins.rs`).** Drives the real TUI on a fake server and asserts equal rendered
  screens and server requests (writes in order, reads as a sorted set).

Run them with `cargo test -p opencode-plugin --lib twin::` and `-p opencode-tui --test all plugin_twins::`.

The five in-repo script plugins are:

- **Frozen traces:** `counter` (`crates/plugin/examples/script/counter`, trace in
  `parity/fixtures/script/counter.json`) and `title` (`parity/plugins/title/init.js`, trace in
  `parity/fixtures/script/title.json`).
- **Quick start:** `hello` (`crates/plugin/examples/script/hello`), covered by loader, script, TUI and CLI tests.
- **State machines:** `life` (`parity/plugins/life/init.js`) and `other`
  (`parity/plugins/other/init.js`, the failing distractor), driven against
  `parity/machines/plugins.json` by `crates/tui/tests/all/plugin_machines.rs`.

### Ports outside the repository

Set `OPENCODE_PORTS_DIR` to run every `<name>/` holding `script/`, `twin.json` and `twin.trace.json` (filter with
`OPENCODE_PORTS_ONLY=<name>[,<name>...]`; skips when unset):

```sh
OPENCODE_PORTS_DIR=/path/to/plugins cargo test -p opencode-plugin --lib twin::tests::ports_twins_produce_equal_traces -- --nocapture
OPENCODE_PORTS_DIR=/path/to/plugins cargo test -p opencode-tui --test all plugin_twins::ports_twins_match_in_the_tui -- --nocapture
```

`twin.json` defines either a single run (`options`, `answers`, `steps`, `allow`) or named `cases`
(`{ name, options?, answers?, steps, allow? }`), plus an optional `tui` check (`{ width?, height?, route?, options?,
steps }` with `wait_for`, `wait_gone`, `dispatch`, `press`):

- `options`: optional JSON passed as `setup.options`.
- `answers`: optional `RecordingHost` read table: `theme_mode`, `colors` (`{ token: "#rrggbbaa" }`), `storage`
  (mutable across steps), `sessions`, `session_list`, `families`, `messages`, `pending`, `models`, `providers`,
  `limits`, `model`, `info` (`{ version?, size?, location?, failed_plugins? }`), `route`, `interactive`,
  `shortcuts`, `dialogs_open`, `keymap_pending`, `tabs_enabled`, `tabs`, `composer`, `variants`, `themes`,
  `theme`, `selection`, `mode`, `settings`, `utc_offset`.
- `steps`: tagged by `"type"`: `render_slot` (`{ path, input?, changed? }`), `render_route` (`{ name, changed? }`),
  `render_code_block` (`{ language, fence }`), `command` (`{ name, input? }`), `mount` (`{ path, input?, mounted }`),
  `route_mount` (`{ name, mounted }`), `event` (`{ event }`), `reply` (`{ id, ok? | error? }`), `cancel` (`{ id }`),
  `dialog_answer` (`{ slot, input? }`), `dialog_close` (`{ number }`), `timer` (`{ id }`), `view_surface`
  (`{ name, input?: { width?, height?, palette?, full?, panel?, changed?, slot? } }`), `key` (`{ surface?, event }`).
- `allow`: optional `[{ "path": "/...", "reason": "..." }]` (non-empty JSON pointer and one-line reason; top-level
  entries apply to every case).

## Windows, by hand

`crates/cli/tests/windows_smoke.rs` checks on a pseudoconsole that the TUI reaches home and that Ctrl+C leaves the
alternate screen. What a person sees in a real terminal needs this checklist, on Windows 11 24H2 or Windows 10 1809
or later, before a Windows build ships and when a release changes console code.

Unzip `opencode-native-<version>-x86_64-pc-windows-msvc.zip` (or `aarch64-pc-windows-msvc`) into a folder without
spaces, such as `C:\tools\opencode-native`, keeping `opencode-native.exe` beside the `opencode.exe` it starts. Run
`Unblock-File *` there from PowerShell, because the build is not signed, and check that `opencode-native --version`
prints the release. Install `nvim` (`winget install Neovim.Neovim`), and open a git repository with a few files.

Run every check in Windows Terminal (with PowerShell 7 and with `cmd.exe`) and in VS Code's integrated terminal. If
you can, run them in conhost too, which has known limits (no OSC 52 copy, weaker key reporting). mintty and Git Bash
without ConPTY are not supported, because the program's input there is a pipe. Record your machine, the Windows,
Windows Terminal, VS Code and `opencode-native` versions, and for each failure the check, the terminal, and what you
did, expected and got.

1. **Start and quit.** Run `opencode-native`, wait for home, press Ctrl+C. The logo and "Ask anything" show. It exits
   0 (`$LASTEXITCODE`, `%ERRORLEVEL%`) to a clean prompt with no stray escape text, and typing echoes normally.
2. **Keys.** In the prompt: type, Left, Right, Home, End, Ctrl+Left, Ctrl+Right, Backspace, Delete, Shift+Enter for a
   new line, Up and Down for history; Ctrl+P and Esc; Ctrl+X then M. Each key acts once: none repeats, is lost, prints
   escape text, or shows a key release as input.
3. **Keys in mini.** Repeat check 2 in `opencode-native mini`.
4. **Mouse.** Click a session in the list, wheel through a long transcript, click dialog buttons. Clicks hit what is
   under the pointer, and the wheel scrolls the view, not the terminal's scrollback.
5. **Selection and copy.** Drag over message text and paste into Notepad; also Ctrl+X then Y. The selection
   highlights while dragging and pastes in Notepad (in conhost, copy does nothing).
6. **Paste.** Paste several lines from Notepad with Ctrl+V and with the terminal's paste. The text arrives once, as
   one paste, unsent; three or more lines show as `[Pasted ~N lines]`.
7. **Image paste.** Copy a screenshot (Win+Shift+S) and press Ctrl+V. It attaches as `[Image 1]`.
8. **Resize.** Drag the edge, maximize, restore, change the font size (Ctrl+= and Ctrl+-). Each redraws cleanly.
9. **Close the window** while the TUI runs, then run `opencode-native` in a new tab. No `opencode-native.exe` is left
   in Task Manager, the new run starts normally, and the service still runs (`opencode-native service status`).
10. **Theme.** Start in a dark, then a light, color scheme, and switch themes from the palette. The TUI picks the
    matching theme without a slow start, and a switch redraws everything.
11. **Links.** Ctrl+click a URL in a message, and open a link from a dialog. The default browser opens it.
12. **Sounds.** Let a session finish while the window is unfocused. The attention sound plays (Windows Terminal may
    notify), and unknown OSC sequences print nothing.
13. **External editor.** With `EDITOR=nvim` (`$env:EDITOR = "nvim"`), type text, press Ctrl+X then E, edit, `:wq`.
    nvim takes the screen with a normal cursor and no mouse garbage, and the TUI comes back with the edited text.
14. **GUI editors.** Repeat check 13 with `EDITOR=notepad` and `EDITOR=code --wait`. The text comes back after the
    editor closes.
15. **CLI prompts.** Step through `opencode-native auth login` with arrows, Enter and Ctrl+C. Prompts redraw in place
    from the left edge, and Ctrl+C prints "Cancelled" and exits.
16. **Piped input.** `echo hi | opencode-native mini` reads `hi`, then takes keys from the keyboard.
