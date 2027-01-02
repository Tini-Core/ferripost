# Changelog

## Unreleased

### Added

- Calendars and contacts of Google and Microsoft 365: Settings, Calendar, "Add calendar", "Sign in with Google" or "Sign in with Microsoft". Events, invitations and answers go both ways, the editor shows when colleagues are busy, and your contacts and the people of your company are suggested as recipients. The sign-in is one of its own beside the one for email. Nextcloud and other CalDAV servers work as before.
- "Sign in with Google" and "Sign in with Microsoft" are prepared to work for private accounts in every copy of Ferripost, without an organization build. They start to work once Ferripost itself is registered with the two; until then, Ferripost says so and how to add Gmail with an app password. An organization can still use its own registration, see `docs/ORG-CONFIG.md`.
- "About Ferripost" in the menu of the app shows the version, a link to the source code and the license. The menu item was there before, but gray.
- Text templates for answers you write often: press `⌘⇧T` while writing (in the inbox it opens a reply), type a few letters of the name and press Enter. First name, last name and today's date are filled in, and any other text in curly brackets, such as `{amount}`, stays marked until you fill it in. `Tab` goes to the next one. If something is still open when you send, Ferripost asks first and leads you there. A name that is not certain, or a mail to several people, leaves the gap for you. Create templates under Settings, Email, or from the email you are writing.
- Out-of-office replies: Settings, Accounts, "Out-of-office reply". Choose the first and last day and write a text, and the mail server answers for you, even when your Mac is off. Everyone gets the reply at most once a week, newsletters, mailing lists and spam get none, and it ends on its own after the last day. Rules that you already have on the server keep running and are never changed. This works with servers that offer ManageSieve, such as mailcow. For Gmail, Microsoft and Proton, a link shows how to set it on their website.
- An account can write from more than one address, such as info@ or sales@: Settings, Accounts, "Sender addresses". A reply comes from the address the email was sent to, and the "From" line shows and changes it. If an address was removed in the meantime, Ferripost asks before an email goes out from another one. Each address can have a name that recipients see, also the one of the account itself.
- Mailboxes that others share with you open with your own sign-in: Settings, Accounts, "Shared mailboxes". Ferripost finds them on the mail server, and with Microsoft their address is enough. Each has its own inbox and folders in the sidebar, and copies of sent emails go to its Sent folder.
- Ferripost asks before an email goes to somebody it is probably not meant for: a new address that looks almost like one you know, somebody from outside among colleagues or among people of one customer, or an outsider who joins a conversation that stayed within your company. One click corrects the address or takes the person out. Whoever was on an email with these people before is no surprise, so the question stays rare.
- Ferris summarizes a whole conversation: what was decided, what is still open and what is expected of you, with a deadline if an email names one. Click "Summarize" below the subject or press `⇧S`. Every point links to its email, and the summary says which emails were not read. It uses your writing model, which is a local one unless you chose another. Before, `⇧S` only showed the one-line gist of the newest email.
- A click on an attachment shows it right away in the preview of macOS: PDF files, pictures, Word, Excel, PowerPoint, Pages, Numbers, Keynote and text files and more. "Save" is still next to it. Files that could run something or tell the sender that they were opened, such as web pages, are not shown but only saved, as before.
- Emails can be moved into any folder of their account, one or several at once: with `O`, the folder button above an email, the bar of a selection or the command palette. Type a few letters of the folder, the ones used last are on top, and one undo brings all of them back.
- Your own folders are now read as well, once you show the folders in the sidebar or move an email into one. Their emails can be opened and found by the search. Until now these folders stayed empty.
- Ferripost keeps running when its window is closed, with the red button or the new `⌘W`: mail still arrives, notifications and reminders come, and planned emails go out on time. A click on the icon in the Dock, on a notification or on a menu item such as "New Message" opens the window again as it was, with the email you were writing. `⌘Q` quits.
- Ferripost can be the default mail app of the Mac: Settings, General, "Email links". A click on an email address on a website or in another app then opens a new email here with its recipients, subject and text, also when Ferripost is closed or locked. Nothing is sent until you send it, and an email you were writing is set aside as a draft.
- A click on an email address in an email starts a new email in Ferripost, from the account that got it. In emails without formatting, addresses are now links too.

### Fixed

