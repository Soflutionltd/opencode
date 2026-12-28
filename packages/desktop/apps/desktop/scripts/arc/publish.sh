#!/usr/bin/env bash
# Offers a signed ArcCode.app to everyone: Apple notarizes it, then it becomes the newest release
# on GitHub, which installed copies look for (`features/updater`). A push alone never does this.
#
#   publish.sh <ArcCode.app> <work folder> [folder of earlier releases]
#
# With --dry-run first, stops before GitHub. APPLE_API_KEY_PATH, APPLE_API_KEY and
# APPLE_API_ISSUER name the key of App Store Connect. The folder of earlier releases has one
# folder for each, with its ArcCode.app and latest.json: those copies download only the difference.
# The release published joins it.
set -euo pipefail
dry=0
if [ "${1:-}" = --dry-run ]; then dry=1; shift; fi
APP=${1:?usage: publish.sh [--dry-run] APP WORK [EARLIER]}
WORK=${2:?usage: publish.sh [--dry-run] APP WORK [EARLIER]}
EARLIER=${3:-}
: "${APPLE_API_KEY_PATH:?}" "${APPLE_API_KEY:?}" "${APPLE_API_ISSUER:?}"
ROOT=$(cd "$(dirname "$0")/../../../.." && pwd)
REPO=Soflutionltd/opencode
VERSION=$(plutil -extract CFBundleShortVersionString raw "$APP/Contents/Info.plist")
TAG="v$VERSION"
COMMIT=$(git -C "$ROOT" rev-parse HEAD)

[ "$(sed -n 's/^## Soflution Desktop \([0-9.]*\) .*/\1/p' "$ROOT/../../CHANGELOG.md" | head -1)" = "$VERSION" ] || {
  echo "the changelog does not start with $VERSION" >&2; exit 1; }
if [ "$dry" = 0 ]; then
  git -C "$ROOT" fetch -q origin dev
  git -C "$ROOT" merge-base --is-ancestor "$COMMIT" FETCH_HEAD || { echo "$COMMIT is not pushed" >&2; exit 1; }
  ! gh release view "$TAG" -R "$REPO" >/dev/null 2>&1 || { echo "$TAG is already published" >&2; exit 1; }
fi

rm -rf "$WORK"; mkdir -p "$WORK/out"
notarize() {
  xcrun notarytool submit "$1" --key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY" \
    --issuer "$APPLE_API_ISSUER" --wait --output-format json > "$WORK/notary.json"
  [ "$(plutil -extract status raw "$WORK/notary.json")" = Accepted ] || {
    xcrun notarytool log "$(plutil -extract id raw "$WORK/notary.json")" --key "$APPLE_API_KEY_PATH" \
      --key-id "$APPLE_API_KEY" --issuer "$APPLE_API_ISSUER" >&2
    exit 1
  }
}
/usr/bin/ditto -c -k --keepParent "$APP" "$WORK/app.zip"
notarize "$WORK/app.zip"
rm "$WORK/app.zip"
xcrun stapler staple -q "$APP"
spctl --assess --type execute "$APP"

# For a first installation.
DMG="$WORK/out/ArcCode-$VERSION-arm64.dmg"
mkdir "$WORK/disk"
cp -Rc "$APP" "$WORK/disk/ArcCode.app"
ln -s /Applications "$WORK/disk/Applications"
hdiutil create -quiet -volname ArcCode -srcfolder "$WORK/disk" -format ULMO "$DMG"
rm -rf "$WORK/disk"
codesign --timestamp --sign "${ARCCODE_SIGNING_IDENTITY:-Developer ID Application: Soflution ltd (TB8CC687M3)}" "$DMG"
notarize "$DMG"
xcrun stapler staple -q "$DMG"

(cd "$ROOT" && cargo run --locked --release -q -p opencode-dev-tools -- release "$APP" ../../CHANGELOG.md "$WORK/out" ${EARLIER:+"$EARLIER"})
ls -lh "$WORK/out"
[ "$dry" = 0 ] || exit 0

awk -v v="$VERSION" '/^## /{on=($4==v)?1:0; next} on' "$ROOT/../../CHANGELOG.md" > "$WORK/notes.md"
# Nobody sees the release until all of its files are there.
gh release create "$TAG" -R "$REPO" --draft --target "$COMMIT" --title "ArcCode $VERSION" --notes-file "$WORK/notes.md" "$WORK/out"/*
gh release edit "$TAG" -R "$REPO" --draft=false --latest
for _ in 1 2 3 4 5 6; do
  curl -fsSL "https://github.com/$REPO/releases/latest/download/latest.json" -o "$WORK/seen.json" \
    && cmp -s "$WORK/seen.json" "$WORK/out/latest.json" && break
  sleep 10
done
cmp "$WORK/seen.json" "$WORK/out/latest.json"
if [ -n "$EARLIER" ]; then
  mkdir -p "$EARLIER/$VERSION"
  cp -Rc "$APP" "$EARLIER/$VERSION/ArcCode.app"
  cp "$WORK/out/latest.json" "$EARLIER/$VERSION/latest.json"
fi
echo "ArcCode $VERSION is offered to everyone"
