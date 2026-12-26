use std::io::{Cursor, Write as _};

use super::*;
use crate::query::fold_for_search;

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("../../tests/fixtures/files/", $name))
    };
}

/// Only the text.
fn file_text(kind: FileKind, content: &[u8]) -> Option<String> {
    super::file_text(kind, content).map(|file| file.text)
}

fn archive(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, content) in parts {
        archive
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .expect("part");
        archive.write_all(content.as_bytes()).expect("content");
    }
    archive.finish().expect("archive").into_inner()
}

#[test]
fn an_invoice_is_read_from_every_kind_of_file() {
    for (kind, content) in [
        (FileKind::Pdf, &fixture!("invoice.pdf")[..]),
        (FileKind::Word, fixture!("invoice.docx")),
        (FileKind::OpenDocument, fixture!("invoice.odt")),
    ] {
        let text = file_text(kind, content).expect("text");
        for part in [
            "2026-00417",
            "M\u{fc}ller & S\u{f6}hne GmbH, Stra\u{df}e 5",
            // Letters that the font joins or moves closer stay in one word.
            "effizient office fluffig",
            "Wintergarten Verglasung",
            "1.234,56 \u{20ac}",
            "DE02 1203 0000 0000 2020 51",
        ] {
            assert!(text.contains(part), "{part} is missing in {kind:?}: {text}");
        }
    }
}

#[test]
fn a_pdf_that_only_forbids_changes_is_read_and_one_with_a_password_is_not() {
    let restricted = file_text(FileKind::Pdf, fixture!("restricted.pdf")).expect("text");
    assert!(restricted.contains("Wintergarten Verglasung"));
    assert_eq!(file_text(FileKind::Pdf, fixture!("password.pdf")), None);
}

#[test]
fn scanned_pages_are_noticed_and_their_text_gets_its_place() {
    let invoice = super::file_text(FileKind::Pdf, fixture!("invoice.pdf")).expect("text");
    assert!(!invoice.may_be_scanned);

    // A short line, a scan, an empty page and another scan.
    let scan = fixture!("scan.pdf");
    let first_look = super::file_text(FileKind::Pdf, scan).expect("text");
    assert_eq!(first_look.text, "Anschreiben zum Angebot der Terrasse");
    assert!(first_look.may_be_scanned);

    let text = scan_text(scan, |page| (page != 2).then(|| format!("Seite {page}")));
    assert_eq!(
        text.as_deref(),
        Some("Anschreiben zum Angebot der Terrasse\nSeite 0\nSeite 1\nSeite 3")
    );
    let whole_page = scan_text(scan, |page| {
        (page == 0).then(|| "Angebot der Terrasse\nStempel".to_owned())
    });
    assert_eq!(
        whole_page.as_deref(),
        Some("Anschreiben zum Angebot der Terrasse\nStempel"),
        "a line that is written on the page does not come twice"
    );
    assert_eq!(scan_text(fixture!("password.pdf"), |_| None), None);
}

#[test]
fn a_table_gives_its_words_and_numbers() {
    let text = file_text(FileKind::Sheet, fixture!("table.xlsx")).expect("text");
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines.contains(&"Wintergarten Verglasung"), "{text}");
    assert!(lines.contains(&"1234.56"), "{text}");
    assert!(
        !lines.contains(&"0"),
        "the number of a shared text is no content: {text}"
    );
}

#[test]
fn slides_are_read_in_order_and_formats_do_not_cut_words() {
    let slide = |text: &str| {
        format!(
            "<p:sld xmlns:p='p' xmlns:a='a'><a:p><a:r><a:t>{text}</a:t></a:r>\
             <a:r><a:t>plan</a:t></a:r></a:p><a:p><a:t>End</a:t></a:p></p:sld>"
        )
    };
    let content = archive(&[
        ("ppt/slides/slide10.xml", &slide("Winter")),
        ("ppt/slides/slide2.xml", &slide("Summer")),
        ("ppt/theme/theme1.xml", &slide("Hidden")),
    ]);
    assert_eq!(
        file_text(FileKind::Slides, &content).as_deref(),
        Some("Summerplan\nEnd\nWinterplan\nEnd")
    );
}

#[test]
fn an_electronic_invoice_and_old_text_files_are_read() {
    let invoice = "<?xml version='1.0'?><i:Invoice xmlns:i='i'><i:ID>RE-77</i:ID>\
                   <i:Name>Stadtwerke</i:Name></i:Invoice>";
    assert_eq!(
        file_text(FileKind::Xml, invoice.as_bytes()).as_deref(),
        Some("RE-77\nStadtwerke")
    );
    assert_eq!(
        file_text(FileKind::Text, b"Gr\xf6\xdfe").as_deref(),
        Some("Gr\u{f6}\u{df}e")
    );
    assert_eq!(
        file_text(FileKind::Text, b"\xff\xfeH\0i\0").as_deref(),
        Some("Hi")
    );
    assert_eq!(
        file_text(FileKind::Html, b"<style>x</style><p>Offer</p>").as_deref(),
        Some("Offer")
    );
}

#[test]
fn words_cut_by_a_line_end_are_joined() {
    let text = "Die Rech-\nnung vom M\u{fc}ll-\nEimer, Nr. 4-\n5 und Auf\u{ad}trag \u{fb01}nal";
    assert_eq!(
        file_text(FileKind::Text, text.as_bytes()).as_deref(),
        Some("Die Rechnung vom M\u{fc}ll-\nEimer, Nr. 4-\n5 und Auftrag final")
    );
}

#[test]
fn a_very_long_text_ends_at_the_limit() {
    let text = file_text(FileKind::Text, "wort ".repeat(MAX_TEXT_CHARS).as_bytes()).expect("text");
    assert!(text.chars().count() <= MAX_TEXT_CHARS);
    assert!(fold_for_search(&text).starts_with("wort"));
}

#[test]
fn broken_files_have_no_text() {
    for kind in [FileKind::Pdf, FileKind::Word, FileKind::Xml] {
        assert_eq!(file_text(kind, b"no such file"), None, "{kind:?}");
        assert_eq!(file_text(kind, b""), None, "{kind:?}");
    }
    let bomb = "<!DOCTYPE a [<!ENTITY b \"bbbb\">]><a>&b;</a>";
    assert_eq!(file_text(FileKind::Xml, bomb.as_bytes()), None);
}