- Private Microsoft accounts (Outlook.com, Hotmail, Live) sent their email through the server for companies. They now use their own. If such a mailbox stays closed after the sign-in, Ferripost explains how to turn on IMAP, which Outlook.com keeps off at first.
- When an account could not be connected during the setup, the reason was gone after a few seconds. It now stays in the form.
- Repeating events that name their weekdays, such as "every Monday, Wednesday and Friday" or "the last Sunday of the month", were shown a day too early, and those on Mondays were missing. The dates of all series are worked out again once after the update. If you moved or deleted a single date of such a series in Ferripost, please check that one.
- A series that nobody changes no longer ends in the calendar after about 18 months.
- Encrypted emails in the newer format of GnuPG 2.4, which it uses by default for keys it created, can be opened. Emails that stayed closed because of it are read again once after the update.
- OpenPGP keys that name only an email address and no person, as GnuPG creates them on request, can be imported for a contact, and their signatures are recognized.
- When Ferripost locked itself, after a while without use or with the Mac, it asked for the fingerprint right away, over whatever was on the screen. It now stays quietly locked until you click "Unlock with Touch ID" or press `⌘T`. It still asks on its own when you start it or open its window again.
- After a fingerprint prompt that nobody answered for a minute, the button "Unlock with Touch ID" was gone until the next start of Ferripost. It now stays.
- The buttons for text size and links in the formatting bar no longer cover each other.
- A question before sending, such as the one about a forgotten attachment, could be below the visible part of a long email. It now scrolls into view, and long ones are no longer cut off.
- Ferris or a dictation could go on writing in the next email when another one was opened in the compose view.
- A click on `mailto:` followed by an address in an email without formatting warned of a wrong target.
- An event that reached the calendar server although its answer got lost no longer stands in the calendar twice.
- Very rarely, an email that was waiting for its undo time to end could be mixed up with one that arrived in the meantime, and the new one was archived or deleted instead. An internal number is now never used twice.
- Archiving a new answer no longer takes older emails of the conversation out of the folders they were filed in.
- Folder names with umlauts and other special letters are readable, and the sidebar remembers whether it shows the folders.
- The window froze for a moment when thousands of emails were deleted, archived or reported as junk at once. They are now stored in the background, and quitting right after it still finishes the job.
- Minimize, Zoom and Enter Full Screen in the Window menu did nothing.
- macOS asked for the password of the Mac once for every password and key that Ferripost keeps in the Keychain, after every update and in between if "Always Allow" wasn't chosen. They are now in one entry that is read once per start, so macOS asks once after an update. Existing entries move over the first time they are read, and macOS asks for each of them one last time.
- The OpenPGP library is updated. With an imported RSA key, the time a decryption takes could reveal something about the private key.

## 0.1.1 (2026-12-27)

### Added

- A signature of your own: paste it from another mail program with its look, load an HTML file, or type text or HTML. Images are made small enough, and scripts and tracking pixels are taken out. The builder keeps what it has, and one click turns its result into HTML to continue with.
- The signature builder has four designs, a color of your choice, two fonts, mobile number, email address and lines in your own words. Email address and website are links.

### Changed

- The preview of a signature is the first thing in the builder and white in every theme, as recipients see it.
- An email sent without a connection waits under Sent until the mail server can be reached, and then goes out on its own. Until then it can be edited. Before, it came back as a draft after about seven minutes.
- An invitation is only cancelled with one click if the mail server confirmed the sender. Otherwise Ferripost warns and offers "Remove anyway".
- Another time proposed by a guest can only be accepted if the mail server confirmed the sender. A proposal without that is shown with a note.

### Security

- Links: the warning also covers names with foreign or look-alike letters, addresses on shared hosts such as github.io, `mailto:` links that write to someone else, and links whose text can't be found.
- Tracking pixels are found in every unit, through style sheets, inside hidden elements and behind the text.
- "Local only" also stops the search for OpenPGP keys on the internet, and nothing is encrypted with a key that its owner has revoked.
- A sender counts as confirmed only by the mail server that signed most of the recent mail of different senders and days, so a flood of forged mail can't take its place.
- Names and subjects written by others can no longer give instructions to Ferris.
- The one-click request to leave a newsletter never goes to an address in your own network.
- Answers of AI, sign-in and SMTP servers are read up to a limit. A forged calendar server or event can no longer lead Ferripost to another host, add lines to a calendar entry or crash the calendar.
- The error log also hides addresses, names and servers with international letters.

### Fixed

- Building the app from source works with the Command Line Tools alone and includes sorting with Apple's on-device model. The right Rust version is chosen by itself, so an older one no longer stops the build on macOS 27.
- A built signature without an image went out as plain lines, although the preview showed it with its look.

