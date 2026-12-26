#!/bin/bash

# Installs a Ferripost.dmg the way a user would and starts it once.
#
#   CI=true scripts/check-download.sh path/to/Ferripost.dmg [folder for the evidence]
#
# Only for throwaway machines: it replaces /Applications/Ferripost.app and
# creates the profile and Keychain entries of the release build.

set -euo pipefail

fail() {
  echo "Error: $*" >&2
  exit 1
}

[[ "${CI:-}" == true ]] || fail "This starts the real app with the real profile. Run it on a CI machine."
[[ $# -ge 1 && -f "$1" ]] || fail "Usage: $0 path/to/Ferripost.dmg [folder for the evidence]"

DMG="$1"
EVIDENCE="${2:-$(mktemp -d)}"
APP=/Applications/Ferripost.app
HELPER="$APP/Contents/Resources/ferripost-fm"
DATABASE="$HOME/Library/Application Support/ferripost-prod/ferripost.sqlite"
OLDEST_MACOS=14.0
mkdir -p "$EVIDENCE"

echo "== Install"
MOUNT="$(mktemp -d)"
hdiutil attach "$DMG" -nobrowse -readonly -mountpoint "$MOUNT"
ls -la "$MOUNT"
[[ -L "$MOUNT/Applications" ]] || fail "The link to the Applications folder is missing."
rm -rf "$APP"
ditto "$MOUNT/Ferripost.app" "$APP"
hdiutil detach "$MOUNT"

echo "== Signature"
codesign --verify --deep --strict --verbose=2 "$APP"
codesign --verify --strict "$HELPER"
codesign --display --entitlements - "$APP"

echo "== Contents"
[[ -s "$APP/Contents/Resources/licenses/Rust libraries.txt" ]] || fail "The licenses of the libraries are missing."
for binary in "$APP/Contents/MacOS/Ferripost" "$HELPER"; do
  oldest="$(vtool -show-build "$binary" | awk '$1 == "minos" { print $2 }')"
  [[ "$oldest" == "$OLDEST_MACOS" ]] || fail "$binary needs macOS $oldest."
  # Anything outside the system would be missing on another Mac.
  foreign="$(otool -L "$binary" | tail -n +2 | awk '{ print $1 }' | grep -Ev '^(/usr/lib|/System/Library)/' || true)"
  [[ -z "$foreign" ]] || fail "$binary needs $foreign."
done

echo "== Helper"
"$HELPER" check | tee "$EVIDENCE/helper.json"
grep -q '"ok":true' "$EVIDENCE/helper.json" || fail "The helper gives no answer."

echo "== Start"
open "$APP"
for _ in $(seq 60); do
  [[ -s "$DATABASE" ]] && break
  sleep 1
done
sleep 10
screencapture -x "$EVIDENCE/started.png" || echo "No screenshot on this machine."
cp "$HOME/Library/Logs/DiagnosticReports/"*erripost* "$EVIDENCE/" 2>/dev/null || true
[[ -s "$DATABASE" ]] || fail "The app created no storage within a minute."
pgrep -x Ferripost >/dev/null || fail "The app closed again."
echo "Ferripost runs on macOS $(sw_vers -productVersion)."

echo "== TEMPORARY: what an update sees"
pkill -x Ferripost; sleep 3
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion 0.1.1" "$APP/Contents/Info.plist"
python3 scripts/sign-app.py "$APP" --identity -
open "$APP"; sleep 20
screencapture -x "$EVIDENCE/updated.png" || true
pkill -x Ferripost || true; sleep 2
echo "== TEMPORARY: what a downloaded app sees"
xattr -w com.apple.quarantine "0081;$(printf %x "$(date +%s)");Safari;" "$APP"
spctl --assess --type execute --verbose=4 "$APP" || true
(open "$APP" || true) & sleep 20
screencapture -x "$EVIDENCE/quarantined.png" || true
for shot in started updated quarantined; do
  sips -Z 1000 -s format jpeg -s formatOptions 55 "$EVIDENCE/$shot.png" --out "/tmp/$shot.jpg" >/dev/null || continue
  echo "SHOT $shot"; base64 -i "/tmp/$shot.jpg" | fold -w 1000; echo "SHOTEND"
done
