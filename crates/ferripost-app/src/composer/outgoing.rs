//! Outgoing draft construction shared by the compose sheet and the reply
//! card.
//!
//! Builds the text/HTML bodies (signature appended exactly once), sanitizes
//! the outgoing HTML fail-closed through `ferripost_security::MailHtmlSanitizer`
//! — never hand-rolled sanitization — and defines the send blockers both
//! composers warn about.

use ferripost_core::AppError;
use ferripost_core::i18n::StringKey;
use ferripost_security::{HtmlSanitizer, MailHtmlSanitizer};

use super::ComposerEnv;
use super::attachments::OutgoingAttachment;
use super::encryption_toggle::PlannedSecurity;
use super::rich_html::escape_html;
use super::signature_view::{SignatureConfig, append_signature_text, render_signature_text};

/// Why a send was held back (the warning the composers show).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SendBlocker {
    NoRecipient,
    HalfTypedAddress,
    StillWriting,
    EmptyText,
    EmptySubject,
    AttachmentMentioned,
    UnusedFerrisNote,
    EncryptionBlocked,
    AttachmentTooMany,
    AttachmentTooLarge,
    SendFailed,
    DeliveryUnavailable,
}

impl SendBlocker {
    /// Whether the user may send the mail all the same.
    pub fn is_question(self) -> bool {
        matches!(
            self,
            Self::EmptyText
                | Self::EmptySubject
                | Self::AttachmentMentioned
                | Self::UnusedFerrisNote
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
}

/// The bilingual warning text for a send blocker.
pub fn warning_text(env: &ComposerEnv, blocker: SendBlocker) -> String {
    let ask = |question| format!("{} {}", env.t(question), env.t(StringKey::ComposeAskAgain));
    match blocker {
        SendBlocker::NoRecipient => env.t(StringKey::ToastNoRecipient).to_owned(),
        SendBlocker::HalfTypedAddress => env.t(StringKey::ComposeHalfTyped).to_owned(),
        SendBlocker::StillWriting => env.t(StringKey::ComposeStillWriting).to_owned(),
        SendBlocker::EmptyText => ask(StringKey::ComposeEmptyText),
        SendBlocker::EmptySubject => ask(StringKey::ComposeEmptySubject),
        SendBlocker::AttachmentMentioned => ask(StringKey::ComposeForgotAttachment),
        SendBlocker::UnusedFerrisNote => env
            .label(
                "Ferris hat eine Notiz, die sie nicht benutzt hat. Erneut senden zum Bestätigen.",
                "Ferris has a note it did not use. Send again to confirm.",
            )
            .to_owned(),
        SendBlocker::EncryptionBlocked => env.t(StringKey::PgpComposeBlocked).to_owned(),
        SendBlocker::AttachmentTooMany => env
            .label(
                "Maximal 20 Anhänge pro E-Mail.",
                "At most 20 attachments per email.",
            )
            .to_owned(),
        SendBlocker::AttachmentTooLarge => env
            .label(
                "Anhänge zusammen maximal 18 MB.",
                "Attachments at most 18 MB total.",
            )
            .to_owned(),
        SendBlocker::DeliveryUnavailable => env
            .label(
                "Versand in dieser Vorschau nicht verfügbar. Die E-Mail wurde nicht gesendet.",
                "Sending is unavailable in this preview. Your email was not sent.",
            )
            .to_owned(),
        SendBlocker::SendFailed => env
            .label(
                "Die E-Mail konnte nicht vorbereitet werden.",
                "The email could not be prepared.",
            )
            .to_owned(),
    }
}

/// Appends the signature to the plain text and the safe HTML bodies exactly
/// once (port of `appendSignatureText` + the composer's HTML alternative).
pub fn build_bodies(
    text: &str,
    html: &str,
    signature: Option<&SignatureConfig>,
) -> (String, String) {
    let Some(signature) = signature else {
        return (text.to_owned(), html.to_owned());
    };
    let signature_text = render_signature_text(signature);
    let text_body = append_signature_text(text, &signature_text);
    let mut html_body = html.to_owned();
    if let Some(img) = signature.image.as_ref().filter(|i| !i.bytes.is_empty()) {
        let core_cfg = ferripost_core::SignatureConfig {
            blocks: signature
                .blocks
                .iter()
                .map(|b| b.key().to_owned())
                .collect(),
            values: signature.values.clone(),
            img: true,
            img_data: Some(ferripost_core::encode_data_uri(&img.mime_type, &img.bytes)),
            img_shape: match img.shape {
                super::signature_view::SignatureImageShape::Circle => {
                    ferripost_core::SignatureImageShape::Circle
                }
                super::signature_view::SignatureImageShape::Rounded => {
                    ferripost_core::SignatureImageShape::Rounded
                }
                super::signature_view::SignatureImageShape::Rect => {
                    ferripost_core::SignatureImageShape::Rect
                }
            },
            img_pos: match img.pos {
                super::signature_view::SignatureImagePos::Left => {
                    ferripost_core::SignatureImagePos::Left
                }
                super::signature_view::SignatureImagePos::Top => {
                    ferripost_core::SignatureImagePos::Top
                }
                super::signature_view::SignatureImagePos::Bottom => {
                    ferripost_core::SignatureImagePos::Bottom
                }
            },
            img_border: img.border,
            img_padding: img.padding,
            img_background: img.background.map(|rgb| format!("#{rgb:06x}")),
            img_width: img.width,
            img_height: img.height,
        };
        let rendered = ferripost_core::render_signature_html(&core_cfg, None);
        if !rendered.is_empty() {
            html_body.push_str(&rendered);
        }
    } else {
        for line in signature_text.lines() {
            html_body.push_str("<p>");
            html_body.push_str(&escape_html(line));
            html_body.push_str("</p>");
        }
    }
    (text_body, html_body)
}

/// Sanitizes the outgoing HTML alternative fail-closed. The input is the
/// minimal safe subset from `RichDocument::to_safe_html`; the sanitizer is
/// the last gate before the mail crate sees it.
pub fn sanitize_outgoing_html(html: &str) -> Result<String, AppError> {
    MailHtmlSanitizer::new().sanitize(html)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::super::signature_view::SignatureBlock;
    use super::*;
    use crate::theme::{Mode, Theme};
    use ferripost_core::Language;

    fn signature() -> SignatureConfig {
        let mut values = BTreeMap::new();
        values.insert("name".to_owned(), "Lena Ferripost".to_owned());
        SignatureConfig {
            blocks: vec![SignatureBlock::Name],
            values,
            image: None,
        }
    }

    #[test]
    fn bodies_append_the_signature_once() {
        let (text, html) = build_bodies("Hallo", "<p>Hallo</p>", Some(&signature()));
        assert_eq!(text, "Hallo\n\nLena Ferripost");
        assert_eq!(html, "<p>Hallo</p><p>Lena Ferripost</p>");
        // Without a signature the bodies pass through unchanged.
        let (text, html) = build_bodies("Hallo", "<p>Hallo</p>", None);
        assert_eq!(text, "Hallo");
        assert_eq!(html, "<p>Hallo</p>");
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
            warning_text(&en, SendBlocker::NoRecipient),
            "Add at least one recipient"
        );
        assert_eq!(
            warning_text(&de, SendBlocker::NoRecipient),
            "Gib mindestens einen Empfänger an"
        );
        assert!(warning_text(&en, SendBlocker::AttachmentMentioned).contains("attachment"));
    }

    #[test]
    fn the_image_of_a_signature_survives_the_check_before_sending() {
        let config = r##"{"blocks":["name"],"values":{"name":"Lena"},"img":true,
            "imgData":"data:image/png;base64,iVBORw0KGgo=","imgShape":"rect",
            "imgWidth":400,"imgHeight":100,"imgPadding":4,"imgBackground":"#F4F1EA"}"##;
        let config = ferripost_core::parse_signature_config(config).expect("config");
        let signature = crate::app::compose_wire::signature_config_to_composer(&config);
        let (_, html) = build_bodies("Hallo", "<p>Hallo</p>", Some(&signature));
        let sent = sanitize_outgoing_html(&html).expect("safe");
        for part in [
            "src=\"data:image/png;base64,iVBORw0KGgo=\"",
            "width=\"180\"",
            "height=\"51\"",
            "border-radius:0",
            "background:#f4f1ea",
            "Lena",
        ] {
            assert!(sent.contains(part), "{part} is missing in {sent}");
        }
    }
}