## 0.1.0 (2026-12-27)

### Added

- A ready-made download for Macs with an Apple chip, see the [installation guide](docs/INSTALL.md).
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
- An error log on the device behind "Report a problem" and an overview of all network connections.
- Performance diagnostics in the expert settings: live processor, memory and database load, performance budgets for the start and for clicks, the slowest operations, a benchmark with your own mailbox and a ZIP export. Only names of operations and numbers are recorded, and nothing leaves the device unless you share the file.
- "Scan for tasks" in the task list and the palette reads the mail of the last 12 months on request, with progress and a stop button. What Ferris finds is listed as a suggestion until you add or dismiss it.
- Newsletters can be left from the open mail with "Unsubscribe". Ferripost asks first and names the host or address that hears of it, then sends one request, or a mail that can be taken back, or opens the sender's website. The old issues in the inbox can be archived at the same time. With "Local only" on, no request goes to a website.
- Search operators: `from:`, `to:`, `subject:`, `has:attachment`, `after:`, `before:`, "exact words" and `-without`, also in German (`von:`, `an:`, `betreff:`, `hat:anhang`, `nach:`, `vor:`).
- Search finds the text inside attachments: PDF, Word, Excel, PowerPoint and OpenDocument files, electronic invoices and plain text. The result names the file and shows the passage. Files are read on this Mac while it has time, each in a locked-down process of its own. On scanned pages of a PDF, the text recognition built into macOS reads the text, also on this Mac. Files with a password can't be read.

- Drafts keep everything: recipients, subject, formatting, files and the encryption choice. Several new emails can be open as drafts at once, and a discarded draft can be brought back.
- Ferripost asks before it sends a mail without text or subject, a mail that mentions a missing attachment, or a mail with an unused note to Ferris. A half-typed address stops the send.
- "Send later": the clock beside Send, or ⌘⇧↵, asks for a day and a time. Scheduled mails are listed first under Sent, where you can edit them, change the time or send them now. Ferripost has to be running at that time. Otherwise the mail goes out when it is opened again, after a countdown that you can stop.
- A mail that was still waiting when Ferripost closed or the Mac slept shows its countdown again before it goes out. If it is unclear whether a mail arrived, it is never sent again on its own: you decide in the Sent list.
- A safety copy of the encrypted storage every day, without what the mail server has anyway. A damaged storage is repaired from it at the next start, and the damaged file is kept. If Ferripost can't start, a window says why.
- Ferripost says what went wrong and what it means for you: when the disk is full, when a mail server rejects the sign-in or can't be reached, and when Ferripost closed unexpectedly. The error log for "Report a problem" names the cause.
- One broken mail or one failing account no longer stops the others from arriving, and it can't close Ferripost.
- Tasks sync with the calendar chosen in the settings, in both directions. A task that was changed here and on the server is kept in both versions.
- The signature editor shows all blocks at a glance, their arrangement, the frame, distance and background of the image, and a preview as the recipients see it. An image can be dropped on it.
- The onboarding takes several accounts from the same provider, and Google and Microsoft always let you choose which account to sign in with.
- The IMAP and SMTP servers of a new account are found from the mail address: from the provider's own settings file (mailcow and others publish one), the DNS, Thunderbird's directory, or the usual server names. You see the servers before the password goes there. The directory only learns the domain and is not asked while "Local only" is on.
- A mail account can fill in the form for a calendar account, with its password if you want. The test says which server was found and which calendars it has.
- A speech model on this Mac can write down dictations instead of Apple's recognition, which stays the default. It is downloaded once, about 670 MB, and hears by itself which of 25 European languages is spoken.
- When macOS can't recognize a language on the Mac, dictation says so and what helps.
- Dictation can be written down by the provider chosen in the settings. Until now Apple's recognition was used whatever was chosen.
- Models can be tested in the settings before Ferris uses them, with the exact answer when something is wrong. Any OpenRouter model can be chosen by its name, and OpenRouter's catalog is offered as a short list. A provider can be edited, tested and saved in one place.
- Before you send an encrypted mail, Ferripost points out a recipient whose key has changed.
- Snooze a mail, or several at once, with `b`, the clock button or the palette, until this evening, tomorrow, Monday or any other time. It leaves the inbox and comes back to the top with a notification, or earlier when somebody replies. "Snoozed" above the list shows what waits, where you can change the time or bring a mail back at once. This works inside Ferripost only: on the server and in other mail programs the mail stays in the inbox.
- After a dictation, "Restore original" brings the mail from before back. While Ferris writes you can see whose style it uses.
- Several emails can be selected at once: with the box at the left edge of a row, ⌘ or ⇧ and a click, or `m`, `⇧J` and `⇧K`. "All from this sender" adds everything from the same sender in the mailbox, but no thread in which somebody else wrote. The selection is archived, deleted, reported as junk, marked or flagged in one go, and one undo takes all of it back within 10 seconds.
- Reporting junk and "Not junk" can be undone like archiving. Holding down `e` archives only once.

