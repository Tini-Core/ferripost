//! Outgoing draft construction shared by the compose sheet and the reply
//! card.
//!
//! Builds the text/HTML bodies (signature appended exactly once), sanitizes
//! the outgoing HTML fail-closed through `ferripost_security::MailHtmlSanitizer`
//! — never hand-rolled sanitization — and defines the send blockers both
//! composers warn about.

use ferripost_core::i18n::{StringKey, fmt};
use ferripost_core::{AppError, UnusualRecipient};
use ferripost_security::{MailHtmlSanitizer, SanitizeOptions};

use super::ComposerEnv;
use super::attachments::OutgoingAttachment;
use super::encryption_toggle::PlannedSecurity;
use super::signature_view::{Signature, append_signature_text};

/// Why a send was held back (the warning the composers show).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SendBlocker {
    NoRecipient,
    HalfTypedAddress,
    StillWriting,
    EmptyText,
    EmptySubject,
    AttachmentMentioned,
    UnusedFerrisNote,
    /// The mail was written as an address that is no longer set up. This one
    /// took its place.
    OtherSender(String),
    /// Probably not who the mail is meant for.
    UnusualRecipient(UnusualRecipient),
    /// Placeholders that nobody filled in, as they stand in the mail.
    OpenPlaceholders(Vec<String>),
    EncryptionBlocked,
    AttachmentTooMany,
    AttachmentTooLarge,
    SendFailed,
    DeliveryUnavailable,
}

impl SendBlocker {
    /// Whether the user may send the mail all the same.
    pub fn is_question(&self) -> bool {
        matches!(
            self,
            Self::EmptyText
                | Self::EmptySubject
                | Self::AttachmentMentioned
                | Self::UnusedFerrisNote
                | Self::OtherSender(_)
                | Self::UnusualRecipient(_)
                | Self::OpenPlaceholders(_)
        )
    }
}

/// A ready-to-send mail (handed to the mail crate by the composition root).
#[derive(Clone, Debug, PartialEq)]
pub struct OutgoingDraft {
    pub account_id: Option<i64>,
    pub from_addr: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub text_body: String,
    /// Safe-subset HTML, sanitized fail-closed through `MailHtmlSanitizer`.
    pub html_body: String,
    /// The text as typed, without signature.
    pub typed_text: String,
    pub typed_html: String,
    pub attachments: Vec<OutgoingAttachment>,
    pub planned_security: PlannedSecurity,
    pub encrypt: Option<bool>,
    /// Reply context (set by the reply card).
    pub thread_key: Option<String>,
    pub reply_to_message_id: Option<i64>,
    /// When it goes out. `None` means now.
    pub send_at: Option<i64>,
}

/// The bilingual warning text for a send blocker.
pub fn warning_text(env: &ComposerEnv, blocker: &SendBlocker) -> String {
    let ask = |question| format!("{} {}", env.t(question), env.t(StringKey::ComposeAskAgain));
    match blocker {
        SendBlocker::NoRecipient => env.t(StringKey::ToastNoRecipient).to_owned(),
        SendBlocker::HalfTypedAddress => env.t(StringKey::ComposeHalfTyped).to_owned(),
        SendBlocker::StillWriting => env.t(StringKey::ComposeStillWriting).to_owned(),
        SendBlocker::EmptyText => ask(StringKey::ComposeEmptyText),
        SendBlocker::EmptySubject => ask(StringKey::ComposeEmptySubject),
        SendBlocker::AttachmentMentioned => ask(StringKey::ComposeForgotAttachment),
        SendBlocker::UnusedFerrisNote => env.t(StringKey::ComposeUnusedNote).to_owned(),
        SendBlocker::OtherSender(now) => {
            let text = fmt(
                env.language,
                StringKey::ComposeOtherSender,
                &[("addr", now)],
            );
            format!("{text} {}", env.t(StringKey::ComposeAskAgain))
        }
        SendBlocker::UnusualRecipient(found) => {
            let (key, other) = match found {
                UnusualRecipient::LooksLike { known, .. } => (StringKey::ComposeLooksLike, known),
                UnusualRecipient::NewTogether { company, .. } => {
                    (StringKey::ComposeNewTogether, company)
                }
                UnusualRecipient::LeavesCompany { company, .. } => {
                    (StringKey::ComposeLeavesCompany, company)
                }
            };
            let addresses = found.addresses().join(", ");
            let text = fmt(env.language, key, &[("addr", &addresses), ("other", other)]);
            format!("{text} {}", env.t(StringKey::ComposeAskAgain))
        }
        SendBlocker::OpenPlaceholders(gaps) => {
            let gaps = gaps.join(", ");
            let text = fmt(env.language, StringKey::ComposeOpenGaps, &[("gaps", &gaps)]);
            format!("{text} {}", env.t(StringKey::ComposeAskAgain))
        }
        SendBlocker::EncryptionBlocked => env.t(StringKey::PgpComposeBlocked).to_owned(),
        SendBlocker::AttachmentTooMany => env.t(StringKey::ComposeTooManyFiles).to_owned(),
        SendBlocker::AttachmentTooLarge => env.t(StringKey::ComposeTooLarge).to_owned(),
        SendBlocker::DeliveryUnavailable => env.t(StringKey::ComposeNoDelivery).to_owned(),
        SendBlocker::SendFailed => env.t(StringKey::ComposeNotPrepared).to_owned(),
    }
}

