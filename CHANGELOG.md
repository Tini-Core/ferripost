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
- "Scan for tasks" in the task list and the palette reads the mail of the last 12 months on request, with progress and a stop button. What Ferris finds is listed as a suggestion until you add or dismiss it.
- Search operators: `from:`, `to:`, `subject:`, `has:attachment`, `after:`, `before:`, "exact words" and `-without`, also in German (`von:`, `an:`, `betreff:`, `hat:anhang`, `nach:`, `vor:`).

### Changed

- Search stays fast in very large mailboxes. Whole words come first, then parts of words and similar meanings. Word results show at once, and a search stops when you type on. The first start after the update rebuilds the search index once, which can take minutes with very many mails.
- Background AI waits for a pause in your typing, rests between mails while you use the Mac, and slows down on battery or when the Mac is hot.
- The windows, dialogs, settings and welcome steps follow Noctua in layout, wording and keyboard shortcuts, in all five themes.
- AI servers without encryption are only allowed on this device. The check for updates is off until you turn it on.
- Building downloads ONNX Runtime with a hash check. Set `ORT_LIB_PATH` to use your own copy.
