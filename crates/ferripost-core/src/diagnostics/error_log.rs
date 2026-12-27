//! Local error log and report formatting.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use super::scrub::{clip, scrub_message, scrub_name, scrub_stack};

/// Where an error was noticed.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum ErrorSource {
    Renderer,
    Main,
    Ipc,
    Process,
}

impl ErrorSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Renderer => "renderer",
            Self::Main => "main",
            Self::Ipc => "ipc",
            Self::Process => "process",
        }
    }
}

/// One scrubbed error record. Never retains addresses, tokens, passwords,
/// raw paths with usernames or mail content — every field passes through the
/// scrubber before it is stored.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ErrorEntry {
    /// Same error (source, where, name, message, first frame) = same fingerprint.
    pub fingerprint: String,
    pub source: ErrorSource,
    /// boundary / error / rejection, the IPC channel, or the process type.
    pub r#where: String,
    pub name: String,
    pub message: String,
    pub stack: Option<String>,
    pub component_stack: Option<String>,
    pub app_version: String,
    pub first_at_ms: i64,
    pub last_at_ms: i64,
    pub count: u64,
}

/// What gets recorded; scrubbed again here (the renderer is not trusted).
#[derive(Clone, Copy, Debug)]
pub struct ErrorRecordInput<'a> {
    pub source: ErrorSource,
    pub r#where: &'a str,
    pub name: &'a str,
    pub message: &'a str,
    pub stack: Option<&'a str>,
    pub component_stack: Option<&'a str>,
}

/// Bound on retained entries; the oldest are evicted first.
pub const MAX_ERROR_ENTRIES: usize = 200;

/// Bounded, scrubbed, on-device error log. Always on, because it is the only
/// record a person has when the window goes blank; never sent anywhere.
/// Recording must never panic — the error log must not become the next crash.
pub struct ErrorLog {
    /// `None` keeps the entries in memory only.
    file: Option<PathBuf>,
    entries: Vec<ErrorEntry>,
    app_version: String,
    capacity: usize,
}

impl ErrorLog {
    pub fn new(app_version: &str, capacity: usize) -> Self {
        Self {
            file: None,
            entries: Vec::new(),
            app_version: app_version.to_owned(),
            capacity,
        }
    }

    /// The log in `file`, with what earlier runs left there.
    pub fn open(file: PathBuf, app_version: &str) -> Self {
        let mut log = Self::new(app_version, MAX_ERROR_ENTRIES);
        log.entries = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        log.file = Some(file);
        log
    }

    /// Writes at once: after a crash there is no later.
    fn save(&self) {
        let Some(file) = &self.file else {
            return;
        };
        // Without a file the entries still stay until the app ends.
        if let Ok(bytes) = serde_json::to_vec(&self.entries) {
            // A crash while it writes must not cost the log of the crash.
            let part = file.with_extension("json.new");
            let _ = std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, file));
        }
    }

    /// Scrubs and records one error; repeats of the same fingerprint merge
    /// into the existing entry (count up, lastAt fresh).
    pub fn record(&mut self, input: ErrorRecordInput, now_ms: i64) {
        let name = scrub_name(input.name);
        let message = scrub_message(if input.message.is_empty() {
            &name
        } else {
            input.message
        });
        let stack = scrub_stack(input.stack, true);
        let component_stack = scrub_stack(input.component_stack, false);
        let first_frame = stack
            .as_deref()
            .and_then(|s| s.lines().next())
            .or_else(|| component_stack.as_deref().and_then(|s| s.lines().next()))
            .unwrap_or("");
        // Process-local dedupe key (the original implementation uses sha256;
        // any stable hash of the same fields serves the same purpose here).
        let mut hasher = DefaultHasher::new();
        (
            input.source.as_str(),
            input.r#where,
            &name,
            &message,
            first_frame,
        )
            .hash(&mut hasher);
        let fingerprint = format!("{:016x}", hasher.finish());
        let r#where = clip(&scrub_message(input.r#where), 80);
        let entry = ErrorEntry {
            fingerprint,
            source: input.source,
            r#where,
            name,
            message,
            stack,
            component_stack,
            app_version: self.app_version.clone(),
            first_at_ms: now_ms,
            last_at_ms: now_ms,
            count: 1,
        };
        self.merge(entry);
        self.trim();
        self.save();
    }

    fn merge(&mut self, entry: ErrorEntry) {
        if let Some(prev) = self
            .entries
            .iter_mut()
            .find(|e| e.fingerprint == entry.fingerprint)
        {
            prev.first_at_ms = prev.first_at_ms.min(entry.first_at_ms);
            prev.last_at_ms = prev.last_at_ms.max(entry.last_at_ms);
            prev.count += entry.count;
        } else {
            self.entries.push(entry);
        }
    }

    fn trim(&mut self) {
        if self.entries.len() <= self.capacity {
            return;
        }
        self.entries
            .sort_by_key(|entry| std::cmp::Reverse(entry.last_at_ms));
        self.entries.truncate(self.capacity);
    }

    /// Entries, newest first (by last occurrence).
    pub fn list(&self) -> Vec<&ErrorEntry> {
        let mut entries: Vec<&ErrorEntry> = self.entries.iter().collect();
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.last_at_ms));
        entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.save();
    }
}

