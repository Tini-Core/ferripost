# Release a version

Versions are built, signed and published from a Mac. The certificate and the access to Apple's check stay in its Keychain, GitHub has neither.

## Once: certificate and access

You need the [Apple Developer Program](https://developer.apple.com/programs/) and the role Account Holder.

1. In Keychain Access, choose Certificate Assistant > Request a Certificate from a Certificate Authority and save the request to disk.
2. Create a "Developer ID Application" certificate from it on [Apple's page](https://developer.apple.com/account/resources/certificates/add), with the intermediary "G2 Sub-CA". Open the downloaded file to install it. `security find-identity -v -p codesigning` then lists it. The name in it is visible in the signed app.
3. Create an app-specific password at [account.apple.com](https://account.apple.com) and store the access for Apple's check. The command asks for the password, and the Team ID is in the [membership details](https://developer.apple.com/account):

   ```sh
   xcrun notarytool store-credentials ferripost --apple-id "you@example.com" --team-id "YOURTEAMID"
   ```

4. `cargo install --locked cargo-about --version 0.9.3 --features cli` collects the licenses that belong into the app.

The certificate lasts one year. Versions that are already published keep working, because their signature has a time stamp from Apple. Keep using a certificate of the same Apple team: macOS ties the Keychain entries and permissions of the users to it.

## Each version

1. Set `version` in the workspace `Cargo.toml`, run `cargo check` to update `Cargo.lock`, and put a heading with the version and the date under "Unreleased" in `CHANGELOG.md`. Merge that.
2. On an up-to-date `main` without local changes, build, sign and let Apple check the app and the disk image. Both get Apple's ticket, so the first start works without the internet:

   ```sh
   export CODESIGN_IDENTITY="Developer ID Application: Your Name (YOURTEAMID)"
   export NOTARY_PROFILE=ferripost
   scripts/build-rust-mac.sh &&
     scripts/notarize-app.sh target/bundle/Ferripost.app &&
     scripts/package-dmg.sh &&
     scripts/notarize-app.sh target/bundle/Ferripost.dmg
   ```

   Apple's check mostly takes minutes, but can take hours for a new account. `NOTARY_TIMEOUT=2h` waits longer than the usual 45 minutes.
3. Install the app from `target/bundle/Ferripost.dmg` and try it.
4. Tag the commit you built and upload `target/bundle/Ferripost.dmg` under exactly this name as a [new release](https://github.com/Tini-Core/ferripost/releases/new), with the text of `build/release-notes.md`. The download link in the README always leads to the newest release.

Pushing a tag alone publishes nothing. Pull requests that touch the packaging build and start the app on macOS 15 and 26, signed ad hoc. `scripts/check-download.sh` is that test, for throwaway machines only.
