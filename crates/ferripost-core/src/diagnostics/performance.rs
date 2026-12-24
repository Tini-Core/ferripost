//! The one place where the whole app reports how long something took.
//!
//! Everything stays on this device. An operation is a fixed name from the code,
//! never the name of a folder, an account or a person.

use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::budgets::{Budgets, Pool};
use super::timings::{Timings, is_plain_query};

/// All measurements of this run.
#[derive(Debug)]
pub struct Performance {
    pub timings: Timings,
    pub budgets: Budgets,
}

impl Performance {
    /// Forgets all measurements, also those of earlier launches.
    pub fn clear(&mut self) {
        let now = now_ms();
        self.timings.clear(now);
        self.budgets.clear(now);
    }
}

static STORE: LazyLock<Mutex<Performance>> = LazyLock::new(|| {
    Mutex::new(Performance {
        timings: Timings::new(now_ms()),
        budgets: Budgets::default(),
    })
});
/// Syncs, AI jobs and the like that run right now.
static WORKING: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static CAPTURED: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(0))
}

/// Reads or changes the measurements. Keep it short, because everyone who
/// measures waits meanwhile.
pub fn performance<T>(f: impl FnOnce(&mut Performance) -> T) -> T {
    f(&mut STORE.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Reports a time that also counts for a budget.
pub fn record_pool(pool: Pool, took: Duration) {
    let busy = is_working();
    performance(|p| {
        p.timings.operation(pool.operation(), took, now_ms());
        p.budgets.add(pool, took, busy);
    });
}

/// Measures from now until it is dropped.
#[must_use = "it measures until it is dropped"]
pub struct Span {
    name: &'static str,
    started: Instant,
}

pub fn span(name: &'static str) -> Span {
    Span {
        name,
        started: Instant::now(),
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let took = self.started.elapsed();
        performance(|p| p.timings.operation(self.name, took, now_ms()));
    }
}

/// Like [`Span`], for sync and AI in the background. While one exists, a click
/// counts as made under load.
#[must_use = "it measures until it is dropped"]
pub struct Work {
    _span: Span,
}

pub fn work(name: &'static str) -> Work {
    WORKING.fetch_add(1, Ordering::Relaxed);
    Work { _span: span(name) }
}

impl Drop for Work {
    fn drop(&mut self) {
        WORKING.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Whether the app syncs or uses AI right now.
pub fn is_working() -> bool {
    WORKING.load(Ordering::Relaxed) > 0
}

/// Called by the database after every statement.
pub fn record_query(sql: &str, took: Duration) {
    CAPTURED.with_borrow_mut(|captured| {
        // Full-text search reads its own tables with statements of its own.
        if let Some(captured) = captured
            && is_plain_query(sql)
            && !sql.contains("'main'.")
        {
            captured.push(sql.to_owned());
        }
    });
    performance(|p| p.timings.query(sql, took, now_ms()));
}

/// Runs `f` and returns the statements that it executed on this thread.
pub fn capture_queries<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
    CAPTURED.set(Some(Vec::new()));
    let result = f();
    (result, CAPTURED.take().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Other tests share the store, so these only look at names of their own.
    fn count(name: &str) -> u64 {
        performance(|p| p.timings.snapshot())
            .operations
            .iter()
            .find(|operation| operation.name == name)
            .map_or(0, |operation| operation.count)
    }

    #[test]
    fn work_counts_as_load_until_it_ends() {
        performance(|p| p.timings.enabled = true);
        let first = work("test.sync");
        let second = work("test.sync");
        drop(first);
        assert!(is_working());
        drop(second);
        assert!(!is_working());
        assert_eq!(count("test.sync"), 2);
    }

    #[test]
    fn only_the_captured_statements_are_returned() {
        record_query("SELECT before", Duration::ZERO);
        let ((), queries) = capture_queries(|| {
            record_query("SELECT ?1", Duration::ZERO);
            record_query("PRAGMA page_size", Duration::ZERO);
            record_query("SELECT block FROM 'main'.'fts_data'", Duration::ZERO);
        });
        record_query("SELECT after", Duration::ZERO);
        assert_eq!(queries, ["SELECT ?1"]);
    }
}
