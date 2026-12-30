#!/bin/sh
# Builds the native Rust Ferripost.app bundle at target/bundle/Ferripost.app.
#
#   scripts/build-rust-mac.sh
#
# Steps:
#   1. cargo build --locked --release -p ferripost-app (the GPUI app, workspace root).
#   2. The helper for speech and Apple Foundation Models (native/fm-helper ->
#      ferripost-fm), best effort and only with a macOS 26 SDK or newer.
#      Without it the app reports the missing helper cleanly in the settings.
#   3. Package target/bundle/Ferripost.app with an Info.plist (speech and
#      microphone usage descriptions, LSFileQuarantineEnabled), the app icon and
#      the licenses of the libraries (needs cargo-about, left out without it).
#   4. Sign it: with the certificate in CODESIGN_IDENTITY, else with the first
#      "Developer ID Application" or "Apple Development" one in the Keychain,
#      otherwise ad hoc. Notarization follows scripts/notarize-app.sh, the disk
#      image scripts/package-dmg.sh.

set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$ROOT"

APP="target/bundle/Ferripost.app"
BUNDLE_ID="dev.ferripost.app"
VERSION=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)

# The oldest macOS the app starts on. The C libraries and the helper would
# otherwise be built for the macOS of this machine.
export MACOSX_DEPLOYMENT_TARGET=14.0

# The licenses come first, so that a missing one shows before the long build.
RUST_LICENSES=""
if command -v cargo-about >/dev/null; then
  mkdir -p target/bundle
  RUST_LICENSES="target/bundle/rust-licenses.txt"
  # cargo-about looks at the crates of every platform, a build only fetches its own.
  cargo fetch --locked
  cargo about generate --locked --offline --fail -c build/licenses/about.toml \
    -m crates/ferripost-app/Cargo.toml build/licenses/about.hbs -o "$RUST_LICENSES"
else
  echo "[build-rust-mac] cargo-about is missing: this bundle lacks the licenses of the Rust libraries, don't pass it on"
fi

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
  if swiftc -parse-as-library -O -target "arm64-apple-macos$MACOSX_DEPLOYMENT_TARGET" \
    native/fm-helper/main.swift native/fm-helper/speech.swift \
    -Xlinker -sectcreate -Xlinker __TEXT \
    -Xlinker __info_plist -Xlinker native/fm-helper/Info.plist \
    -o native/fm-helper/bin/ferripost-fm; then
    BUILT_HELPER=true
    echo "[build-rust-mac] ferripost-fm sidecar built"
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

LICENSES="$APP/Contents/Resources/licenses"
mkdir -p "$LICENSES"
cp LICENSE "$LICENSES/Ferripost.txt"
cp build/licenses/native.txt "$LICENSES/Native libraries.txt"
cp resources/fonts/LICENSE-*.txt "$LICENSES/"
[ -z "$RUST_LICENSES" ] || mv "$RUST_LICENSES" "$LICENSES/Rust libraries.txt"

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
  <string>$VERSION</string>
  <key>CFBundleVersion</key>
  <string>$VERSION</string>
  <key>LSMinimumSystemVersion</key>
  <string>$MACOSX_DEPLOYMENT_TARGET</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSpeechRecognitionUsageDescription</key>
  <string>Ferripost uses speech recognition to turn dictated notes and emails into text. Audio never leaves the device unless a cloud model is explicitly enabled.</string>
  <key>NSMicrophoneUsageDescription</key>
  <string>Ferripost uses the microphone for dictation (Dictate, ⌘D).</string>
  <key>CFBundleURLTypes</key>
  <array>
    <dict>
      <key>CFBundleURLName</key>
      <string>Email address</string>
      <key>CFBundleTypeRole</key>
      <string>Editor</string>
      <key>CFBundleURLSchemes</key>
      <array>
        <string>mailto</string>
      </array>
    </dict>
  </array>
  <key>LSFileQuarantineEnabled</key>
  <true/>
</dict>
</plist>
PLIST

echo "[build-rust-mac] bundled $APP"

# --- 4. Code signing ---------------------------------------------------------
# An app with no signature at all is called "damaged" once it was downloaded,
# and macOS offers no way to open it.
#
# macOS knows a build with a certificate again. Every build without one is a new
# app to it, and it asks for the password of the Mac before it opens the Keychain.
if [ -z "${CODESIGN_IDENTITY:-}" ]; then
  CERTIFICATES=$(security find-identity -v -p codesigning)
  for KIND in "Developer ID Application" "Apple Development"; do
    # The SHA-1 and not the name, which can contain an email address.
    CODESIGN_IDENTITY=$(printf '%s\n' "$CERTIFICATES" |
      sed -n "s/^ *[0-9]*) \([0-9A-F]\{40\}\) \"$KIND: .*/\1/p" | head -n 1)
    [ -z "$CODESIGN_IDENTITY" ] || break
  done
fi
if [ -z "$CODESIGN_IDENTITY" ]; then
  echo "[build-rust-mac] no certificate from Apple: macOS will ask for the Keychain again after this build"
fi
python3 scripts/sign-app.py "$APP" --identity "${CODESIGN_IDENTITY:--}"
