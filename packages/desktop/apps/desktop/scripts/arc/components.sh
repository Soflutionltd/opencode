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
  mkdir -p "$work/$1"
  git -C "$2" archive "$3" | tar -xf - -C "$work/$1"
  printf '%s %s\n' "$1" "$3" >> "$work/components.lock"
}
: > "$work/components.lock"
extract hub "${ARCCODE_HUB_SOURCE:-$projects/McpHub}" 4735d179b4b4051d69d16e34e15628a5e8f62f12
extract pilot "${ARCCODE_PILOT_SOURCE:-$projects/MemoryPilot}" 54db79ecdc65d7e0bd296aa53bb7579f7c8b7785
model="$bundle/Resources/E5"
mkdir -p "$bundle/MacOS" "$model"
for file in tokenizer.json model.onnx; do
  if [[ -n ${ARCCODE_MODEL_SOURCE:-} ]]; then
    cp "$ARCCODE_MODEL_SOURCE/$file" "$model/$file"
  else
    curl -fsSL --proto '=https' --proto-redir '=https' --retry 2 "https://huggingface.co/intfloat/multilingual-e5-small/resolve/614241f622f53c4eeff9890bdc4f31cfecc418b3/onnx/$file" -o "$model/$file"
  fi
done
(cd "$model"; shasum -a 256 -c <<'HASH'
ca456c06b3a9505ddfd9131408916dd79290368331e7d76bb621f1cba6bc8665  model.onnx
0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39  tokenizer.json
HASH
)
cp "$here/E5-LICENSE" "$model/LICENSE"
cp "$work/hub/LICENSE" "$bundle/Resources/McpHub-LICENSE"
cp "$work/pilot/LICENSE" "$bundle/Resources/MemoryPilot-LICENSE"
cp "$work/components.lock" "$bundle/Resources/ArcCode-components.lock"
core="$work/pilot/crates/memorypilot-core"
# Retain the upstream vector storage, legacy readers and ranking functions.
python3 - "$here" "$core" <<'PY'
import sys
from pathlib import Path
src, core = map(Path, sys.argv[1:])
manifest = core / "Cargo.toml"
lines = manifest.read_text().splitlines()
dep, = [line for line in lines if line.startswith("tokenizers = ")]
lines.remove(dep)
lines.insert(lines.index("[dependencies]")+1, dep)
manifest.write_text("\n".join(lines)+"\n")
engine = core / "src/embedding.rs"
old = engine.read_text()
engine.write_text((src/"embedding.rs").read_text() + old[old.index("const LEGACY_SMALL_DIM"):old.index("/// The embedding model,")] + old[old.index("pub fn cosine_similarity"):old.index("/// Tests of what happens without the model")])
PY
cp "$here/memory.rs" "$work/pilot/src/main.rs"
for name in pilot hub; do
  bin=MemoryPilot
  if [[ $name == hub ]]; then bin=McpHub; fi
  cargo build --locked --manifest-path "$work/$name/Cargo.toml" --target-dir "$work/target" --target "$target" --bin "$bin" ${opts[@]+"${opts[@]}"}
  cp "$work/target/$target/$profile/$bin" "$bundle/MacOS/$bin"
done
