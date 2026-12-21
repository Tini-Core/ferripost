//! Local diagnostics snapshot, SQLite EXPLAIN QUERY PLAN benchmark runner,
//! and scrubbed diagnostics report export (Settings › Help, expert mode).

use std::time::Instant;

use ferripost_db::DbHandle;

use crate::settings_ui::{BenchmarkRowView, DiagnosticsSnapshot};

/// Collects non-sensitive local counters (message count, calendar count, DB size).
pub fn collect_snapshot(db: &DbHandle, enabled: bool) -> DiagnosticsSnapshot {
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
        enabled,
        rss_mb: 0,
        message_count: messages,
        calendar_event_count: events,
        db_size_kb: db_kb,
        sample_count: if enabled { 1 } else { 0 },
        benchmark_running: false,
        benchmarks: Vec::new(),
        status_note: None,
        network: Vec::new(),
    }
}

/// Runs timed SQLite benchmarks with `EXPLAIN QUERY PLAN` full-scan detection.
pub fn run_sql_benchmarks(db: &DbHandle) -> Vec<BenchmarkRowView> {
    let cases: &[(&str, &str)] = &[
        (
            "Inbox thread slice (50)",
            "SELECT thread_key, max(date) FROM messages GROUP BY thread_key ORDER BY 2 DESC LIMIT 50",
        ),
        (
            "Unread count",
            "SELECT count(*) FROM messages WHERE is_read = 0",
        ),
        (
            "Calendar window",
            "SELECT object_id, start_utc FROM cal_instances WHERE start_utc BETWEEN 0 AND 2000000000000 LIMIT 100",
        ),
        (
            "Open tasks",
            "SELECT id, title FROM tasks WHERE status = 'open' ORDER BY id DESC LIMIT 50",
        ),
    ];

    db.read(|conn| {
        let mut results = Vec::with_capacity(cases.len());
        for &(name, sql) in cases {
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
                name: name.to_owned(),
                elapsed_ms,
                full_scan,
            });
        }
        Ok(results)
    })
    .unwrap_or_default()
}

/// Exports a scrubbed JSON diagnostics bundle into the app data directory
/// (never contains mail bodies, subjects, addresses, or secrets).
pub fn export_scrubbed_report(
    db: &DbHandle,
    snapshot: &DiagnosticsSnapshot,
    with_benchmark: bool,
) -> Result<std::path::PathBuf, String> {
    let benchmarks = if with_benchmark && snapshot.benchmarks.is_empty() {
        run_sql_benchmarks(db)
    } else {
        snapshot.benchmarks.clone()
    };
    let report = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "db_size_kb": snapshot.db_size_kb,
        "message_count": snapshot.message_count,
        "calendar_event_count": snapshot.calendar_event_count,
        "diagnostics_enabled": snapshot.enabled,
        "benchmarks": benchmarks.iter().map(|b| serde_json::json!({
            "name": b.name,
            "elapsed_ms": b.elapsed_ms,
            "full_scan": b.full_scan,
        })).collect::<Vec<_>>(),
    });
    let dir = std::env::temp_dir().join("ferripost-diagnostics");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let ts = chrono::Local::now().timestamp();
    let path = dir.join(format!("ferripost-diagnostics-{ts}.json"));
    let body = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    std::fs::write(&path, body).map_err(|e| e.to_string())?;
    Ok(path)
}
