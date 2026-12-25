//! Text of Office and OpenDocument files: ZIP archives with XML inside.

use std::borrow::Cow;
use std::io::{Cursor, Read as _};

use ferripost_core::FileKind;
use roxmltree::{Document, Node};
use zip::ZipArchive;

use super::Text;

/// A larger part inside of an archive is not text that someone wrote.
const MAX_PART_BYTES: u64 = 32 * 1024 * 1024;

pub(super) fn read(kind: FileKind, content: &[u8], text: &mut Text) -> Option<()> {
    let mut archive = ZipArchive::new(Cursor::new(content)).ok()?;
    let mut parts: Vec<String> = archive
        .file_names()
        .filter_map(Result::ok)
        .filter(|name| holds_text(kind, name))
        .map(Cow::into_owned)
        .collect();
    // Slide 2 comes before slide 10.
    parts.sort_by(|a, b| (a.len(), a).cmp(&(b.len(), b)));
    for part in parts {
        if text.is_full() {
            break;
        }
        let Ok(file) = archive.by_name(&part) else {
            continue;
        };
        let mut xml = String::new();
        if file.take(MAX_PART_BYTES).read_to_string(&mut xml).is_err() {
            continue;
        }
        if let Ok(document) = Document::parse(&xml) {
            read_part(kind, &document, text);
        }
    }
    Some(())
}

/// Whether a file inside of the archive holds what the reader of it sees.
fn holds_text(kind: FileKind, part: &str) -> bool {
    let (folder, names): (&str, &[&str]) = match kind {
        FileKind::Word => (
            "word/",
            &["document", "header", "footer", "footnotes", "endnotes"],
        ),
        FileKind::Sheet => ("xl/", &["workbook", "sharedStrings", "worksheets/sheet"]),
        FileKind::Slides => ("ppt/", &["slides/slide", "notesSlides/notesSlide"]),
        _ => ("", &["content"]),
    };
    part.strip_suffix(".xml")
        .and_then(|part| part.strip_prefix(folder))
        .is_some_and(|part| {
            let name = part.trim_end_matches(|letter: char| letter.is_ascii_digit());
            names.contains(&name)
        })
}

fn read_part(kind: FileKind, document: &Document<'_>, text: &mut Text) {
    for node in document.descendants() {
        if node.is_text() {
            if is_visible(kind, node) {
                text.push(node.text().unwrap_or_default());
            }
            continue;
        }
        match node.tag_name().name() {
            // Paragraphs, headings, line breaks, cells and table rows. Text
            // between two of them is one word even if its format changes.
            "p" | "h" | "br" | "si" | "c" | "tc" | "table-cell" => text.push("\n"),
            "tab" | "s" | "line-break" => text.push(" "),
            // The names of the sheets.
            "sheet" => {
                text.push(node.attribute("name").unwrap_or_default());
                text.push("\n");
            }
            _ => {}
        }
    }
}

fn is_visible(kind: FileKind, node: Node<'_, '_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match (kind, parent.tag_name().name()) {
        (FileKind::OpenDocument, _) => node
            .ancestors()
            .any(|above| matches!(above.tag_name().name(), "p" | "h")),
        (_, "t") => true,
        // A number in a cell, but not one that stands for a shared text.
        (FileKind::Sheet, "v") => parent
            .parent()
            .is_some_and(|cell| cell.attribute("t") != Some("s")),
        _ => false,
    }
}