/// One log for the window, the background work and the panic hook.
pub type SharedErrorLog = Arc<Mutex<ErrorLog>>;

/// Environment block of a report.
#[derive(Clone, Debug)]
pub struct ErrorReportEnv {
    pub app_version: String,
    pub platform: String,
    pub arch: String,
    pub os_release: String,
    pub packaged: bool,
}

/// Where a report can go: the upstream issue tracker, an organization's
/// support link, or nowhere.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReportTarget {
    Github { url: String },
    Support { url: String },
    None,
}

/// Entries that go into one report: the newest few, so it stays readable.
pub const REPORT_MAX_ENTRIES: usize = 8;

fn stamp(ms: i64) -> String {
    match chrono::DateTime::from_timestamp_millis(ms) {
        Some(dt) => dt.format("%Y-%m-%d %H:%M UTC").to_string(),
        None => "unknown time".to_owned(),
    }
}

/// The report as Markdown (it renders on GitHub and reads fine as plain
/// text). English, because it is read by developers, whatever the UI language.
pub fn format_error_report(
    entries: &[&ErrorEntry],
    env: &ErrorReportEnv,
    description: &str,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    let description = description.trim();
    lines.push("### What happened".to_owned());
    lines.push(String::new());
    lines.push(if description.is_empty() {
        "_(no description)_".to_owned()
    } else {
        description.to_owned()
    });
    lines.push(String::new());
    let env_line = format!(
        "Ferripost {}{} · {} {} {}",
        env.app_version,
        if env.packaged { "" } else { " (dev)" },
        env.platform,
        env.os_release,
        env.arch
    );
    lines.push("### Environment".to_owned());
    lines.push(String::new());
    lines.push(env_line);
    lines.push(String::new());
    let mut newest: Vec<&ErrorEntry> = entries.to_vec();
    newest.sort_by_key(|entry| std::cmp::Reverse(entry.last_at_ms));
    newest.truncate(REPORT_MAX_ENTRIES);
    lines.push(format!(
        "### Recent errors ({} of {}, newest first)",
        newest.len(),
        entries.len()
    ));
    lines.push(String::new());
    if newest.is_empty() {
        lines.push("_No errors recorded._".to_owned());
        lines.push(String::new());
    }
    for e in newest {
        let times = if e.count > 1 {
            format!(" · {}× since {}", e.count, stamp(e.first_at_ms))
        } else {
            String::new()
        };
        lines.push(format!("**{}: {}**", e.name, e.message));
        lines.push(String::new());
        lines.push(format!(
            "{} · {} · {}{} · v{}",
            e.source.as_str(),
            e.r#where,
            stamp(e.last_at_ms),
            times,
            e.app_version
        ));
        lines.push(String::new());
        let detail = [
            e.stack.clone(),
            e.component_stack
                .as_ref()
                .map(|c| format!("Components:\n{c}")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
        if !detail.is_empty() {
            lines.push("```".to_owned());
            lines.push(detail);
            lines.push("```".to_owned());
            lines.push(String::new());
        }
    }
    lines.push(
        "_Scrubbed on the device: no addresses, paths, host names or message content._".to_owned(),
    );
    lines.join("\n")
}

/// Short title for an issue: the newest error, or a neutral placeholder.
pub fn error_report_title(entries: &[&ErrorEntry]) -> String {
    let newest = entries.iter().max_by_key(|e| e.last_at_ms);
    let Some(newest) = newest else {
        return "Problem report".to_owned();
    };
    let title = format!("{}: {}", newest.name, newest.message);
    clip(&title, 120)
}

// GitHub rejects very long new-issue URLs (~8 KB). The body in the URL is cut
// to fit; the full report is on the clipboard by then.
pub const ISSUE_URL_MAX: usize = 7000;

const CUT_NOTE: &str =
    "_(Report shortened to fit the link. The full report is on your clipboard: paste it here.)_";

fn prefilled_url(base: &str, params: &[(&str, &str)], body: &str) -> String {
    let sep = if base.contains('?') { '&' } else { '?' };
    let build = |body: &str| -> String {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in params {
            serializer.append_pair(key, value);
        }
        serializer.append_pair("body", body);
        // mailto wants %20 for spaces; GitHub reads both
        format!("{base}{sep}{}", serializer.finish().replace('+', "%20"))
    };
    let mut url = build(body);
    if url.len() <= ISSUE_URL_MAX {
        return url;
    }
    let mut keep = body.chars().count();
    while keep > 0 && url.len() > ISSUE_URL_MAX {
        keep = keep * 8 / 10;
        let truncated: String = body.chars().take(keep).collect();
        url = build(&format!("{truncated}\n\n{CUT_NOTE}"));
    }
    url
}

/// The address that opens the report target with the report filled in, or
/// `None`.
pub fn report_open_url(target: &ReportTarget, title: &str, body: &str) -> Option<String> {
    match target {
        ReportTarget::Github { url } => Some(prefilled_url(url, &[("title", title)], body)),
        ReportTarget::Support { url } => {
            // A mail address gets subject and body; a web page just opens
            // (the report is on the clipboard to paste).
            if url.starts_with("mailto:") {
                Some(prefilled_url(url, &[("subject", title)], body))
            } else {
                Some(url.clone())
            }
        }
        ReportTarget::None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_survive_a_restart_until_they_are_deleted() {
        let dir = tempfile::tempdir().expect("folder");
        let file = dir.path().join("errors.json");
        let input = ErrorRecordInput {
            source: ErrorSource::Process,
            r#where: "panic",
            name: "Panic",
            message: "index out of bounds for mia@example.org",
            stack: None,
            component_stack: None,
        };
        ErrorLog::open(file.clone(), "1.0.0").record(input, 1);
        let mut log = ErrorLog::open(file.clone(), "1.0.0");
        log.record(input, 2);
        assert_eq!((log.len(), log.list()[0].count), (1, 2));
        let stored = std::fs::read_to_string(&file).expect("file");
        assert!(!stored.contains("mia@example.org"));
        log.clear();
        assert!(ErrorLog::open(file, "1.0.0").is_empty());
    }

    #[test]
    fn error_log_scrubs_merges_and_evicts() {
        let mut log = ErrorLog::new("1.0.0", 3);
        fn input(message: &str) -> ErrorRecordInput<'_> {
            ErrorRecordInput {
                source: ErrorSource::Renderer,
                r#where: "boundary",
                name: "TypeError",
                message,
                stack: Some("Error: x\nat f (app/src/a.rs:1)"),
                component_stack: None,
            }
        }
        log.record(input("mail from jane@example.com failed"), 1000);
        log.record(input("mail from jane@example.com failed"), 2000);
        assert_eq!(log.len(), 1);
        let entry = log.list()[0];
        assert_eq!(entry.count, 2);
        assert_eq!(entry.first_at_ms, 1000);
        assert_eq!(entry.last_at_ms, 2000);
        assert!(!entry.message.contains("jane@example.com"));
        assert!(entry.message.contains("<email>"));
        // Distinct messages fill up; the one with the oldest lastAt is evicted.
        log.record(input("second error"), 3000);
        log.record(input("third error"), 4000);
        log.record(input("fourth error"), 5000);
        assert_eq!(log.len(), 3);
        let messages: Vec<&str> = log.list().iter().map(|e| e.message.as_str()).collect();
        assert!(!messages.iter().any(|m| m.contains("<email>")));
        assert_eq!(messages[0], "fourth error");
        log.clear();
        assert!(log.is_empty());
    }

    #[test]
    fn report_formatting_and_open_url() {
        let mut log = ErrorLog::new("1.2.3", 10);
        log.record(
            ErrorRecordInput {
                source: ErrorSource::Main,
                r#where: "sync",
                name: "IoError",
                message: "write failed for jane@example.com",
                stack: None,
                component_stack: None,
            },
            1_700_000_000_000,
        );
        let entries = log.list();
        let env = ErrorReportEnv {
            app_version: "1.2.3".to_owned(),
            platform: "macos".to_owned(),
            arch: "aarch64".to_owned(),
            os_release: "15.0".to_owned(),
            packaged: true,
        };
        let report = format_error_report(&entries, &env, "  It crashed  ");
        assert!(report.contains("### What happened"));
        assert!(report.contains("It crashed"));
        assert!(report.contains("Ferripost 1.2.3 · macos 15.0 aarch64"));
        assert!(report.contains("<email>"));
        assert!(!report.contains("jane@example.com"));
        assert_eq!(
            error_report_title(&entries),
            "IoError: write failed for <email>"
        );
        assert_eq!(error_report_title(&[]), "Problem report");

        let target = ReportTarget::Github {
            url: "https://github.com/example/ferripost/issues/new".to_owned(),
        };
        let url = report_open_url(&target, "Title", "Body text").expect("url");
        assert!(url.starts_with(
            "https://github.com/example/ferripost/issues/new?title=Title&body=Body%20text"
        ));
        assert_eq!(report_open_url(&ReportTarget::None, "t", "b"), None);
        let support = ReportTarget::Support {
            url: "mailto:support@example.com".to_owned(),
        };
        let url = report_open_url(&support, "Title", "Body").expect("url");
        assert!(url.contains("subject=Title"));
        // Overlong bodies are cut to fit the URL budget.
        let long_body = "x".repeat(20_000);
        let url = report_open_url(&target, "T", &long_body).expect("url");
        assert!(url.len() <= ISSUE_URL_MAX + 64);
        assert!(url.contains("Report%20shortened"));
    }
}
