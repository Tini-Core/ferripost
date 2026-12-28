# Install Ferripost

You need a Mac with an Apple chip and macOS 14 or later.

1. Download [Ferripost.dmg](https://github.com/Tini-Core/ferripost/releases/latest/download/Ferripost.dmg) and open it.
2. Drag Ferripost into the Applications folder and open it there.
3. macOS says that Ferripost was downloaded from the internet and that Apple found no malicious software in it. Click **Open**.

Every download is signed with a Developer ID and checked by Apple. The release page shows the SHA-256 checksum of the file. You can compare it with `shasum -a 256 ~/Downloads/Ferripost.dmg`, or [build the app yourself](../README.md#development).

If macOS says that it can't verify Ferripost, you have version 0.1.0, which wasn't signed, or a build from somewhere else. Please load the newest version.

## Update

Ferripost can look for new versions (**Settings > General**, off by default) and opens the download page. It doesn't install anything by itself.

Quit Ferripost and replace it in the Applications folder. Your mail, settings and drafts stay.

**From version 0.1.0 or a build of your own that wasn't signed:** macOS takes the signed app for a new one. It asks whether Ferripost may use its entries in the Keychain, which hold the key of your mail storage and your passwords. Version 0.1.0 kept each of them apart, so it asks several times. Enter the password of your Mac and click **Always Allow**. If you decline, Ferripost can't open your mail storage and says so. Nothing is lost, and you can start it again. Dictation and notifications may ask for permission again, too.

## Remove

Move Ferripost to the Trash. Your data is in `~/Library/Application Support/ferripost-prod`, the entries in the Keychain are named `ferripost-prod`.
