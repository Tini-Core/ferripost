//! Text of PDF files.

use std::panic::{AssertUnwindSafe, catch_unwind};

use pdf_oxide::PdfDocument;

use super::Text;

/// Programs that scan often write a line of their own on each page, such as
/// the name of the program. A page with fewer letters may still be a picture.
const MIN_LETTERS: usize = 40;

/// Reads page by page. A page that cannot be read does not keep the others
/// from being found. A file that only forbids changes opens without a password.
///
/// A page with hardly any text is probably a picture. `recognise` gets its
/// place, counted from 0, and may know what stands on it.
pub(super) fn read(
    content: &[u8],
    text: &mut Text,
    mut recognise: impl FnMut(usize) -> Option<String>,
) -> Option<()> {
    let document = PdfDocument::from_bytes(content.to_vec()).ok()?;
    if !document.authenticate(b"").ok()? {
        return None;
    }
    for page in 0..document.page_count().ok()? {
        if text.is_full() {
            break;
        }
        let read = || document.extract_text(page);
        let written = catch_unwind(AssertUnwindSafe(read))
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        text.push(&written);
        text.push("\n");
        let mut letters = written.chars().filter(|letter| letter.is_alphanumeric());
        if letters.nth(MIN_LETTERS - 1).is_none()
            && let Some(recognised) = recognise(page)
        {
            // The picture shows the written lines as well.
            for line in recognised.lines().filter(|line| !written.contains(line)) {
                text.push(line);
                text.push("\n");
            }
        }
    }
    Some(())
}
