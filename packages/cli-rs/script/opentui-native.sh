#!/bin/sh
# Installs OpenTUI's native library for the pinned release without Bun: the same table and layout as
# opentui-native.ts, which reads the sha256 rows this script greps. Prints the directory for OPENTUI_LIB_DIR.
# Usage: script/opentui-native.sh [rust-target]
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
target=${1:-$(rustc -vV | sed -n 's/^host: //p')}
version=$(sed -n 's/^opentui = .*version = "=\([^"]*\)".*/\1/p' "$root/Cargo.toml")
platform=$(sed -n "s/^  \"$target\": { platform: \"\([^\"]*\)\".*/\1/p" "$root/script/opentui-native.ts")
[ -n "$version" ] && [ -n "$platform" ] || { echo "opentui-native: no release for $target" >&2; exit 1; }
sum=$(sed -n "/^  \"v$version\": {/,/^  },/s/^ *\"$platform\": \"\([0-9a-f]\{64\}\)\".*/\1/p" "$root/script/opentui-native.ts")
[ -n "$sum" ] || { echo "opentui-native: no sha256 for v$version $platform" >&2; exit 1; }
name=opentui-native-v$version-$platform.zip
dest=$root/.opentui/v$version/$target
if [ "$(cat "$dest/SHA256" 2>/dev/null)" != "$sum" ]; then
  staged=$dest.$$.tmp
  trap 'rm -rf "$staged"' EXIT
  mkdir -p "$staged/files/licenses"
  curl -fsSL -o "$staged/$name" "https://github.com/anomalyco/opentui/releases/download/v$version/$name"
  echo "$sum  $staged/$name" | shasum -a 256 -c - >&2
  unzip -q "$staged/$name" -d "$staged/zip"
  find "$staged/zip" -type f \( -name opentui.h -o -name libopentui.a -o -name opentui-static.lib \) \
    -exec cp {} "$staged/files/" \;
  find "$staged/zip" -type f \( -name 'LICENSE*' -o -name 'COPYING*' -o -name 'NOTICE*' -o -name 'AUTHORS*' \
    -o -name 'PATENTS*' -o -name '*-SOURCE.md' \) -exec cp {} "$staged/files/licenses/" \;
  [ -s "$staged/files/opentui.h" ] && [ -s "$staged/files/licenses/LICENSE" ]
  echo "$sum" > "$staged/files/SHA256"
  rm -rf "$dest"
  mv "$staged/files" "$dest"
fi
echo "$dest"
