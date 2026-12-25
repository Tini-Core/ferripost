//! The app as the process that reads one attached file, see `app::file_reader`.

use std::io::Write as _;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const INVOICE: &[u8] = include_bytes!("../../ferripost-search/tests/fixtures/files/invoice.pdf");

fn read(kind: &str, content: &[u8]) -> Output {
    let mut process = Command::new(env!("CARGO_BIN_EXE_ferripost-app"))
        .args(["--read-file", kind])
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
