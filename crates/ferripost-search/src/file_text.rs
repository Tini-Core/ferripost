//! The text of attached files, for the search.
//!
//! The files come from strangers, and the libraries that open them can panic,
//! overflow the stack or use up the memory on a broken one. So only the process
//! that is made for it may call [`file_text`] and [`scan_text`], never the app
//! itself.

mod office;
mod pdf;

use ferripost_core::FileKind;
use ferripost_db::repos::html_to_text;
use unicode_normalization::UnicodeNormalization as _;

/// Only so much of a file can be found: about 100 full pages.
pub const MAX_TEXT_CHARS: usize = 300_000;

/// What a file says.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FileText {
    /// Empty when the file holds no text.
    pub text: String,
    /// Some pages have hardly any text and may be scanned, see [`scan_text`].
    pub may_be_scanned: bool,
}

/// The readable text of a file. `None` when it is broken or needs a password.
pub fn file_text(kind: FileKind, content: &[u8]) -> Option<FileText> {
    let mut may_be_scanned = false;
    let mut text = Text::default();
    match kind {
        FileKind::Pdf => pdf::read(content, &mut text, |_| {
            may_be_scanned = true;
            None
        })?,
        FileKind::Word | FileKind::Sheet | FileKind::Slides | FileKind::OpenDocument => {
            office::read(kind, content, &mut text)?;
        }
        FileKind::Xml => {
            let source = decode_text(content);
            let document = roxmltree::Document::parse(&source).ok()?;
            for node in document.descendants().filter(roxmltree::Node::is_text) {
                text.push(node.text().unwrap_or_default());
                text.push("\n");
            }
        }
        FileKind::Html => text.push(&html_to_text(&decode_text(content))),
        FileKind::Text => text.push(&decode_text(content)),
    }
    Some(FileText {
        text: text.finish(),
        may_be_scanned,
    })
}

/// The text of a PDF file with scanned pages. `recognise` reads the picture of
/// one page, counted from 0.
pub fn scan_text(content: &[u8], recognise: impl FnMut(usize) -> Option<String>) -> Option<String> {
    let mut text = Text::default();
    pdf::read(content, &mut text, recognise)?;
    Some(text.finish())
}

/// UTF-8 or UTF-16 by its mark, or else the encoding of old Windows programs.
pub fn decode_text(content: &[u8]) -> String {
    if let Some((encoding, _)) = encoding_rs::Encoding::for_bom(content) {
        return encoding.decode(content).0.into_owned();
    }
    match std::str::from_utf8(content) {
        Ok(text) => text.to_owned(),
        Err(_) => encoding_rs::WINDOWS_1252.decode(content).0.into_owned(),
    }
}

/// Text that is being read, up to a limit.
#[derive(Default)]
struct Text {
    raw: String,
    chars: usize,
}

impl Text {
    fn is_full(&self) -> bool {
        self.chars >= MAX_TEXT_CHARS
    }

    fn push(&mut self, part: &str) {
        for letter in part.chars().take(MAX_TEXT_CHARS - self.chars) {
            self.raw.push(letter);
            self.chars += 1;
        }
    }

    /// Joins words that a line end cut in two, takes joined letters such as
    /// "\u{fb01}" apart and removes empty space.
    fn finish(self) -> String {
        let mut text = String::with_capacity(self.raw.len());
        for line in self.raw.lines() {
            let line = line
                .nfkc()
                .filter(|letter| *letter != '\u{ad}')
                .map(|letter| if letter.is_control() { ' ' } else { letter })
                .collect::<String>();
            let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
            if line.is_empty() {
                continue;
            }
            let cut = text
                .strip_suffix('-')
                .is_some_and(|before| before.ends_with(char::is_lowercase))
                && line.starts_with(char::is_lowercase);
            if cut {
                text.pop();
            } else if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&line);
        }
        text
    }
}

#[cfg(test)]
mod tests;
