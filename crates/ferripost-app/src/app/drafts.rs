//! What the window knows about the mails that are being written. Their text is
//! in the composers, and what is stored of them in the database.

use gpui::{Subscription, Task};

/// The reply under the open mail.
pub(crate) struct OpenReply {
    pub(crate) thread: String,
    pub(crate) account_id: i64,
    /// Whether it has a stored draft.
    pub(crate) stored: bool,
    pub(crate) _events: Vec<Subscription>,
}

#[derive(Default)]
pub(crate) struct Drafts {
    pub(crate) reply: Option<OpenReply>,
    /// The thread whose stored reply opens again with it.
    pub(crate) reopen: Option<String>,
    /// The new mail that made room for another one, by its key.
    pub(crate) aside: Option<String>,
    /// When the last draft was discarded.
    pub(crate) discarded_at_ms: i64,
    /// The user was told that a draft can't be stored.
    pub(crate) unsaved: bool,
    /// Saves what is being written shortly after the last change.
    pub(crate) save: Option<Task<()>>,
}

impl Drafts {
    /// The thread that the open reply belongs to.
    pub(crate) fn reply_thread(&self) -> Option<&str> {
        self.reply.as_ref().map(|reply| reply.thread.as_str())
    }
}
