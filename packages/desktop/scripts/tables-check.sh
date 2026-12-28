#!/usr/bin/env bash
# Checks hand-maintained tables and generated contract bindings:
#   - apps/desktop/src/stories/order.rs <-> STORY_LIST registrations
#   - apps/desktop/src/shell/commands/order.rs <-> built-in CommandEntry registrations
#   - crates/opencode-i18n/locales/rune/*.json coverage & unknown keys vs en.json
#   - crates/opencode-plugin-spec generated files <-> contract.json (`--check`)
# Usage: scripts/tables-check.sh
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd "$ROOT"
exec cargo run -q -p opencode-dev-tools -- check tables-check "$@"
