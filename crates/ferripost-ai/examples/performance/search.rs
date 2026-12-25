//! How long a search takes, for each way to search.

use std::error::Error;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferripost_core::HybridSearchQuery;
use ferripost_db::DbHandle;
use ferripost_search::{HybridSearchEngine, describe_hits};

use crate::mailbox::{self, MadeUpVectors};

const ROUNDS: usize = 7;

const QUERIES: &[(&str, &str)] = &[
    ("word in most mails", "und"),
    ("frequent word", "rechnung"),
    ("frequent word, typed so far", "rech"),
    ("two frequent words", "rechnung termin"),
    ("five words", "meeting projekt termin rechnung versicherung"),
    ("rare word", "quittungsblock"),
    ("word in one file", "gewindestange"),
    ("rare and frequent, in files", "rechnung gewindestange"),
    ("part of a word", "flächentafel"),
    ("two letters", "re"),
    ("nothing to find", "xylophonquark"),
];

pub fn run(file: &Path, mails: usize) -> Result<(), Box<dyn Error>> {
    eprintln!("Mailbox: {}", file.display());
    let started = Instant::now();
    let db = Arc::new(mailbox::open(file, mails)?);
    eprintln!("ready after {:.0?}", started.elapsed());
    let engine = HybridSearchEngine::new(Arc::clone(&db), None);
    let vector = MadeUpVectors::new().vector(4_242);
    println!(
        "{:<30} {:>9} {:>9} {:>9} {:>5}",
        "search", "first", "median", "slowest", "hits"
    );
    for (name, text) in QUERIES {
        measure(&db, &engine, name, text, None)?;
    }
    for (name, text) in &QUERIES[1..2] {
        measure(
            &db,
            &engine,
            &format!("{name} + meaning"),
            text,
            Some(&vector[..]),
        )?;
    }
    measure(
        &db,
        &engine,
        "only meaning",
        "xylophonquark",
        Some(&vector[..]),
    )?;
    Ok(())
}

fn measure(
    db: &DbHandle,
    engine: &HybridSearchEngine,
    name: &str,
    text: &str,
    vector: Option<&[f32]>,
) -> Result<(), Box<dyn Error>> {
    let query = HybridSearchQuery {
        text: text.to_owned(),
        account: None,
        limit: NonZeroUsize::new(20).ok_or("limit")?,
    };
    let mut found = 0;
    let mut times: Vec<Duration> = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let started = Instant::now();
        let hits = engine.search_blocking(&query, vector)?;
        found = db.read(|conn| Ok(describe_hits(conn, text, &hits)?))?.len();
        times.push(started.elapsed());
    }
    let first = times[0];
    times.sort_unstable();
    println!(
        "{name:<30} {first:>9.1?} {:>9.1?} {:>9.1?} {found:>5}",
        times[ROUNDS / 2],
        times[ROUNDS - 1],
    );
    Ok(())
}
