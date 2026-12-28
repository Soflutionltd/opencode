#!/usr/bin/env bash
# Puts the browser engine in ArcCode.app, and signs the whole with the Developer ID so that Apple
# can notarize it. Everything is signed from the inside out, with the hardened runtime.
#
#   sign.sh <ArcCode.app> <browser engine .app>
set -euo pipefail
APP=${1:?usage: sign.sh APP ENGINE}
ENGINE=${2:?usage: sign.sh APP ENGINE}
HERE=$(cd "$(dirname "$0")" && pwd)
ID=${ARCCODE_SIGNING_IDENTITY:-Developer ID Application: Soflution ltd (TB8CC687M3)}
BROWSER="$APP/Contents/Helpers/ArcCode Browser.app"

work=$(mktemp -d "${TMPDIR:-/tmp}/arccode-sign.XXXXXX")
trap 'rm -rf "$work"' EXIT
# Apple's time service does not always answer.
sign() {
  for wait in 2 5 15 0; do
    codesign --force --timestamp --options runtime --sign "$ID" "$@" && return
    sleep "$wait"
  done
  return 1
}

rm -rf "$BROWSER"
mkdir -p "$APP/Contents/Helpers"
cp -Rc "$ENGINE" "$BROWSER"
plist="$BROWSER/Contents/Info.plist"
# macOS names the browser engine when a site asks for the camera or the microphone.
plutil -replace CFBundleName -string "ArcCode Browser" "$plist"
plutil -replace CFBundleDisplayName -string "ArcCode Browser" "$plist"
plutil -replace NSCameraUsageDescription -string "ArcCode lets websites you allow in the browser pane use your camera." "$plist"
plutil -replace NSMicrophoneUsageDescription -string "ArcCode uses your microphone for voice calls and lets websites you allow in the browser pane use it." "$plist"
rights="$HERE/../../../browser-engine/entitlements.plist"
frame="$BROWSER/Contents/Frameworks/Chromium Embedded Framework.framework"
for library in "$frame"/Libraries/*.dylib; do sign "$library"; done
sign "$frame"
for helper in "$BROWSER"/Contents/Frameworks/*.app; do
  sign --preserve-metadata=identifier --entitlements "$rights" "$helper"
done
sign --identifier com.soflution.opencode.live.browser-engine --entitlements "$rights" "$BROWSER"

# An older build named the engine by a path of the Mac it was made on.
plutil -remove LSEnvironment "$APP/Contents/Info.plist" 2>/dev/null || true

# Node compiles code as it runs. Apple refuses the right to be debugged, which it comes with.
cat > "$work/node.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>com.apple.security.cs.allow-jit</key><true/>
  <key>com.apple.security.cs.allow-unsigned-executable-memory</key><true/>
  <key>com.apple.security.cs.disable-library-validation</key><true/>
</dict></plist>
PLIST
cat > "$work/app.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>com.apple.security.device.audio-input</key><true/></dict></plist>
PLIST
main=$(plutil -extract CFBundleExecutable raw "$APP/Contents/Info.plist")
# Every other program, wherever a part of the app puts it.
while IFS= read -r -d '' file; do
  [ "$file" != "$APP/Contents/MacOS/$main" ] || continue
  file -b "$file" | grep -q '^Mach-O' || continue
  case "$file" in
    */bin/node) sign --identifier node --entitlements "$work/node.plist" "$file" ;;
    *) sign --identifier "$(basename "$file")" "$file" ;;
  esac
done < <(find "$APP/Contents/MacOS" "$APP/Contents/Resources" -type f -print0)
sign --entitlements "$work/app.plist" "$APP"
codesign --verify --deep --strict "$APP"