/// Appends the signature to the plain text and the safe HTML bodies exactly
/// once (port of `appendSignatureText` + the composer's HTML alternative).
pub fn build_bodies(text: &str, html: &str, signature: Option<&Signature>) -> (String, String) {
    let Some(signature) = signature else {
        return (text.to_owned(), html.to_owned());
    };
    (
        append_signature_text(text, &signature.text()),
        format!("{html}{}", signature.html()),
    )
}

/// Sanitizes the outgoing HTML alternative fail-closed. The input is the
/// minimal safe subset from `RichDocument::to_safe_html`; the sanitizer is
/// the last gate before the mail crate sees it. Only an own signature can hold
/// images from a server, and the user put them there.
pub fn sanitize_outgoing_html(html: &str) -> Result<String, AppError> {
    let options = SanitizeOptions {
        remote_images_allowed: true,
        ..SanitizeOptions::default()
    };
    Ok(MailHtmlSanitizer::new()
        .sanitize_with_options(html, &options)?
        .html)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;

    fn signature(config: &str) -> Signature {
        Signature::new(ferripost_core::parse_signature_config(config).expect("config"))
    }

    #[test]
    fn a_built_signature_keeps_its_look_without_an_image() {
        let built = signature(
            r##"{"blocks":["name"],"values":{"name":"Lena"},"design":"accent","accent":"#1f5f6b"}"##,
        );
        let (text, html) = build_bodies("Hallo", "<p>Hallo</p>", Some(&built));
        assert_eq!(text, "Hallo\n\nLena");
        let sent = sanitize_outgoing_html(&html).expect("safe");
        for part in [
            "<p>Hallo</p>",
            "border-left:3px solid #1f5f6b",
            "font-weight:600",
        ] {
            assert!(sent.contains(part), "{part} is missing in {sent}");
        }
        // Without a signature the bodies pass through unchanged.
        let (text, html) = build_bodies("Hallo", "<p>Hallo</p>", None);
        assert_eq!((text.as_str(), html.as_str()), ("Hallo", "<p>Hallo</p>"));
    }

    #[test]
    fn an_own_signature_goes_out_with_its_images() {
        let own = signature(
            r#"{"mode":"own","own":"<b>Lena</b><img src=\"https://lena.example/logo.png\">"}"#,
        );
        let (text, html) = build_bodies("Hallo", "<p>Hallo</p>", Some(&own));
        assert_eq!(text, "Hallo\n\nLena");
        let sent = sanitize_outgoing_html(&html).expect("safe");
        assert!(sent.contains("<b>Lena</b>"));
        assert!(
            sent.contains("src=\"https://lena.example/logo.png\""),
            "{sent}"
        );
    }

    #[test]
    fn sanitizer_keeps_the_safe_subset_and_drops_active_content() {
        let safe = "<p><b>fett</b> <a href=\"https://ferripost.example\">Link</a></p>";
        let cleaned = sanitize_outgoing_html(safe).expect("safe subset sanitizes");
        assert!(cleaned.contains("<b>fett</b>"));
        assert!(cleaned.contains("https://ferripost.example"));
        // Active content never survives, even if it reached the serializer.
        let evil = "<p>hi</p><script>alert(1)</script>";
        let cleaned = sanitize_outgoing_html(evil).expect("sanitizes");
        assert!(!cleaned.contains("script"));
        assert!(!cleaned.contains("alert"));
    }

    #[test]
    fn warning_texts_are_bilingual() {
        let en = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::En);
        let de = ComposerEnv::new(Theme::Ferripost, Mode::Light, Language::De);
        assert_eq!(
            warning_text(&en, &SendBlocker::NoRecipient),
            "Add at least one recipient"
        );
        assert_eq!(
            warning_text(&de, &SendBlocker::NoRecipient),
            "Gib mindestens einen Empfänger an"
        );
        assert!(warning_text(&en, &SendBlocker::AttachmentMentioned).contains("attachment"));
    }

    #[test]
    fn the_image_of_a_signature_survives_the_check_before_sending() {
        let config = r##"{"blocks":["name"],"values":{"name":"Lena"},"img":true,
            "imgData":"data:image/png;base64,iVBORw0KGgo=","imgShape":"rect",
            "imgWidth":400,"imgHeight":100,"imgPadding":4,"imgBackground":"#F4F1EA"}"##;
        let (_, html) = build_bodies("Hallo", "<p>Hallo</p>", Some(&signature(config)));
        let sent = sanitize_outgoing_html(&html).expect("safe");
        for part in [
            "src=\"data:image/png;base64,iVBORw0KGgo=\"",
            "width=\"180\"",
            "height=\"51\"",
            "border-radius:0",
            "background:#F4F1EA",
            "Lena",
        ] {
            assert!(sent.contains(part), "{part} is missing in {sent}");
        }
    }
}
