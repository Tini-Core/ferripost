#!/bin/sh
# Builds the native Rust Ferripost.app bundle at target/bundle/Ferripost.app.
#
#   scripts/build-rust-mac.sh [--sign]
#
# Steps:
#   1. cargo build --locked --release -p ferripost-app (the GPUI app, workspace root).
#   2. The Apple Foundation Models sidecar (native/fm-helper -> ferripost-fm),
#      best effort and only with a macOS 26 SDK. Without it the app reports the
#      missing helper cleanly in the settings.
#   3. Package target/bundle/Ferripost.app with an Info.plist (speech and
#      microphone usage descriptions, LSFileQuarantineEnabled) and the app icon.
#   4. Code signing is documented below and runs with --sign (or when
#      CODESIGN_IDENTITY is set); notarization follows scripts/notarize-app.sh.

set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$ROOT"

APP="target/bundle/Ferripost.app"
BUNDLE_ID="dev.ferripost.app"

echo "[build-rust-mac] cargo build --locked --release -p ferripost-app"
cargo build --locked --release -p ferripost-app

# --- 2. Foundation Models sidecar (best effort, macOS 26 SDK only) ----------
BUILT_HELPER=false
SDK_VERSION=$(xcrun --show-sdk-version 2>/dev/null || echo 0)
SDK_MAJOR=${SDK_VERSION%%.*}
if [ -f native/fm-helper/main.swift ] && [ "$SDK_MAJOR" -ge 26 ] 2>/dev/null; then
  mkdir -p native/fm-helper/bin
  # The Info.plist is embedded into the binary: TCC reads the speech usage
  # text from it even when the helper runs as a child process of the app.
  build_helper() {
    swiftc -parse-as-library -O "$@" \
    native/fm-helper/main.swift native/fm-helper/speech.swift \
    -Xlinker -sectcreate -Xlinker __TEXT \
    -Xlinker __info_plist -Xlinker native/fm-helper/Info.plist \
    -o native/fm-helper/bin/ferripost-fm
  }
  if build_helper; then
    BUILT_HELPER=true
    echo "[build-rust-mac] ferripost-fm sidecar built"
  elif build_helper -D SPEECH_ONLY; then
    BUILT_HELPER=true
    echo "[build-rust-mac] built speech helper without Foundation Models"
  else
    echo "[build-rust-mac] ferripost-fm sidecar skipped (swiftc failed)"
  fi
else
  echo "[build-rust-mac] macOS SDK $SDK_VERSION < 26 — ferripost-fm sidecar skipped"
fi

# --- 3. Bundle ---------------------------------------------------------------
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp crates/target/release/ferripost-app "$APP/Contents/MacOS/Ferripost"
if [ "$BUILT_HELPER" = true ]; then
  cp native/fm-helper/bin/ferripost-fm "$APP/Contents/Resources/ferripost-fm"
fi
cp build/icon.icns "$APP/Contents/Resources/icon.icns"
cp -R resources/dictionaries "$APP/Contents/Resources/dictionaries"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key>
  <string>Ferripost</string>
  <key>CFBundleDisplayName</key>
  <string>Ferripost</string>
  <key>CFBundleIdentifier</key>
  <string>$BUNDLE_ID</string>
  <key>CFBundleExecutable</key>
  <string>Ferripost</string>
  <key>CFBundleIconFile</key>
  <string>icon</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>0.1.0</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSMinimumSystemVersion</key>
  <string>14.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSpeechRecognitionUsageDescription</key>
  <string>Ferripost uses speech recognition to turn dictated notes and emails into text. Audio never leaves the device unless a cloud model is explicitly enabled.</string>
  <key>NSMicrophoneUsageDescription</key>
  <string>Ferripost uses the microphone for dictation (Dictate, ⌘D).</string>
  <key>LSFileQuarantineEnabled</key>
  <true/>
</dict>
</plist>
PLIST

echo "[build-rust-mac] bundled $APP"

# --- 4. Code signing ---------------------------------------------------------
# Manual signing with a Developer ID certificate (hardened runtime with
# entitlements from build/entitlements.mac.plist):
#
#   codesign --deep --force --options runtime --timestamp \
#     --entitlements build/entitlements.mac.plist \
#     --sign "Developer ID Application: <Name> (<TEAM_ID>)" "$APP"
#
# Notarization then follows scripts/notarize-app.sh (xcrun notarytool).
# --sign (or CODESIGN_IDENTITY) performs the signing step above:
if [ "${1:-}" = "--sign" ] || [ -n "${CODESIGN_IDENTITY:-}" ]; then
  IDENTITY=${CODESIGN_IDENTITY:?"set CODESIGN_IDENTITY to the Developer ID certificate name"}
  codesign --deep --force --options runtime --timestamp \
    --entitlements build/entitlements.mac.plist \
    --sign "$IDENTITY" "$APP"
  echo "[build-rust-mac] signed $APP as $IDENTITY"
else
  echo "[build-rust-mac] unsigned (pass --sign or set CODESIGN_IDENTITY to sign)"
fi
