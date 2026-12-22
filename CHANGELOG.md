# Changelog

## Unreleased

### Added

- Native macOS inbox, reader and composer with IMAP and SMTP, keyboard navigation, five themes, and English and German interfaces.
- CalDAV calendars, invitation handling, contact suggestions, tasks and follow-up tracking.
- Ferris, a pixel-art assistant for search, triage and drafting. Ollama is the default local provider. On-device dictation uses the optional Swift helper.
- SQLCipher storage, Keychain integration, app lock, OpenPGP and S/MIME support.
- Ferripost app icon and a synthetic inbox preview. The app checks for releases at Tini-Core/ferripost.
- Background sorting: new mail gets a category, a summary, tasks and event suggestions from the local model. Without a local server, Apple's on-device model takes over.
- Search by meaning in the palette and in Ferris. The model runs on this device and is downloaded once, about 300 MB, unless "Local only" is on.
- Replies, new mail and follow-ups drafted by Ferris in a writing style learned on the device. Signature editor and spell check in English and German.
- Reliable sending with undo and a copy in the Sent folder. Files and pictures can be dropped or pasted into a mail.
- Answers to invitations, proposals for another time, and invitations, updates and cancellations to guests, with their free and busy times.
- Address book sync from CardDAV servers with suggestions by name. Calendar and address book servers are found from the mail address.
- Spam and phishing warnings by local rules, real SPF, DKIM and DMARC details, and a warning before suspicious links open.
- Notifications for important mail with hidden content, event reminders and a Dock badge.
- An error log on the device behind "Report a problem", an overview of all network connections and a database measurement.

- Drafts keep everything: recipients, subject, formatting, files and the encryption choice. Several new emails can be open as drafts at once, and a discarded draft can be brought back.
- Ferripost asks before it sends a mail without text or subject, a mail that mentions a missing attachment, or a mail with an unused note to Ferris. A half-typed address stops the send.
- A mail that was still waiting when Ferripost closed or the Mac slept shows its countdown again before it goes out. If it is unclear whether a mail arrived, it is never sent again on its own: you decide in the Sent list.
- A safety copy of the encrypted storage every day, without what the mail server has anyway. A damaged storage is repaired from it at the next start, and the damaged file is kept. If Ferripost can't start, a window says why.

### Changed

- Every saved change is on the disk before Ferripost reports it as saved, also after a power cut (`synchronous=FULL` with `fullfsync`).
- The windows, dialogs, settings and welcome steps follow Noctua in layout, wording and keyboard shortcuts, in all five themes.
- AI servers without encryption are only allowed on this device. The check for updates is off until you turn it on.
- Building downloads ONNX Runtime with a hash check. Set `ORT_LIB_PATH` to use your own copy.
