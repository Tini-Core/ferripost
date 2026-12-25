# Glossary and writing rules (DE/EN)

Keep English and German copy together in the [domain tables](../crates/ferripost-core/src/i18n/domains/). Put each `(StringKey, English, German)` entry on its own line. The [build script](../crates/ferripost-core/build.rs) uses the rows to generate the key enum. Run `cargo test --locked -p ferripost-core i18n` after editing translations.

## Tone and form of address

- German: always the informal **du / dein** (lowercase), never „Sie“ for the user. Calm,
  brief, slightly playful; Ferris may appear, without forcing jokes.
- English: US English (color, organization, canceled), clear and brief.
- German typography: „…“ as quotation marks, dash as „ – “ (en dash with spaces), ellipsis as
  „…“, „z. B.“ spaced as in the existing copy. English: em dash „—“ as in the existing copy.
- ALL-CAPS labels stay uppercase where the English is uppercase. German labels in tight
  elements (tabs, badges, buttons) should be no more than about 40 % longer than the English.

## Decisions

| Topic                  | Decision                                                                                                                                                                                                                    |
| ---------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **E-Mail vs. Mail**    | DE: „E-Mail“ / „E-Mails“ in sentences and labels (also „NEUE E-MAIL“). „Mail“ only in fixed compounds such as „Mailserver“. Never „Post“ as a word for email („Posteingang“ stays). EN: "email" (not "mail", not "e-mail"). |
| **Local only**         | Feature name; DE **„Nur lokal“** (in quotes in sentences, badge `NUR LOKAL`). EN stays **Local only**.                                                                                                                      |
| **KI**                 | DE: „KI“ (settings section „KI“, „KI-Anbieter“, „KI-Profil“). EN: "AI" (Settings → AI). "Apple Intelligence" and "OpenRouter" stay product names.                                                                           |
| **Konto vs. Postfach** | Always **Konto** / **account**; „Postfach“ and "mailbox" are not used.                                                                                                                                                      |
| **Thread**             | DE: „Unterhaltung“ (in tight labels „E-Mail“). EN: "thread".                                                                                                                                                                |
| **Stimme / voice**     | DE: „Stil“ or „in deinem Stil“ (matches the „Stil“ section). EN: "voice" stays in "in your voice".                                                                                                                          |
| **Triage / Rang**      | DE: „Vorsortierung“, „Einschätzung“, „Priorität“ (not „Rang“).                                                                                                                                                              |
| **Vault**              | DE: „Tresor“.                                                                                                                                                                                                               |
| **Gist**               | DE: „Kurzfassung“. EN: "gist" (product term).                                                                                                                                                                               |
| **Nudge**              | DE: „Stups“ / „Stupser“ (follow-up draft). EN: "nudge".                                                                                                                                                                     |
| **Waiting**            | DE: „Ausstehend“ (view for unanswered emails). EN: "Waiting".                                                                                                                                                               |
| **Filed / file away**  | The `e` key archives: DE „archivieren“, EN "archive".                                                                                                                                                                       |
| **Remote images**      | DE: „externe Bilder“. EN: "remote images".                                                                                                                                                                                  |
| **Writable calendar**  | DE: „Kalender mit Schreibzugriff“.                                                                                                                                                                                          |

## Dictionary

| German                                     | English                      |
| ------------------------------------------ | ---------------------------- |
| E-Mail, E-Mails                            | email, emails                |
| Konto, Konten                              | account, accounts            |
| Posteingang                                | Inbox                        |
| Gesendet                                   | Sent                         |
| Entwürfe, Entwurf                          | Drafts, draft                |
| Archiv, archivieren                        | Archive, archive             |
| Zurückstellen, zurückgestellt              | Snooze, snoozed              |
| Papierkorb                                 | Trash                        |
| Spam                                       | Spam                         |
| Absender                                   | sender                       |
| Empfänger                                  | recipient                    |
| Betreff                                    | subject                      |
| Anhang, Anhänge                            | attachment(s)                |
| Antworten / Allen antworten / Weiterleiten | Reply / Reply all / Forward  |
| Aufgabe, Aufgaben                          | task, tasks                  |
| Termin                                     | event                        |
| Serientermin                               | recurring event              |
| Kalender                                   | calendar                     |
| Einladung                                  | invitation                   |
| Zusagen / Mit Vorbehalt / Absagen          | Accept / Tentative / Decline |
| Teilnehmende                               | attendees                    |
| Organisator                                | organizer                    |
| Erinnerung                                 | reminder                     |
| Kontakte, Adressbuch                       | contacts, address book       |
| Einstellungen                              | Settings                     |
| KI                                         | AI                           |
| Anbieter                                   | provider                     |
| Modell                                     | model                        |
| Nur lokal                                  | Local only                   |
| Diktat, diktieren                          | dictation, dictate           |
| Signatur                                   | signature                    |
| Stil                                       | style / voice                |
| Stups                                      | nudge                        |
| Ausstehend                                 | Waiting                      |
| Kurzfassung                                | gist                         |
| Vorsortierung                              | triage                       |
| Synchronisieren, Abgleich                  | sync                         |
| Server                                     | server                       |
| Passwort, App-Passwort                     | password, app password       |
| Schlüssel                                  | key                          |
| Tresor                                     | vault                        |
| Anmelden / Erneut anmelden                 | Sign in / Sign in again      |
| Verbinden / Trennen                        | Connect / Disconnect         |
| Ferris                                       | ferris                          |
