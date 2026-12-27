#!/bin/sh
# Installs OpenTUI's native library for the pinned release, checked against opentui-native.txt, and links it as the
# host's for .cargo/config.toml. Prints the directory for OPENTUI_LIB_DIR.
# Usage: script/opentui-native.sh [rust-target]
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
target=${1:-$(rustc -vV | sed -n 's/^host: //p')}
version=$(sed -n 's/^opentui = .*version = "=\([^"]*\)".*/\1/p' "$root/Cargo.toml")
set -- $(grep "^v$version $target " "$root/script/opentui-native.txt")
[ $# = 4 ] || { echo "opentui-native: no release $version for $target" >&2; exit 1; }
platform=$3 sum=$4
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
[ "$target" != "$(rustc -vV | sed -n 's/^host: //p')" ] || ln -sfn "$target" "$root/.opentui/v$version/host"
echo "$dest"
