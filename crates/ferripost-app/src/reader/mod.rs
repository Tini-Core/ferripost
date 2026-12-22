//! The GPUI email reading surface, ported from the original renderer

//!
//! * [`quotes`] splits quoted reply history off the actual message text.
//! * [`plain_text`] renders plain-text mails natively with auto-linkified,
//!   phishing-checked links — no web view involved.
//! * [`webview_bridge`] is the hardened HTML mail policy and pipeline:
//!   sanitization via `ferripost_security::MailHtmlSanitizer`, the
//!   `WKContentRuleList` network policy, navigation handling and the
//!   [`webview_bridge::HtmlMailHost`] trait. [`mail_frame_view`] is the GPUI
//!   container (`MailFrameView`) built on that policy. The native macOS
//!   `WKWebView` mounts in the live window after rule compilation. The
//!   headless host exercises the same policy in tests.
//! * [`message_header`], [`header_details`], [`security_banner`] and
//!   [`attachments`] are the per-message building blocks.
//! * [`message_box`] and [`email_sheet`] compose them into the reading sheet.
//! * [`waiting_sheet`], [`task_sheet`] and [`ferris_rail`] are the Paper views.
//!
//! All views are driven by plain data plus a [`ReaderEnv`] (theme, mode,
//! language, clock) so they render deterministically in headless
//! `#[gpui::test]` tests across every theme and mode.

mod attachments;
mod email_sheet;
pub(crate) mod ferris_rail;
mod header_details;
mod mail_frame_view;
mod message_box;
mod message_header;
mod plain_text;
mod quotes;
mod security_banner;
mod sheet_parts;
mod task_sheet;
mod waiting_sheet;
mod webview_bridge;

pub use attachments::*;
pub use email_sheet::*;
pub use ferris_rail::*;
pub use header_details::*;
pub use mail_frame_view::*;
pub use message_box::*;
pub use message_header::*;
pub use plain_text::*;
pub use quotes::*;
pub use security_banner::*;
pub use task_sheet::*;
pub use waiting_sheet::*;
pub use webview_bridge::*;

use std::rc::Rc;

use chrono::{DateTime, Local};
use ferripost_core::Language;
use ferripost_core::i18n::{self, StringKey};
use gpui::{App, Window};

use crate::composer::ComposerEnv;
use crate::theme::{Mode, Palette, Theme};

/// A UI callback taking the window and app context.
pub type WindowHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// A UI callback passing a classified link click to the app.
pub type LinkHandler = Rc<dyn Fn(&LinkClickDecision, &mut Window, &mut App)>;

/// Everything a reader view needs from the shell: which palette to paint
/// with, which language to speak and what "now" is (injectable for tests).
#[derive(Clone, Debug)]
pub struct ReaderEnv {
    pub theme: Theme,
    pub mode: Mode,
    pub lang: Language,
    pub now: DateTime<Local>,
}

impl ReaderEnv {
    pub fn new(theme: Theme, mode: Mode, lang: Language) -> Self {
        Self {
            theme,
            mode,
            lang,
            now: Local::now(),
        }
    }

    pub fn palette(&self) -> &'static Palette {
        self.theme.palette(self.mode)
    }

    pub fn t(&self, key: StringKey) -> &'static str {
        i18n::t(self.lang, key)
    }

    pub fn fmt(&self, key: StringKey, vars: &[(&str, &str)]) -> String {
        i18n::fmt(self.lang, key, vars)
    }

    /// Bilingual copy for the few labels without a shared string key.
    pub fn label(&self, de: &'static str, en: &'static str) -> &'static str {
        match self.lang {
            Language::De => de,
            Language::En => en,
        }
    }

    /// Avatar saturation is 26% in Paper and 52% in other themes.
    pub fn avatar_saturation(&self) -> f32 {
        if self.theme == Theme::Paper {
            0.26
        } else {
            0.52
        }
    }

    /// The composer environment matching this reader environment, so reader
    /// views (waiting sheet, email sheet) can embed composer building blocks
    /// (`RichEditorView`, `FerrisBar`, `DictationStrip`) with the same theme,
    /// mode and language.
    pub fn composer_env(&self) -> ComposerEnv {
        ComposerEnv::new(self.theme, self.mode, self.lang)
    }
}