### Changed

- Search stays fast in very large mailboxes. Whole words come first, then parts of words and similar meanings. Word results show at once, and a search stops when you type on. The first start after the update rebuilds the search index once, which can take minutes with very many mails.
- Search by meaning finds the best mails more reliably in mailboxes with more than 1,000 mails. It needs about 400 bytes of memory for each mail.
- Decision models such as `d3`, which only score given options, are no longer chosen for sorting, summaries or drafts. Where that has happened, Ferripost picks another installed model by itself.
- Large local models get up to five minutes to load and write a text. Models that always think, such as Muse Glimmer, are asked to think briefly.
- Ferris no longer ends a text with a placeholder such as "[Your name]" when the account has no name.
- Background AI waits for a pause in your typing, rests between mails while you use the Mac, and slows down on battery or when the Mac is hot.
- Every saved change is on the disk before Ferripost reports it as saved, also after a power cut (`synchronous=FULL` with `fullfsync`).
- The windows, dialogs, settings and welcome steps follow Noctua in layout, wording and keyboard shortcuts, in all five themes.
- Mails look the way their sender designed them: style sheets, background colors and images, and layouts for narrow windows are kept, a mail that is too wide shrinks to fit, and nothing in a mail can load before you allow images.
- Mails that were cut off or empty are shown in full: mails inside a form, long exchanges, mails in several parts, forwarded mails without own words, and letters whose charset is missing or wrong.
- Images inside a mail appear also when they are large, or when the sender's program names them carelessly. Images with an old `http:` address load encrypted once you allow them.
- Plain text mails are shown as text again, with links and a folded quote.
- Old HTML tags that show raw text (`<xmp>`, `<plaintext>`) are shown as preformatted text, so no markup inside them can reach the mail view.
- Ferripost says so when a changed setting could not be saved. A calendar account keeps its password until it is really removed.
- A reply also shows it in the card when a file is too large or one too many, and "Send to" counts nobody twice.
- The daily safety copy now includes your own OpenPGP and S/MIME keys, the keys and certificates of others, and the trusted server certificates. Before, a repair from the copy lost them.
- Only one of the palette, the shortcuts and the category menu is open at a time. Opening another one replaces it.
- When something can't be opened or saved, the notice says which of the two it was instead of "sync failed". A name or address that another account already has is named as the reason.
- A waiting mail that can no longer be read comes back as a draft with a notice, and never goes out.
- AI servers without encryption are only allowed on this device. The check for updates is off until you turn it on.
- Ferris is redrawn with more pixels and stays sharp at every size. The app icon shows the new Ferris in an open envelope on petrol.
- Building downloads ONNX Runtime with a hash check. Set `ORT_LIB_PATH` to use your own copy.
- Ferris shows when you asked a question. Until now every question had the time 01:00, because no time was stored.
- The calendar says "Syncing…" while it talks to a server.
- When your keys or certificates can't be read, Ferripost says so and does not send. Before, it behaved as if there were none. Deleting a certificate also removes its private key from the Keychain.
- The page in the browser after a failed sign-in is in English and German. Until now it was only in German.
- An image in the signature did not show in Gmail and Outlook, because they ignore images inside the HTML. It is now a part of the mail. Images above 60 KB were left out without a word and are now scaled down.
- The app bundle did not find its helper for Apple's on-device model, so that model never sorted mail.
- The end of long settings pages was cut off. "Sorting with Apple" was stored but not shown as chosen.
- The buttons above an open mail show only their icons where the labels do not fit. Before, the last ones were cut off in a narrow window.
- "Undo" after Ferris wrote ends once you change the text, so it no longer throws away what you typed since.
- A new password for a mail account is checked with the server before it replaces the old one. Signing in again in the browser with another address is refused, so that no foreign mail ends up in the account.
- More buttons explain themselves with a tooltip, and more actions say what they did, such as disconnecting an account, adding a task or no longer waiting for an answer.
