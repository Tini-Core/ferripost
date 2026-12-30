# Sign and release a version

Ferripost is built and signed on a Mac. The certificate stays in its Keychain, GitHub has none.

## For your own Mac

With any certificate from Apple, macOS knows the next build of Ferripost again and doesn't ask for the Keychain after each one. An "Apple Development" certificate is enough. Xcode creates it under Settings > Accounts > Manage Certificates. `security find-identity -v -p codesigning` has to list it as valid. If it doesn't, the intermediate certificate from [Apple](https://www.apple.com/certificateauthority/) that is named as its issuer is missing in the Keychain.

`CODESIGN_IDENTITY` for `scripts/build-rust-mac.sh` takes the name or the SHA-1 of the certificate.

## For others

1. Set `version` in the workspace `Cargo.toml`, run `cargo check` to update `Cargo.lock`, and put a heading with the version and the date under "Unreleased" in `CHANGELOG.md`. Merge that.
2. On an up-to-date `main` without local changes, run `scripts/build-rust-mac.sh` and `scripts/package-dmg.sh`. The build needs cargo-about for the licenses: `cargo install --locked cargo-about --version 0.9.3 --features cli`.
3. Tag the commit you built and upload `target/bundle/Ferripost.dmg` under exactly this name as a [new release](https://github.com/Tini-Core/ferripost/releases/new), with the text of `build/release-notes.md`. `https://github.com/Tini-Core/ferripost/releases/latest/download/Ferripost.dmg` always leads to the newest release. Pushing a tag alone publishes nothing.

Use `CODESIGN_IDENTITY=-` for the build, unless you have a "Developer ID Application" certificate. An "Apple Development" one is only for your own Mac.

Pull requests that touch the packaging build and start the app on macOS 15 and 26, signed ad hoc. `scripts/check-download.sh` is that test, for throwaway machines only.

### Without the warning

macOS warns before the first start as long as Apple hasn't checked the app. That check has nothing to do with the App Store. It needs a "Developer ID Application" certificate from the Account Holder of a paid developer account, and an access that is stored in the Keychain:

```sh
xcrun notarytool store-credentials ferripost
```

Then build, sign and check in this order:

```sh
export CODESIGN_IDENTITY="Developer ID Application: Your Name (YOURTEAMID)"
export NOTARY_PROFILE=ferripost
scripts/build-rust-mac.sh &&
  scripts/notarize-app.sh target/bundle/Ferripost.app &&
  scripts/package-dmg.sh &&
  scripts/notarize-app.sh target/bundle/Ferripost.dmg
```

Before the first version like this, put the download back into `README.md` and `docs/INSTALL.md`, and take the steps about the warning out of `build/release-notes.md`.
