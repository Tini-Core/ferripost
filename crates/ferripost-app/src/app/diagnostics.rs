//! How large the database is and how fast it answers (Settings › Help, expert
//! mode). Only numbers and names of queries, never mail.

use std::path::Path;
use std::time::Instant;

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};
use ferripost_db::DbHandle;

use crate::settings_ui::{BenchmarkRowView, DiagnosticsSnapshot};

/// Collects non-sensitive local counters (message count, calendar count, DB size).
pub fn collect_snapshot(db: &DbHandle) -> DiagnosticsSnapshot {
    let (messages, events, db_kb) = db
        .read(|conn| {
            let m: i64 = conn
                .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
                .unwrap_or(0);
            let e: i64 = conn
                .query_row("SELECT count(*) FROM cal_objects", [], |r| r.get(0))
                .unwrap_or(0);
            let pages: i64 = conn
                .query_row("PRAGMA page_count", [], |r| r.get(0))
                .unwrap_or(0);
            let page_sz: i64 = conn
                .query_row("PRAGMA page_size", [], |r| r.get(0))
                .unwrap_or(4096);
            Ok((
                m.max(0) as u64,
                e.max(0) as u64,
                ((pages.max(0) as u64).saturating_mul(page_sz.max(0) as u64)) / 1024,
            ))
        })
        .unwrap_or((0, 0, 0));

    DiagnosticsSnapshot {
        message_count: messages,
        calendar_event_count: events,
        db_size_kb: db_kb,
        benchmark_running: false,
        benchmarks: Vec::new(),
        network: Vec::new(),
    }
}

const BENCHMARKS: &[(StringKey, &str)] = &[
    (
        StringKey::DiagCaseInbox,
        "SELECT thread_key, max(date) FROM messages GROUP BY thread_key ORDER BY 2 DESC LIMIT 50",
    ),
    (
        StringKey::DiagCaseUnread,
        "SELECT count(*) FROM messages WHERE seen = 0",
    ),
    (
        StringKey::DiagCaseCalendar,
        "SELECT object_id, start_utc FROM cal_instances WHERE start_utc BETWEEN 0 AND 2000000000000 LIMIT 100",
    ),
    (
        StringKey::DiagCaseTasks,
        "SELECT id, title FROM tasks WHERE status = 'open' ORDER BY id DESC LIMIT 50",
    ),
];

/// Runs timed SQLite benchmarks with `EXPLAIN QUERY PLAN` full-scan detection.
pub fn run_sql_benchmarks(db: &DbHandle) -> Vec<BenchmarkRowView> {
    db.read(|conn| {
        let mut results = Vec::with_capacity(BENCHMARKS.len());
        for &(name, sql) in BENCHMARKS {
            let plan_sql = format!("EXPLAIN QUERY PLAN {sql}");
            let full_scan = conn
                .prepare(&plan_sql)
                .and_then(|mut s| {
                    let rows = s
                        .query_map([], |r| r.get::<_, String>(3))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok(rows.iter().any(|detail| {
                        detail.starts_with("SCAN ") && !detail.contains("USING INDEX")
                    }))
                })
                .unwrap_or(false);

            let t0 = Instant::now();
            if let Ok(mut stmt) = conn.prepare(sql) {
                let _ = stmt.query_map([], |_| Ok(())).map(|rows| rows.count());
            }
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
            results.push(BenchmarkRowView {
                name,
                elapsed_ms,
                full_scan,
            });
        }
        Ok(results)
    })
    .unwrap_or_default()
}

/// Writes the numbers to `path`, after measuring if that did not happen yet.
pub fn export(
    db: &DbHandle,
    mut snapshot: DiagnosticsSnapshot,
    path: &Path,
) -> std::io::Result<()> {
    if snapshot.benchmarks.is_empty() {
        snapshot.benchmarks = run_sql_benchmarks(db);
    }
    let report = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "db_size_kb": snapshot.db_size_kb,
        "message_count": snapshot.message_count,
        "calendar_event_count": snapshot.calendar_event_count,
        "benchmarks": snapshot.benchmarks.iter().map(|row| serde_json::json!({
            "name": t(Language::En, row.name),
            "elapsed_ms": row.elapsed_ms,
            "full_scan": row.full_scan,
        })).collect::<Vec<_>>(),
    });
    std::fs::write(path, serde_json::to_vec_pretty(&report)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_benchmark_fits_the_current_tables() {
        let db = DbHandle::open_in_memory().expect("db");
        db.read(|conn| {
            for (_, sql) in BENCHMARKS {
                conn.prepare(sql)?;
            }
            Ok(())
        })
        .expect("a statement names a column that does not exist");
    }
}
