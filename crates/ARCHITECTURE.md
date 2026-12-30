# Ferripost workspace

Ferripost is a native macOS mail and calendar client built with Rust and GPUI. Run commands at the repository root with Rust and Cargo 1.101.0 on Apple Silicon. All ten crates use edition 2024 and resolver 3. Cargo writes to `crates/target` and the lockfile belongs in version control.

## Verification

```sh
cargo fmt --all --check
cargo check --workspace
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build -p ferripost-app
cargo run -p ferripost-app
```

The tests use temporary files, in-memory fixtures and GPUI's headless test platform. Never point tests at a user profile or a real vault.

## Native build

The macOS build needs the SDK, Clang and libclang. GPUI compiles Metal shaders at runtime. Use the [development setup](../README.md#development) to select Homebrew OpenSSL for disposable S/MIME fixtures. Cargo.lock pins dependencies for CI. The headless tests exercise window layout, theme selection and resizing. Check GPU output, text rendering and macOS permissions on a Mac.

## Ownership and dependencies

| Crate | Responsibility |
| --- | --- |
| [app](ferripost-app/src/) | GPUI shell, composition, service wiring, Tokio workers and native menus |
| [core](ferripost-core/src/) | Shared types, service contracts, settings, diagnostics and translations |
| [db](ferripost-db/src/) | SQLCipher, sqlite-vec, migrations, typed repositories and the Keychain vault |
| [mail](ferripost-mail/src/) | IMAP, SMTP, OAuth, MIME and the outbox |
| [dav](ferripost-dav/src/) | Calendars, invitations, tasks and contacts |
| [security](ferripost-security/src/) | App lock, HTML sanitization, threat signals, OpenPGP and S/MIME |
| [ai](ferripost-ai/src/) | Providers, chat, drafting, embeddings, rules and classification |
| [search](ferripost-search/src/) | Query parsing, filtering and ranked search |
| [macos](ferripost-macos/src/) | Biometrics, WebKit, notifications and system integration |
| [test-harness](ferripost-test-harness/src/) | Temporary databases and loopback fixtures for tests |

The [runtime](ferripost-app/src/app/runtime.rs) opens the profile and composes services. The [startup scheduler](ferripost-app/src/app/startup.rs) defers autonomous work until the inbox signals readiness or a bounded wait expires. [Background workers](ferripost-app/src/app/background/) handle mail, AI housekeeping, calendars and update checks. The [visual preview](ferripost-app/src/review.rs) instead supplies a temporary profile, in-memory vault and synthetic data.

Keep each crate's public surface in `src/lib.rs`. Put implementations in focused private modules, re-exporting shared interfaces instead of redefining them. Add synthetic tests alongside new logic. Inherit workspace lints in every crate. No `unwrap()`, no unchecked secret logging or copies, and no unsafe code outside essential FFI with a preceding `// SAFETY:` invariant. Never put untrusted message content in diagnostics.

## Security boundaries

Use the workspace libraries and native frameworks for cryptography, TLS, MIME, XML, HTML sanitization and biometric checks. Apply AI policy before dispatch. Gate private notifications on lock state. Keep WebKit content scripts disabled and fail closed when content rules cannot be installed.

## Contracts

[`LiveAppServices`](ferripost-app/src/app/services.rs) holds what the window and the background work share: database, vault, app lock, search, mail, calendar and AI engines. Call the engines and the [repositories](ferripost-db/src/repos/) directly; there is no service layer in between. Replaceable ports, such as `QueryEmbedder` or `ChatComplete`, are object-safe traits whose asynchronous result uses `ServiceFuture<'_, T>`, a boxed, pinned, sendable future returning `Result<T, AppError>`. Own inputs across awaits. Do blocking work off GPUI's foreground thread and publish invalidations after commit. On broadcast lag, reload from the authoritative service. Only localized `UserFacingError` messages should reach users.

## Storage and policy

Use one shared `DbHandle` per file. `read` borrows whichever of two read-only WAL connections is free. `write` serializes a transaction, commits on success and rolls back on error. Keep callbacks synchronous, bounded and non-recursive. Bind every SQL value. Disk opens require `Zeroizing<[u8; 32]>`. The driver uses a scrubbed raw-hex buffer with `sqlite3_key_v2` and `cipher_compatibility=4`. No plaintext fallback. The vault contract distinguishes absent entries from failures. `MemoryVault` is for fixtures only.

[Migrations](ferripost-db/src/migrate.rs) embed 001–070 SQL in index order from `crates/ferripost-db/migrations/`. Append only. Reject downgrades before WAL setup. Existing versioned databases get an encrypted, reopened and verified `.bak-vN` via `VACUUM INTO` before upgrades. Foreign key enforcement pauses for table rebuilds. Each transaction checks foreign keys before advancing `user_version`. Backups currently remain per source version.

Search uses `message_words` (whole words and their beginnings), `messages_fts` (three-letter pieces, for parts of words) and `message_vectors` (meaning, one byte per number). `attachment_words` holds mails with read files, together with the words of these files. The text indexes are contentless. The meaning search keeps an outline of every vector in memory, four bits per number, picks 4% of the mails with it (at least 1,000) and compares only their stored vectors. Searches carrying an operator, quotes or an exclusion use words only.

The [attachment reader](ferripost-app/src/app/background/attachment_texts.rs) works through `attachment_queue`. Attached files are untrusted: the app starts itself with `--read-file` for each one, and [that process](ferripost-app/src/app/file_reader.rs) closes itself off from disk and network, may use 768 MB and 60 seconds of processor time, and answers with plain text. If a PDF has pages with hardly any text, a second process with `--read-scan` draws them and [recognises their text](ferripost-macos/src/page_reader.rs) with Apple's Vision. It loads the models before it closes itself off, and may use 300 seconds. Never call `ferripost_search::file_text` or `scan_text` in the app's own process.

A click on an attachment shows it in Quick Look, which draws files in sandboxed processes of the system. [`PreviewFormat`](ferripost-core/src/preview_format.rs) lists what may be shown: only formats that load nothing from the internet, and only if the content fits the name. Quick Look needs a file on the disk, so [`Previews`](ferripost-app/src/app/previews.rs) writes it read-only into a private temporary folder and removes it shortly after the preview is closed, and at once when the app locks, loses its window or quits. Never write decrypted content anywhere else.

[Out-of-office replies](ferripost-mail/src/away/mod.rs) are a Sieve script on the mail server, set with ManageSieve (port 4190, STARTTLS only). Never write to a script of the user: Ferripost's own script answers first, then includes the one that was active before, and turning the reply off activates that one again. If the user's rules contain `vacation` or `reject`, nothing is turned on, because the server would then drop all rules for the mail. `FERRIPOST_SIEVE_USER=… cargo test -p ferripost-mail -- --ignored real_server` tries it against a Dovecot on this computer.

Snoozing never moves a mail. A row in `snoozed_messages` hides it while `wake_at` lies ahead, and the list and all counts compare that with the clock. So a mail is back in time after a crash or while nothing ran, and a lost row can only bring it back early. The reminder loop only announces the return.

[Conversation summaries](ferripost-ai/src/conversation.rs) run only on request, with the writing model. At most the newest 60 emails and 16,000 characters go into the prompt; long emails share what short ones leave. Likely phishing is left out, and the card counts everything that was not read. The app takes quoted history out first, so no email speaks for another sender. Summaries are kept in memory only.

Background AI asks [`Pace`](ferripost-app/src/app/background/pace.rs) before and after each piece of work, so it stays out of the user's way. Jobs with `ai_jobs.requested = 1` come from "Scan for tasks", run without pauses, and never apply rules or the spam filter to mail older than 30 days.

`cargo run --release -p ferripost-ai --example performance -- search 100000` measures the search with made-up mail; `-- ai` measures the search model and the local language model on this computer.

See [organization builds](../docs/ORG-CONFIG.md) for embedded configuration and policy enforcement.

## Window, themes and fonts

The 52 px titlebar reserves 84 px for traffic lights. Cmd-B toggles the 208/64 px sidebar. The 290 px Ferris rail disappears first, then the 368 px list, preserving at least 520 px for the center. Cmd-Option-T cycles themes and Cmd-Shift-L toggles light/dark. Each of the ten palettes defines **28** color roles (checked for WCAG AA contrast), and the sidebar and rail alias `pane`.

The shell uses system fonts by default. For native font bundling, embed licensed TTF/OTF faces with German coverage via `include_bytes!` and register them with `cx.text_system().add_fonts(...)` before creating views.
