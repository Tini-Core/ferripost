//! Typed repositories over the Ferripost SQLite schema.
//!
//! Bind SQL values with `params!` on the supplied connection or transaction.

pub mod accounts;
pub mod attachment_texts;
pub mod contacts;
pub mod delivery;
pub mod drafts;
pub mod folders;
pub mod headers;
pub mod mail_actions;
pub mod messages;
pub mod move_targets;
pub mod newsletters;
pub mod outbox;
pub mod recipient_history;
pub mod rules_followups;
pub mod senders;
pub mod settings_ai;
pub mod sidebar;
pub mod snooze;
pub mod tasks;
pub mod templates;
pub mod thread_detail;
pub mod thread_groups;
pub mod thread_merge;
pub mod thread_tasks;
pub mod threads;
pub mod vault_labels;

pub use accounts::*;
pub use attachment_texts::*;
pub use contacts::*;
pub use delivery::*;
pub use drafts::*;
pub use folders::*;
pub use headers::*;
pub use mail_actions::*;
pub use messages::*;
pub use move_targets::*;
pub use newsletters::*;
pub use outbox::*;
pub use recipient_history::*;
pub use rules_followups::*;
pub use senders::*;
pub use settings_ai::*;
pub use sidebar::*;
pub use snooze::*;
pub use tasks::*;
pub use templates::*;
pub use thread_detail::*;
pub use thread_groups::*;
pub use thread_merge::*;
pub use thread_tasks::*;
pub use threads::*;
pub use vault_labels::*;

#[cfg(test)]
mod tests;
