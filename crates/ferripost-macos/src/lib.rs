#![deny(unsafe_code)]

//! Isolated macOS native platform bindings for Ferripost.
//!
//! This crate is the only place in the workspace where `unsafe` Objective-C
//! FFI lives. Every binding is wrapped behind a safe, testable Rust trait or
//! plain data type so that `ferripost-app` and `ferripost-security` can keep
//! `#![forbid(unsafe_code)]`:
//!
//! - [`about_panel`]: the "About" window (`NSApplication`).
//! - [`biometrics`]: Touch ID via `LocalAuthentication` (`LAContext`).
//! - [`default_mail_app`]: the app for `mailto:` links (`NSWorkspace`).
//! - [`lock_monitor`]: macOS sleep & screen-lock notifications.
//! - [`notifications`]: native notification sink (`UNUserNotificationCenter`).
//! - [`file_picker`]: bounded attachment picker (`NSOpenPanel`).
//! - [`pasteboard`]: formatted text that was copied (`NSPasteboard`).
//! - [`page_reader`]: recognises text on scanned pages (`Vision`).
//! - [`power`]: battery, heat, the time since the last input, and App Nap.
//! - [`process`]: processor time and memory of the app.
//! - [`quick_look`]: preview of attached files (`QLPreviewPanel`).
//! - [`sandbox`]: shuts a process off before it opens untrusted files.
//! - [`webview`]: native `WKWebView` + `WKContentRuleListStore` bridge.
//!
//! All bindings fail closed: when the OS facility is unavailable (wrong
//! platform, not on the main thread, unbundled binary, headless test
//! process), the safe API returns `Err(AppError::Unavailable)` or `false`
//! instead of panicking, aborting, or silently succeeding.
//!
//! `unsafe` is denied crate-wide and allowed only on the minimal FFI blocks,
//! each carrying a `// SAFETY:` comment.

pub mod about_panel;
pub mod biometrics;
pub mod default_mail_app;
pub mod file_picker;
pub mod lock_monitor;
pub mod notifications;
pub mod page_reader;
pub mod pasteboard;
pub mod power;
pub mod process;
pub mod quick_look;
pub mod sandbox;
pub mod webview;
