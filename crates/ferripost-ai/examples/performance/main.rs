//! Measures how fast Ferripost works with a very large mailbox.
//!
//! `cargo run --release -p ferripost-ai --example performance -- search 100000`
//! measures the search, `-- ai` the models on this computer, `-- models` only
//! compares the installed language models, and `-- dictation` writes down
//! sentences that macOS reads aloud, or a recording.

mod ai;
mod dictation;
mod mailbox;
mod models;
mod search;

use std::path::{Path, PathBuf};

fn main() {
    let mut words = std::env::args().skip(1);
    let what = words.next().unwrap_or_default();
    let detail = words.next();
    let mails = detail.as_ref().and_then(|count| count.parse().ok());
    let place = |variable: &str, name: String| {
        std::env::var_os(variable).map_or_else(|| std::env::temp_dir().join(name), PathBuf::from)
    };
    let models = place(
        "FERRIPOST_BENCH_MODELS",
        "ferripost-bench-models".to_owned(),
    );
    let mailbox = |mails: usize| place("FERRIPOST_BENCH_DB", format!("ferripost-bench-{mails}.db"));
    let result = match what.as_str() {
        "search" => {
            let mails = mails.unwrap_or(100_000);
            search::run(&mailbox(mails), mails)
        }
        "models" => {
            let mails = mails.unwrap_or(20_000);
            ai::run(&mailbox(mails), mails, None)
        }
        "ai" => {
            let mails = mails.unwrap_or(20_000);
            ai::run(&mailbox(mails), mails, Some(&models))
        }
        "dictation" => dictation::run(&models, detail.as_deref().map(Path::new)),
        _ => Err("usage: performance search|ai|models [mails] | dictation [recording]".into()),
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
