# Sourced by the native development launchers. Keep the unoptimized Mac build
# below the linker's 24-bit DWARF offset limit without changing panic behavior.
if [[ "$OSTYPE" == darwin* && -z ${RUSTC_WRAPPER+x} && -z ${CARGO_BUILD_RUSTC_WRAPPER+x} &&
      -z ${RUSTC_WORKSPACE_WRAPPER:-} && -z ${CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER:-} ]]; then
  desktop_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
  export RUSTC_WRAPPER="$desktop_root/apps/desktop/scripts/rustc-compact-unwind.sh"
  export OPENCODE_RUNE_REMAP_PATHS=0
  export OPENCODE_RUNE_SHARE_GENERICS=0
  # Cargo can reuse objects created before RUSTC_WRAPPER was set.
  export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$desktop_root/target/mac-dev}"
fi
