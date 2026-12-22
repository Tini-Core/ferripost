//! Native GPUI mail composer.
//!
//! Keep attachments as file references and dictation audio as raw bytes to avoid
//! base64 copies.

pub mod attachments;
pub mod compose_sheet;
pub mod dictation_strip;
pub mod encryption_toggle;
pub mod ferris_bar;
pub mod from_picker;
pub mod outgoing;
pub mod parts;
pub mod recipient_input;
pub mod reply_card;
pub mod reply_logic;
pub mod rich_document;
pub mod rich_editor;
pub mod rich_html;
pub mod send_state;
pub mod signature_view;
pub mod spell;

#[cfg(test)]
mod compose_sheet_tests;

pub use attachments::{
    AddRejection, AttachmentSlots, AttachmentSource, FitResult, MAX_OUTGOING_ATTACHMENT_BYTES,
    MAX_OUTGOING_ATTACHMENTS, NEW_MESSAGE_SLOT, OutgoingAttachment,
};
pub use compose_sheet::{ComposeSheet, ComposeSheetEvent, RecipientField};
pub use dictation_strip::{
    DictationAudio, DictationEvent, DictationState, DictationStrip, TranscriptSkeleton,
    append_transcription, estimate_transcript_skeleton,
};
pub use encryption_toggle::{
    EncryptionToggle, EncryptionToggleState, PlannedSecurity, RecipientKeyPlan,
    encryption_toggle_state,
};
pub use ferris_bar::{
    FerrisBar, FerrisBarEvent, FerrisNoteStore, FerrisVariant, NEW_NOTE_SLOT, is_note_unused,
    nudge_note_slot, reply_note_slot,
};
pub use from_picker::{
    AccountSummary, AutoSwitchPlan, FROM_AUTOPILOT_NOTE_MS, FromAccountPicker, plan_auto_switch,
};
pub use outgoing::{
    OutgoingDraft, SendBlocker, build_bodies, sanitize_outgoing_html, warning_text,
};
pub use recipient_input::{
    AddressQuality, RecipientChip, RecipientInput, classify_address, is_chippable_address,
    is_doubtful_address, parse_addresses,
};
pub use reply_card::{ReplyCardEvent, ReplyComposerCard, ReplyMode};
pub use reply_logic::{
    ForwardMessage, ReplyMessage, ReplyRecipients, ReplyScope, compute_reply_recipients,
    drop_recipients, forward_body, forward_subject, html_to_plain_text, merge_recipient_fields,
};
pub use rich_document::{FontSizeStep, Format, RichDocument, TextRun};
pub use rich_editor::RichEditorView;
pub use rich_html::{escape_html, safe_href};
pub use send_state::{
    CancelResult, ComposerPhase, EchoState, ErrorRecovery, PendingSend, RestoredDraft,
    SendQueueState, SentEcho, SentListItem, StagedArchive, UNDO_SEND_DEFAULT_SECS,
    UNDO_SEND_MAX_SECS, echo_confirmed_by, mentions_attachment, undo_send_window,
};
pub use signature_view::{
    SignatureBlock, SignatureConfig, SignatureContent, SignatureImage, SignatureImagePos,
    SignatureImageShape, append_signature_text, render_signature_text,
};
pub use spell::{SpellChecker, SpellMark, SpellSession, strip_german_clitic, tokenize_words};

use crate::theme::{Mode, Palette, Theme};
use ferripost_core::Language;
use ferripost_core::i18n::{self, StringKey};

/// Everything a composer view needs from the surrounding shell: the active
/// theme palette and the UI language. Constructed explicitly so headless
/// tests can render every view in any theme.
#[derive(Clone, Copy, Debug)]
pub struct ComposerEnv {
    pub theme: Theme,
    pub mode: Mode,
    pub language: Language,
}

impl ComposerEnv {
    pub fn new(theme: Theme, mode: Mode, language: Language) -> Self {
        Self {
            theme,
            mode,
            language,
        }
    }

    pub fn palette(&self) -> &'static Palette {
        self.theme.palette(self.mode)
    }

    /// Colors and shapes for the shared controls.
    pub fn look(&self) -> crate::ui_kit::Look {
        crate::ui_kit::Look::new(self.theme, self.palette())
    }

    /// Bilingual UI copy from the shared `ferripost_core::i18n` table.
    pub fn t(&self, key: StringKey) -> &'static str {
        i18n::t(self.language, key)
    }

    /// Bilingual copy for the few labels without a shared string key.
    pub fn label(&self, de: &'static str, en: &'static str) -> &'static str {
        match self.language {
            Language::De => de,
            Language::En => en,
        }
    }
}
