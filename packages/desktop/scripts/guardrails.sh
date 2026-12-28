#!/usr/bin/env bash
# Single entry point for all cheap guardrails to run before pushing:
#   - scripts/arch-check.sh    (resolved crate layers, cycles, forbid unsafe, App fields, no tests, 800-line cap, wildcards, structure)
#   - scripts/file-size.sh     (repo-wide 800-warn / 1500-error Rust file-size ratchet)
#   - scripts/folder-shape.sh  (prefix families and folder breadth)
#   - scripts/dialog-size.sh   (DialogSize preset enforcement)
#   - scripts/tables-check.sh  (stories order, command order, rune i18n keys/coverage, opencode-plugin-spec --check)
#   - plugin-props    (every ui.<node> prop under plugins/ is one the plugin contract gives it)
#   - external-open   (pages and files open through crates/harness-log)
#   - net-trust       (every ureq agent and wss:// socket checks certificates as the OS does)
#   - engine-revision, office-engine-revision (what an engine is built from changes only together with its revision)
#   - cursor-allow    (every cursor the app sets is in scripts/cursor-allow.txt with the official line that justifies it)
#   - text-clip, motion-check (text and disclosures that would be cut or jump)
#   - private-strings (no private tailnet hosts, CGNAT IPs, personal home paths, or machine hostname guards in scripts/JSON/TS)
#
# They are in tools/dev/src/checks, and need nothing but Rust.
#
# Slow compile/lint checks remain separate:
#   - scripts/clippy.sh
#   - cargo check -p session-view --examples
#   - pwsh scripts/web.ps1 -Check
#
# Usage: scripts/guardrails.sh [<check> [options]]
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd "$ROOT"
exec cargo run -q -p opencode-dev-tools -- check "$@"
