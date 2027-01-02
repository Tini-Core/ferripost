//! The composition root of the native app: the live services
//! ([`services`]), the boot/data-dir wiring ([`runtime`]), the startup
//! background scheduler ([`startup`]), the native menu bar ([`menus`]) and
//! the end-to-end integration tests ([`integration_tests`], test-only).
//!
//! `main` boots an [`runtime::AppRuntime`] first (after installing the
//! hybrid post-quantum TLS provider), then opens the root window wrapped in
//! `views::AppLockGate` with the interactive [`crate::shell::Shell`] as its
//! workspace.

pub mod about;
mod accounts;
pub(crate) mod ai_health;
mod ai_setup;
pub(crate) mod ask_time;
mod away;
pub mod background;
mod busy_times;
mod caldav;
pub(crate) mod calendar;
mod calendar_access;
mod calendar_instances;
mod calendar_login;
mod calendar_organizer;
mod compose_assist;
pub(crate) mod compose_wire;
pub(crate) mod conversation_summary;
mod diagnostics;
mod diagnostics_wire;
pub(crate) mod dictation;
pub(crate) mod draft_store;
pub(crate) mod drafts;
pub(crate) mod dropped_changes;
mod encryption;
mod failures;
mod ferris_wire;
pub(crate) mod ferris_writes;
pub mod file_reader;
pub(crate) mod intake;
pub(crate) mod invitations_wire;
pub(crate) mod keys_wire;
pub(crate) mod mail_actions;
mod mail_links;
mod mail_sync_state;
pub(crate) mod mailbox;
pub mod mailto;
pub mod main_window;
pub mod menus;
pub(crate) mod move_mail;
mod oauth;
pub(crate) mod offline_mail;
pub(crate) mod open_thread;
mod palette_wire;
pub mod performance;
pub(crate) mod planned_mail;
mod preferences;
pub mod previews;
pub(crate) mod rail_wire;
pub(crate) mod recipients;
mod removal;
pub mod runtime;
mod search_wire;
pub(crate) mod senders;
pub(crate) mod sending;
pub mod services;
mod settings_accounts;
mod settings_ai;
mod settings_calendar;
mod settings_hydrate;
mod settings_rules;
mod settings_style;
mod settings_wire;
mod shared_mailboxes;
pub(crate) mod shell_panes;
pub(crate) mod shell_wiring;
mod signature_image;
mod signature_import;
pub(crate) use signature_import::ImportedSignature;
mod single_keys;
pub(crate) mod snooze;
pub mod startup;
pub(crate) mod storage;
mod task_scan_wire;
pub(crate) mod templates;
mod unsubscribe_wire;
mod unusual_recipients;
pub(crate) mod work_wire;

pub use diagnostics_wire::is_enabled as measures_performance;

#[cfg(test)]
mod away_tests;
#[cfg(test)]
mod background_tests;
#[cfg(test)]
mod conversation_summary_tests;
#[cfg(test)]
mod drafts_tests;
#[cfg(test)]
mod ferris_settings_tests;
#[cfg(test)]
mod ferris_writes_tests;
#[cfg(test)]
mod group_actions_tests;
#[cfg(test)]
mod integration_tests;
#[cfg(test)]
mod invitations_tests;
#[cfg(test)]
mod mailto_tests;
#[cfg(test)]
mod main_window_tests;
#[cfg(test)]
mod recipients_tests;
#[cfg(test)]
mod search_index_tests;
#[cfg(test)]
mod senders_tests;
#[cfg(test)]
mod settings_tests;
#[cfg(test)]
mod shared_mailboxes_tests;
#[cfg(test)]
mod snooze_tests;
#[cfg(test)]
mod unusual_recipients_tests;
#[cfg(test)]
mod wiring_tests;
#[cfg(test)]
mod work_wire_tests;
