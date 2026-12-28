#!/usr/bin/env bash
# 5-second scaffolder for OpenCode (Rune) PsychoScript plugins (.ts, .tsx, or .js).
# Usage: scripts/new-plugin.sh <name> [--ts|--tsx|--js] [--dir <parent-dir>] [--force]
set -euo pipefail
FROM="$PWD"
cd "$(dirname "${BASH_SOURCE[0]}")/.."
exec cargo run -q -p opencode-dev-tools -- new-plugin --from "$FROM" "$@"
