//! Font families and type sizes.
//!
//! All UI text uses the system face. Reading text (subject, mail, editor) uses
//! a serif in the Paper theme only, where key hints are set in a typewriter
//! face as well. Sizes are relative to the root font size, which the shell sets
//! from the text size setting, so no view may set a size in fixed pixels.

use crate::theme::Theme;
use gpui::{App, SharedString, Styled, rems};
use std::borrow::Cow;

/// The root font size at text-size scale 1.
pub const ROOT_FONT_SIZE: f32 = 16.;

/// The system UI face. Linux is only used for development and visual tests.
#[cfg(target_os = "macos")]
pub const UI_FONT: &str = ".SystemUIFont";
#[cfg(not(target_os = "macos"))]
pub const UI_FONT: &str = "Inter";

/// Code blocks, headers and fingerprints.
#[cfg(target_os = "macos")]
pub const CODE_FONT: &str = "Menlo";
#[cfg(not(target_os = "macos"))]
pub const CODE_FONT: &str = TYPEWRITER_FONT;

/// The editor and plain mail text, like the font that recipients see.
#[cfg(target_os = "macos")]
pub const LETTER_FONT: &str = "Arial";
#[cfg(not(target_os = "macos"))]
pub const LETTER_FONT: &str = "Liberation Sans";

const SERIF_FONT: &str = "Newsreader";
const TYPEWRITER_FONT: &str = "IBM Plex Mono";

/// The face for reading text: subjects, mail and long answers.
pub fn reading_font(theme: Theme) -> SharedString {
    match theme {
        Theme::Paper => SERIF_FONT.into(),
        _ => UI_FONT.into(),
    }
}

/// The face for key hints.
pub fn kbd_font(theme: Theme) -> SharedString {
    match theme {
        Theme::Paper => TYPEWRITER_FONT.into(),
        _ => UI_FONT.into(),
    }
}

/// Registers the bundled faces. Without them the app still works, with the
/// system fallback in the Paper theme.
pub fn load_fonts(cx: &App) {
    let fonts = [
        include_bytes!("../../../resources/fonts/Newsreader-400.ttf").as_slice(),
        include_bytes!("../../../resources/fonts/Newsreader-400-italic.ttf"),
        include_bytes!("../../../resources/fonts/Newsreader-500.ttf"),
        include_bytes!("../../../resources/fonts/Newsreader-500-italic.ttf"),
        include_bytes!("../../../resources/fonts/Newsreader-600.ttf"),
        include_bytes!("../../../resources/fonts/Newsreader-600-italic.ttf"),
        include_bytes!("../../../resources/fonts/IBMPlexMono-400.ttf"),
        include_bytes!("../../../resources/fonts/IBMPlexMono-500.ttf"),
        include_bytes!("../../../resources/fonts/IBMPlexMono-600.ttf"),
    ];
    if let Err(error) = cx
        .text_system()
        .add_fonts(fonts.map(Cow::Borrowed).to_vec())
    {
        eprintln!("bundled fonts unavailable: {error}");
    }
}

/// The type scale. 12 px is the smallest size of any text.
pub trait TypeScale: Styled + Sized {
    /// The line height a font asks for itself, for single lines and headings.
    /// Running text keeps the 1.5 of the window.
    fn line_tight(self) -> Self {
        self.line_height(gpui::relative(1.21))
    }

    /// One line that ends in "…" when it does not fit. GPUI measures text with
    /// `whitespace_nowrap` only once, before the width is known, so its own
    /// `truncate` cuts the text without the dots.
    fn one_line(self) -> Self {
        self.overflow_hidden()
            .whitespace_normal()
            .line_clamp(1)
            .text_ellipsis()
    }

    /// 12 px: labels, meta information, chips.
    fn fs_xs(self) -> Self {
        self.text_size(rems(12. / ROOT_FONT_SIZE))
    }
    /// 13 px: secondary UI text.
    fn fs_sm(self) -> Self {
        self.text_size(rems(13. / ROOT_FONT_SIZE))
    }
    /// 14 px: UI text, list rows.
    fn fs_md(self) -> Self {
        self.text_size(rems(14. / ROOT_FONT_SIZE))
    }
    /// 15 px: reading text, headings in panes.
    fn fs_base(self) -> Self {
        self.text_size(rems(15. / ROOT_FONT_SIZE))
    }
    /// 17 px: pane titles.
    fn fs_lg(self) -> Self {
        self.text_size(rems(17. / ROOT_FONT_SIZE))
    }
    /// 21 px: subjects and sheet titles.
    fn fs_xl(self) -> Self {
        self.text_size(rems(21. / ROOT_FONT_SIZE))
    }
    /// 24 px: page titles.
    fn fs_2xl(self) -> Self {
        self.text_size(rems(24. / ROOT_FONT_SIZE))
    }
}

impl<T: Styled> TypeScale for T {}
