#!/usr/bin/env bash
# Fast edit-compile-run loop for OpenCode (Rune) on macOS/Linux.
# Uses the `dev-fast` profile (`debug = 0` on workspace crates, 64 codegen units, `rune` at `-O2`),
# skips optional stories and the office feature crate via `--no-default-features --features knobs`,
# externalizes non-English locales via `OPENCODE_RUNE_BUNDLE_I18N=1` (~8 MiB less `.rodata` per
# relink while keeping all locales available at runtime), and enables plugin hot reload.
#
# Usage:
#   scripts/dev-fast.sh [app args...]
#   OPENCODE_DEV_OFFICE=1 scripts/dev-fast.sh [app args...]
#   OPENCODE_DEV_SCCACHE=1 scripts/dev-fast.sh [app args...]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
cd "$ROOT"
source "$ROOT/scripts/dev-macos-env.sh"

# Keep English embedded and load the other locales on demand from `target/dev-fast/i18n/`
# without enabling `apps/desktop`'s macOS font-bundle `cfg(bundle_assets)`.
export OPENCODE_RUNE_BUNDLE_I18N="${OPENCODE_RUNE_BUNDLE_I18N:-1}"

FEATURES="knobs"
if [ "${OPENCODE_DEV_OFFICE:-0}" = "1" ]; then
  FEATURES="knobs,office"
fi
# Keep build-time plugin embedding available when an env override requires it (matches dev.sh).
if [ "${OPENCODE_RUNE_EMBED_PLUGINS:-}" = "1" ] \
  || [ "${OPENCODE_RUNE_PACKAGED:-}" = "1" ] \
  || [ "${OPENCODE_RUNE_BUILD_CHANNEL:-local}" != "local" ]; then
  FEATURES="${FEATURES},embed-plugins"
fi

CARGO_ARGS=(run --profile dev-fast -p opencode-desktop --no-default-features --features "$FEATURES")

if [ "${OPENCODE_DEV_SCCACHE:-0}" = "1" ]; then
  CARGO_HOME_DIR="${CARGO_HOME:-$HOME/.cargo}"
  CARGO_CFG=""
  if [ -f "$CARGO_HOME_DIR/config" ]; then
    CARGO_CFG="$CARGO_HOME_DIR/config"
  elif [ -f "$CARGO_HOME_DIR/config.toml" ]; then
    CARGO_CFG="$CARGO_HOME_DIR/config.toml"
  fi
  CFG_HAS_BASEDIRS="0"
  CFG_BASEDIRS=""
  CFG_HAS_VERBATIM="0"
  CFG_VERBATIM=""
  CFG_HAS_BUILD_RF="0"
  CFG_UNPARSEABLE="0"

  if [ -n "$CARGO_CFG" ]; then
    # What cannot be read or added to is left alone rather than dropped.
    TOML_LINES="$(cd "$ROOT" && cargo run -q -p opencode-dev-tools -- cargo-config "$CARGO_CFG" --lines)" || CFG_UNPARSEABLE="1"

    if [ "$CFG_UNPARSEABLE" = "0" ] && [ -n "$TOML_LINES" ]; then
      while IFS=$'\t' read -r k v; do
        case "$k" in
          HAS_BUILD_RF) CFG_HAS_BUILD_RF="1" ;;
          BASEDIRS)     CFG_HAS_BASEDIRS="1"; CFG_BASEDIRS="$v" ;;
          VERBATIM)     CFG_HAS_VERBATIM="1"; CFG_VERBATIM="$v" ;;
        esac
      done <<< "$TOML_LINES"
    fi
  fi

  EXPLICIT_EMPTY_BASEDIRS="0"
  if [ -n "${SCCACHE_BASEDIRS+x}" ] && [ -z "$SCCACHE_BASEDIRS" ]; then
    EXPLICIT_EMPTY_BASEDIRS="1"
  elif [ -z "${SCCACHE_BASEDIRS+x}" ] && [ "$CFG_HAS_BASEDIRS" = "1" ] && [ -z "$CFG_BASEDIRS" ]; then
    EXPLICIT_EMPTY_BASEDIRS="1"
  fi

  if [ "$CFG_UNPARSEABLE" = "1" ]; then
    echo "dev-fast: user Cargo config cannot be safely merged (unsupported/forced [env] entry); skipping OPENCODE_DEV_SCCACHE injection to preserve settings." >&2
  elif [ "$EXPLICIT_EMPTY_BASEDIRS" = "1" ]; then
    echo "dev-fast: SCCACHE_BASEDIRS is explicitly empty; skipping basedir and --remap-path-prefix injection." >&2
  else
    BASEDIRS="$ROOT"
    for src in "${SCCACHE_BASEDIRS:-}" "$CFG_BASEDIRS"; do
      [ -z "$src" ] && continue
      IFS=':' read -r -a parts <<< "$src"
      for p in "${parts[@]}"; do
        [ -z "$p" ] && continue
        case ":$BASEDIRS:" in
          *":$p:"*) ;;
          *) BASEDIRS="$BASEDIRS:$p" ;;
        esac
      done
    done
    export SCCACHE_BASEDIRS="$BASEDIRS"

    # Merge shell + Cargo [env] verbatim env-deps and ensure CARGO_MANIFEST_DIR/PATH stay verbatim.
    VERBATIM=""
    for src in "${SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS:-}" "$CFG_VERBATIM" "CARGO_MANIFEST_DIR,CARGO_MANIFEST_PATH"; do
      [ -z "$src" ] && continue
      IFS=',' read -r -a items <<< "$src"
      for item in "${items[@]}"; do
        item="$(printf '%s' "$item" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')"
        [ -z "$item" ] && continue
        case ",$VERBATIM," in
          *",$item,"*) ;;
          *) VERBATIM="${VERBATIM:+$VERBATIM,}$item" ;;
        esac
      done
    done
    export SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS="$VERBATIM"

    if [ -n "${RUSTFLAGS+x}" ] || [ -n "${CARGO_ENCODED_RUSTFLAGS+x}" ] || [ -n "${CARGO_BUILD_RUSTFLAGS+x}" ] || [ "$CFG_HAS_BUILD_RF" = "1" ]; then
      echo "dev-fast: RUSTFLAGS / CARGO_ENCODED_RUSTFLAGS / build.rustflags is set; skipping --remap-path-prefix injection." >&2
    else
      HOST_TRIPLE="$(rustc -vV | sed -n 's/^host: //p')"
      RF_VAR="CARGO_TARGET_$(printf '%s' "$HOST_TRIPLE" | tr '[:lower:]-.' '[:upper:]__')_RUSTFLAGS"
      if [ -n "${!RF_VAR+x}" ]; then
        echo "dev-fast: $RF_VAR is set; skipping --remap-path-prefix injection." >&2
      else
        ESCAPED_ROOT="$(printf '%s' "$ROOT" | sed 's/\\/\\\\/g; s/"/\\"/g')"
        CARGO_ARGS+=(--config "target.${HOST_TRIPLE}.rustflags=[\"--remap-path-prefix=${ESCAPED_ROOT}=/w\"]")
      fi
    fi
  fi
fi

exec cargo "${CARGO_ARGS[@]}" -- --live --plugin-hot "$@"
