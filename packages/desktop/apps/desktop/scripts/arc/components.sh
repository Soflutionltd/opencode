#!/bin/bash
# Called from packages/desktop. Only clean, pinned source archives enter the bundle.
set -euo pipefail
test "$(uname -s)" = Darwin
here=$(cd "$(dirname "$0")" && pwd)
projects="$here/../../../../../../../../MCP"
work="$1"
bundle="$2"
target="$3"
profile="${4:-debug}"
opts=()
if [[ $profile == release ]]; then opts+=(--release); fi
extract() {
  local core=""
  case "$1" in
    pilot) core=crates/memorypilot-core ;;
    hub) core=crates/mcphub-core ;;
  esac
  if [[ -n "$core" ]]; then
    local pinned current
    pinned=$(git -C "$2" rev-parse --verify "$3:$core")
    current=$(git -C "$2" rev-parse --verify "HEAD:$core")
    if [[ "$pinned" != "$current" ]]; then
      printf 'ArcCode: %s differs from the locked core. Keeping %s until compatibility review.\n' "$core" "$3" >&2
    fi
  fi
  mkdir -p "$work/$1"
  git -C "$2" archive "$3" | tar -xf - -C "$work/$1"
  printf '%s %s\n' "$1" "$3" >> "$work/components.lock"
}
mkdir -p "$work"
: > "$work/components.lock"
extract hub "${ARCCODE_HUB_SOURCE:-$projects/McpHub}" 303ea9754f47ccf86608543f57222ae44a32bc3c
extract pilot "${ARCCODE_PILOT_SOURCE:-$projects/MemoryPilot}" b4327f4c1fc9b2c6721c156ea2def7e96fc9663b
extract rocketwright "${ARCCODE_ROCKETWRIGHT_SOURCE:-$projects/rocketwright}" 08132e489744fb9d1580ac599e77826b41e3a1d0
# Staging it needs npm. The resources of an earlier app hold the same engine when its pins are the same.
engine="$bundle/Resources/Rocketwright"
if [[ -n ${ARCCODE_ROCKETWRIGHT_ENGINE:-} ]]; then
  pin=$(grep '^rocketwright ' "$work/components.lock")
  grep -qxF "$pin" "$ARCCODE_ROCKETWRIGHT_ENGINE/ArcCode-components.lock" || {
    echo "ARCCODE_ROCKETWRIGHT_ENGINE holds another version than $pin" >&2
    exit 1
  }
  arch=${target%%-*}
  lipo "$ARCCODE_ROCKETWRIGHT_ENGINE/Rocketwright/bin/node" -verify_arch "${arch/aarch64/arm64}"
  mkdir -p "$bundle/Resources"
  cp -R "$ARCCODE_ROCKETWRIGHT_ENGINE/Rocketwright" "$engine"
else
  bash "$work/rocketwright/scripts/stage-macos.sh" "$target" "$engine"
fi
model="$bundle/Resources/model-embed-v1"
mkdir -p "$bundle/MacOS" "$model"
for file in tokenizer.json encoder.onnx encoder.onnx_data; do
  if [[ -n ${ARCCODE_MODEL_SOURCE:-} ]]; then
    cp "$ARCCODE_MODEL_SOURCE/$file" "$model/$file"
  else
    curl -fsSL --proto '=https' --proto-redir '=https' --retry 2 "https://github.com/Soflutionltd/MemoryPilot/releases/download/model-embed-v1/$file" -o "$model/$file"
  fi
done
(cd "$model"; shasum -a 256 -c <<'HASH'
c4e4f96077a94083ad11323be8c300e4079625d65765bec134f5d5dcaf612540  encoder.onnx
278a7ff1248c3618e4bd11a607fc54f7bdc7778854230f3956d3f86bd9db4f3b  encoder.onnx_data
4d777ef5bdc1aa36227abdfb77c3e49e7b9c892d16e1b6bda41c393504828be4  tokenizer.json
HASH
)
cp "$here/Embed-LICENSE" "$model/LICENSE"
cp "$work/pilot/THIRD_PARTY_NOTICES.md" "$model/THIRD_PARTY_NOTICES.md"
cp "$work/hub/LICENSE" "$bundle/Resources/McpHub-LICENSE"
cp "$work/pilot/LICENSE" "$bundle/Resources/MemoryPilot-LICENSE"
cp "$work/components.lock" "$bundle/Resources/ArcCode-components.lock"
core="$work/pilot/crates/memorypilot-core"
# Use the upstream inference pipeline with immutable, offline model files.
cp "$here/model-pin.rs" "$core/src/model_pin.rs"
cp "$here/memory.rs" "$work/pilot/src/main.rs"
cp "$here/transfer.rs" "$work/pilot/src/transfer.rs"
cp "$here/sealed.rs" "$work/pilot/src/sealed.rs"
# Expose the pinned engine's own indexing and deduplication routines to the offline adapter.
cat >> "$core/src/db.rs" <<'RUST'

pub fn arc_index_fields(text: &str) -> (String, String) {
    (content_hash(text), Database::fts_index_content(text))
}

/// The text `seal_text` sealed with this key.
pub fn arc_open(key: &[u8; 32], sealed: &str) -> Option<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    String::from_utf8(vault::decrypt_bytes(key, &STANDARD.decode(sealed).ok()?)?).ok()
}

/// What a note stores of a text: the same one without a secret, nothing when it cannot be masked.
pub fn arc_mask(text: &str) -> Option<std::borrow::Cow<'_, str>> {
    vault::without_secret_values(text)
}
RUST
for name in pilot hub; do
  bin=MemoryPilot
  if [[ $name == hub ]]; then bin=McpHub; fi
  cargo build --locked --manifest-path "$work/$name/Cargo.toml" --target-dir "$work/target" --target "$target" --bin "$bin" ${opts[@]+"${opts[@]}"}
  cp "$work/target/$target/$profile/$bin" "$bundle/MacOS/$bin"
done
