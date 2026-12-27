//! The app as the process that reads one attached file, see `app::file_reader`.

use std::io::Write as _;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const INVOICE: &[u8] = include_bytes!("../../ferripost-search/tests/fixtures/files/invoice.pdf");

/// A short line, a scan, an empty page and a scan that lies on its side.
const SCAN: &[u8] = include_bytes!("../../ferripost-search/tests/fixtures/files/scan.pdf");

fn read(kind: &str, content: &[u8]) -> Output {
    start(&["--read-file", kind], content)
}

fn start(arguments: &[&str], content: &[u8]) -> Output {
    let mut process = Command::new(env!("CARGO_BIN_EXE_ferripost-app"))
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the app starts");
    let mut input = process.stdin.take().expect("input");
    // Fails if the process ends before it has read everything.
    let _ = input.write_all(content);
    drop(input);
    process.wait_with_output().expect("the app ends")
}

/// Also shows that the sandbox on macOS leaves reading possible.
#[test]
fn it_answers_with_the_text_and_opens_no_window() {
    let output = read("pdf", INVOICE);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).expect("text");
    assert!(text.contains("2026-00417"), "{text}");
}

#[test]
fn it_reports_scanned_pages_with_the_text_of_the_others() {
    let output = read("pdf", SCAN);
    assert_eq!(output.status.code(), Some(3));
    let text = String::from_utf8(output.stdout).expect("text");
    assert_eq!(text, "Anschreiben zum Angebot der Terrasse");
}

/// Also shows that the text recognition works in the sandbox.
#[cfg(target_os = "macos")]
#[test]
fn scanned_pages_are_recognised() {
    let output = start(&["--read-scan"], SCAN);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).expect("text");
    assert!(
        text.starts_with("Anschreiben zum Angebot der Terrasse\nKostenvoranschlag"),
        "messages of the system do not get into the text: {text}"
    );
    for part in [
        "KV-83021",
        "M\u{fc}hlenstra\u{df}e 14, 26121 Oldenburg",
        "Pflasterarbeiten",
        "3.780,00",
        "Certificate of Warranty",
        "HX-77204-B",
    ] {
        assert!(text.contains(part), "{part} is missing: {text}");
    }
}

/// There is no text recognition anywhere else, and broken files have no pages.
#[test]
fn a_scan_that_cannot_be_read_gives_no_answer() {
    let mut contents = vec![&b"broken"[..], b""];
    if cfg!(not(target_os = "macos")) {
        contents.push(SCAN);
    }
    for content in contents {
        let output = start(&["--read-scan"], content);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn it_ends_without_an_answer_when_it_cannot_read_the_file() {
    for (kind, content) in [("pdf", &b"broken"[..]), ("video", INVOICE), ("text", b"")] {
        let output = read(kind, content);
        assert_eq!(output.status.code(), Some(1), "{kind}");
        assert!(output.stdout.is_empty(), "{kind}");
        assert!(output.stderr.is_empty(), "{kind}");
    }
}

/// Bad input can bring down the process, but nothing worse, and it ends soon.
#[test]
fn it_survives_or_dies_alone_with_malicious_files() {
    let deep = "<a>".repeat(3_000_000);
    let mut lists = b"%PDF-1.4\n1 0 obj\n".to_vec();
    lists.extend(b"[".repeat(3_000_000));
    for (kind, content) in [("xml", deep.as_bytes()), ("pdf", &lists)] {
        let started = Instant::now();
        let output = read(kind, content);
        assert!(!output.status.success(), "{kind}");
        assert!(output.stdout.is_empty(), "{kind}");
        assert!(started.elapsed() < Duration::from_secs(60), "{kind}");
    }
}

/// A real file with one region after the other destroyed.
#[test]
fn damaged_copies_of_a_real_file_never_hang() {
    for start in (0..INVOICE.len()).step_by(INVOICE.len() / 12) {
        let mut damaged = INVOICE.to_vec();
        let end = damaged.len().min(start + 200);
        for byte in &mut damaged[start..end] {
            *byte ^= 0x15;
        }
        let output = read("pdf", &damaged);
        assert!(output.stderr.is_empty(), "nothing of the file is printed");
    }
}
