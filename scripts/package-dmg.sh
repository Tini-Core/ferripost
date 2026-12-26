#!/bin/sh
# Packs target/bundle/Ferripost.app into target/bundle/Ferripost.dmg, with a link
# to the Applications folder and a note about the first start.

set -eu

cd "$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)"

APP="target/bundle/Ferripost.app"
DMG="target/bundle/Ferripost.dmg"

codesign --verify --deep --strict "$APP"

STAGE=$(mktemp -d "${TMPDIR:-/tmp}/ferripost-dmg.XXXXXXXX")
trap 'rm -rf "$STAGE"' EXIT
ditto "$APP" "$STAGE/Ferripost.app"
ln -s /Applications "$STAGE/Applications"
# mktemp makes it private, and the disk image keeps that.
chmod 755 "$STAGE"
cp build/first-start.txt "$STAGE/First start – Erster Start.txt"

hdiutil create -volname Ferripost -srcfolder "$STAGE" -fs HFS+ -format UDZO -ov "$DMG"
hdiutil verify "$DMG"
echo "[package-dmg] $DMG"
