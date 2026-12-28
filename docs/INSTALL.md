# Install Ferripost

You need a Mac with an Apple chip and macOS 14 or later.

1. Download [Ferripost.dmg](https://github.com/Tini-Core/ferripost/releases/latest/download/Ferripost.dmg) and open it.
2. Drag Ferripost into the Applications folder and open it there.
3. macOS says that Apple could not verify Ferripost. Click **Done**, not "Move to Trash".
4. Open **System Settings > Privacy & Security** and scroll down to **Security**. Click **Open Anyway** next to Ferripost and confirm with your password. The button is there for about an hour after step 3.

On macOS 14 you can also Control-click the app and choose **Open** instead of steps 3 and 4.

## Why macOS warns

Apple only vouches for apps whose developer pays for its yearly program and sends every version to Apple for a check. Ferripost doesn't take part. The app is signed without a certificate, so macOS can tell when a file in it was changed, but not who made it.

The release page shows the SHA-256 checksum of the file. You can compare it with `shasum -a 256 ~/Downloads/Ferripost.dmg`, or [build the app yourself](../README.md#development).

If macOS calls the app "damaged" instead, the download is incomplete or was changed. Delete it and load it again.

## Update

Ferripost can look for new versions (**Settings > General**, off by default) and opens the download page. It doesn't install anything by itself.

Quit Ferripost and replace it in the Applications folder. Your mail, settings and drafts stay. Without a certificate, macOS takes every version for a new app:

- The warning appears once more, see steps 3 and 4.
- macOS asks whether Ferripost may use its entry in the Keychain. It holds the key of your mail storage and your passwords. The first update from version 0.1.0 or 0.1.1 asks for several entries one last time, because those versions kept them apart. Enter the password of your Mac and click **Always Allow**. If you decline, Ferripost can't open your mail storage and says so. Nothing is lost, and you can start it again.
- Dictation and notifications may ask for permission again.

## Remove

Move Ferripost to the Trash. Your data is in `~/Library/Application Support/ferripost-prod`, the entries in the Keychain are named `ferripost-prod`.
