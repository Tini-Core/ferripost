# Diagnostics and bug reports

Start with the smallest example that shows the problem. For layout issues, try the [synthetic preview](../README.md#try-it-without-an-account) first. Use a test account and fictional content for sync and delivery issues.

## What to include

- Ferripost version or commit, macOS version and processor architecture
- Steps to reproduce, what you expected and what happened
- Whether the issue occurs after a restart or in a synthetic preview
- For performance issues, the approximate mailbox size, action and elapsed time

Use [GitHub Issues](https://github.com/Tini-Core/ferripost/issues) for public reports. Never attach a mailbox, profile database, authentication material, real message, contact list or unreviewed log. Avoid posting details of unpatched security issues publicly.

## Review before sharing

The [report dialog](../crates/ferripost-app/src/views/report_problem.rs) lets you review the report, add a description and copy it or follow a configured support link. The [report formatter](../crates/ferripost-core/src/diagnostics/error_log.rs) includes environment details and up to eight recent error entries. The app keeps up to 200 scrubbed entries in `errors.json` in its data folder. The [scrubber](../crates/ferripost-core/src/diagnostics/scrub.rs) masks patterns such as addresses, home paths, hostnames and authorization headers. Review the result manually, especially free text and screenshots.

## Developer checks

Settings › Help shows the measurements in expert mode, and exports them as a ZIP archive. They stay in the `diagnostics` folder in the app's data folder.

- The [measurement store](../crates/ferripost-core/src/diagnostics/performance.rs) takes the times. Wrap work in `span("fixed.name")`, or in `work("fixed.name")` when it runs in the background and could slow down clicks.
- The [database](../crates/ferripost-db/src/lib.rs) reports every statement. [Timings](../crates/ferripost-core/src/diagnostics/timings.rs) removes the values before it keeps the text.
- The [budgets](../crates/ferripost-core/src/diagnostics/budgets.rs) compare launches and clicks with their limits. They are always measured. Everything else follows the "Measure" switch.
- The [monitor](../crates/ferripost-app/src/app/performance.rs) notes the load every five seconds and stores the last five sessions.

Use fixed names from the code and numbers only. Keep account identifiers, folder names, query values and message content out of them.

Run `cargo test --locked -p ferripost-core diagnostics` after changing redaction or metric behavior. Include both a synthetic example of sensitive data and an example of useful diagnostic text that should survive.
