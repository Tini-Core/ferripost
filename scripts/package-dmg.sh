#!/bin/sh
# Packs target/bundle/Ferripost.app into target/bundle/Ferripost.dmg, with a link
# to the Applications folder. If the app has a Developer ID signature, the disk
# image gets one from the same certificate. Otherwise a note about the first
# start goes in, because macOS warns then.

set -eu

cd "$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)"

APP="target/bundle/Ferripost.app"
DMG="target/bundle/Ferripost.dmg"

codesign --verify --deep --strict "$APP"
IDENTITY=$(codesign --display --verbose=2 "$APP" 2>&1 | sed -n 's/^Authority=\(Developer ID Application: .*\)$/\1/p')

STAGE=$(mktemp -d "${TMPDIR:-/tmp}/ferripost-dmg.XXXXXXXX")
trap 'rm -rf "$STAGE"' EXIT
ditto "$APP" "$STAGE/Ferripost.app"
ln -s /Applications "$STAGE/Applications"
# mktemp makes it private, and the disk image keeps that.
chmod 755 "$STAGE"
[ -n "$IDENTITY" ] || cp build/first-start.txt "$STAGE/First start – Erster Start.txt"

hdiutil create -volname Ferripost -srcfolder "$STAGE" -fs HFS+ -format UDZO -ov "$DMG"
hdiutil verify "$DMG"

if [ -n "$IDENTITY" ]; then
  codesign --sign "${CODESIGN_IDENTITY:-$IDENTITY}" --timestamp "$DMG"
fi
echo "[package-dmg] $DMG"
