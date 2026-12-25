//! Text of PDF files.

use std::panic::{AssertUnwindSafe, catch_unwind};

use pdf_oxide::PdfDocument;

use super::Text;

/// Reads page by page. A page that cannot be read does not keep the others
/// from being found. A file that only forbids changes opens without a password.
pub(super) fn read(content: &[u8], text: &mut Text) -> Option<()> {
    let document = PdfDocument::from_bytes(content.to_vec()).ok()?;
    for page in 0..document.page_count().ok()? {
        if text.is_full() {
            break;
        }
        let read = || document.extract_text(page);
        if let Ok(Ok(page)) = catch_unwind(AssertUnwindSafe(read)) {
            text.push(&page);
            text.push("\n");
        }
    }
    Some(())
}
