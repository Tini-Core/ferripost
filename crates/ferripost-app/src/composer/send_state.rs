//! What the composers share about sending: their phase, the draft that comes
//! back after an undo and the reminder about a forgotten attachment.

use std::sync::LazyLock;

use regex::Regex;

use super::attachments::OutgoingAttachment;

/// Composer activity (port of `CompMode`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComposerPhase {
    Idle,
    Listening,
    Transcribing,
    Drafting,
    Ready,
    Sending,
}

/// A draft on its way into the compose view.
/// `Debug` is hand-redacted: recipients, Bcc and body text are message
/// content and must never appear in diagnostics (ARCHITECTURE.md).
#[derive(Clone, Default, PartialEq)]
pub struct RestoredDraft {
    pub account_id: Option<i64>,
    /// The address it is written as. `None` is the one of the account.
    pub from: Option<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub text_body: String,
    pub html_body: String,
    /// The user's choice for this mail. `None` leaves it to the settings.
    pub encrypt: Option<bool>,
    pub attachments: Vec<OutgoingAttachment>,
}

impl RestoredDraft {
    pub fn is_empty(&self) -> bool {
        self.to.is_empty()
            && self.cc.is_empty()
            && self.bcc.is_empty()
            && self.subject.trim().is_empty()
            && self.text_body.trim().is_empty()
            && self.attachments.is_empty()
    }
}

impl std::fmt::Debug for RestoredDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RestoredDraft")
            .field("account_id", &self.account_id)
            .field("from", &self.from.is_some())
            .field("to", &format!("<{} recipients>", self.to.len()))
            .field("cc", &format!("<{} recipients>", self.cc.len()))
            .field("bcc", &format!("<{} recipients>", self.bcc.len()))
            .field("subject", &self.subject)
            .field("text_body", &format!("<{} chars>", self.text_body.len()))
            .field("html_body", &format!("<{} chars>", self.html_body.len()))
            .field("attachments", &self.attachments.len())
            .finish()
    }
}

/// Words that announce an attachment (DE+EN). Matched on the user's own
/// lines only (quoted and forwarded history is skipped), so a quoted "see
/// attachment" never triggers the reminder. Port of `mentionsAttachment`.
static ATTACHMENT_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(attached|attachment|attachments|enclosed|anbei|angehängt|anhang|anhänge|im anhang|beigefügt)\b")
        .expect("valid attachment words regex")
});

/// A line that starts quoted/forwarded history; the scan stops there.
static QUOTE_START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(-{2,}\s*(forwarded message|weitergeleitete nachricht|original message|ursprüngliche nachricht)|on .+ wrote:|am .+ schrieb .+:)")
        .expect("valid quote start regex")
});

/// Does the user's own text mention an attachment? Drives the
/// "you mentioned an attachment — send anyway?" guard before sending.
pub fn mentions_attachment(text: &str) -> bool {
    for raw in text.split('\n') {
        let line = raw.trim();
        if QUOTE_START.is_match(line) {
            break;
        }
        if line.starts_with('>') {
            continue;
        }
        if ATTACHMENT_WORDS.is_match(line) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_mention_detector_de_and_en() {
        assert!(mentions_attachment("Siehe Anhang"));
        assert!(mentions_attachment("Die Datei ist angehängt"));
        assert!(mentions_attachment("I attached the report"));
        assert!(mentions_attachment("see attachment below"));
        assert!(mentions_attachment("im Anhang finden Sie alles"));
        assert!(mentions_attachment("beigefügt ist die Rechnung"));
        assert!(!mentions_attachment("Bis morgen, viele Grüße"));
        // Quoted history never triggers the reminder.
        assert!(!mentions_attachment("> see the attachment\n\nDanke"));
        assert!(!mentions_attachment(
            "---------- Forwarded message ----------\nattachment"
        ));
        assert!(!mentions_attachment("On Mon, Jan 5 wrote:\nattached"));
        assert!(!mentions_attachment("Am Montag schrieb Lena:\nAnhang"));
        // Own text before the quote start still counts.
        assert!(mentions_attachment(
            "Hier der Anhang\n\nOn Mon wrote:\nattached"
        ));
    }

    #[test]
    fn debug_redacts_message_content() {
        // RestoredDraft: no recipients, Bcc or body text in Debug output.
        let draft = RestoredDraft {
            account_id: Some(1),
            from: None,
            to: vec!["lena@ferripost.example".to_owned()],
            cc: vec!["cc@ferripost.example".to_owned()],
            bcc: vec!["secret-bcc@ferripost.example".to_owned()],
            subject: "Re: Plan".to_owned(),
            text_body: "Antwort mit geheimem Text".to_owned(),
            html_body: "<p>geheimer HTML-Text</p>".to_owned(),
            encrypt: None,
            attachments: Vec::new(),
        };
        let debug = format!("{draft:?}");
        assert!(
            !debug.contains("lena@ferripost.example"),
            "to leaked: {debug}"
        );
        assert!(
            !debug.contains("cc@ferripost.example"),
            "cc leaked: {debug}"
        );
        assert!(
            !debug.contains("secret-bcc@ferripost.example"),
            "bcc leaked: {debug}"
        );
        assert!(
            !debug.contains("geheimem Text"),
            "text_body leaked: {debug}"
        );
        assert!(
            !debug.contains("geheimer HTML-Text"),
            "html_body leaked: {debug}"
        );
    }
}
