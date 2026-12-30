# Install Ferripost

There is no ready-made download at the moment. Version 0.1.0 was withdrawn because it lacks later security fixes. The next one will be signed and checked by Apple. **If you still use 0.1.0, please replace it** with a build of your own.

## Build it yourself

You need a Mac with an Apple chip and macOS 14 or later, the Xcode Command Line Tools with the macOS 26 SDK or newer, and [rustup](https://rustup.rs).

```sh
git clone https://github.com/Tini-Core/ferripost.git
cd ferripost
scripts/build-rust-mac.sh
```

Move `target/bundle/Ferripost.app` into the Applications folder and open it there.

## Update

Quit Ferripost, run `git pull` and `scripts/build-rust-mac.sh`, and replace the app in the Applications folder. Your mail, settings and drafts stay.

macOS may ask whether Ferripost may use its entry in the Keychain. It holds the key of your mail storage and your passwords. Enter the password of your Mac and click **Always Allow**. If you decline, Ferripost can't open your mail storage and says so. Nothing is lost, and you can start it again.

- Without a certificate from Apple, macOS takes every build for a new app. It asks each time, and dictation and notifications may ask for permission again. [Signing for your own Mac](RELEASE.md#for-your-own-mac) avoids that.
- The first update from version 0.1.0 asks for several entries one last time, because that version kept them apart.

The check for new versions in **Settings > General** (off by default) finds nothing while there is no download, and "Check now" reports an error.

## Remove

Move Ferripost to the Trash. Your data is in `~/Library/Application Support/ferripost-prod`, the entries in the Keychain are named `ferripost-prod`.
