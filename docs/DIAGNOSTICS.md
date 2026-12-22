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

The [metrics module](../crates/ferripost-core/src/diagnostics/metrics.rs) lists accepted timing and counter names. Use fixed metric names and numeric observations. Keep account identifiers, query text and message content out of metric labels. The [histogram implementation](../crates/ferripost-core/src/diagnostics/histogram.rs) groups samples into millisecond buckets for percentile summaries.

Run `cargo test --locked -p ferripost-core diagnostics` after changing redaction or metric behavior. Include both a synthetic example of sensitive data and an example of useful diagnostic text that should survive.
