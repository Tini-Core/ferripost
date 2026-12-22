//! Measures how fast Ferripost works with a very large mailbox.
//!
//! `cargo run --release -p ferripost-ai --example performance -- search 100000`
//! measures the search, `-- ai` the models on this computer, and `-- models`
//! only compares the installed language models.

mod ai;
mod mailbox;
mod models;
mod search;

use std::path::PathBuf;

fn main() {
    let mut words = std::env::args().skip(1);
    let what = words.next().unwrap_or_default();
    let mails = words.next().and_then(|count| count.parse().ok());
    let place = |variable: &str, name: String| {
        std::env::var_os(variable).map_or_else(|| std::env::temp_dir().join(name), PathBuf::from)
    };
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
            let models = place(
                "FERRIPOST_BENCH_MODELS",
                "ferripost-bench-models".to_owned(),
            );
            ai::run(&mailbox(mails), mails, Some(&models))
        }
        _ => Err("usage: performance search|ai|models [mails]".into()),
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
