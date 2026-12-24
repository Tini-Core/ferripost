//! Asks the database what the app asks it every day and takes the time.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::time::Instant;

use ferripost_core::HybridSearchQuery;
use ferripost_core::{Benchmark, BenchmarkCase, QueryPlan, capture_queries, without_values};
use ferripost_db::{DbError, repos};
use rusqlite::{Connection, OptionalExtension};

use super::super::services::LiveAppServices;

const RUNS: usize = 3;
const PAGE: usize = 300;

type Case<'a> = (&'static str, Box<dyn Fn() -> Result<(), DbError> + 'a>);

/// Only reads, so it is safe at any time. It takes as long as the mailbox
/// needs, so not on the main thread.
pub fn run(services: &LiveAppServices) -> Benchmark {
    let db = services.db();
    let read = |read: fn(&Connection) -> Result<(), DbError>| db.read(read);
    let threads = |mailbox| {
        db.read(|conn| {
            let query = repos::ThreadListQuery {
                mailbox,
                limit: PAGE,
                ..Default::default()
            };
            repos::list_threads(conn, &query).map(drop)
        })
    };
    let mut cases: Vec<Case<'_>> = vec![
        (
            "threads.list.inbox(300)",
            Box::new(move || threads(repos::Mailbox::Inbox)),
        ),
        (
            "threads.list.sent(300)",
            Box::new(move || threads(repos::Mailbox::Sent)),
        ),
        (
            "threads.list.spam(300)",
            Box::new(move || threads(repos::Mailbox::Spam)),
        ),
        (
            "threads.mboxCounts",
            Box::new(move || read(|conn| repos::get_mailbox_counts(conn, None).map(drop))),
        ),
        (
            "folders.list",
            Box::new(move || {
                read(|conn| {
                    for account in repos::list_accounts(conn)? {
                        repos::list_folders(conn, account.id)?;
                    }
                    Ok(())
                })
            }),
        ),
    ];
    if let Ok(Some(newest)) = db.read(newest_inbox_thread) {
        cases.push((
            "thread.open(newest inbox)",
            Box::new(move || {
                db.read(|conn| {
                    repos::get_thread_messages(conn, &newest, true, false, true, &[]).map(drop)
                })
            }),
        ));
    }
    cases.push((
        // Fixed words. Without the model, which would measure something else.
        "search.lexical(\"rechnung meeting\")",
        Box::new(|| {
            let query = HybridSearchQuery {
                text: "rechnung meeting".to_owned(),
                account: None,
                limit: NonZeroUsize::MIN.saturating_add(29),
            };
            services
                .search_engine()
                .search_blocking(&query, None)
                .map(drop)
                .map_err(|_| DbError::InvalidInput("search"))
        }),
    ));
    cases.push((
        "tasks.list",
        Box::new(move || {
            read(|conn| repos::list_tasks(conn, repos::TaskStatus::Open, PAGE).map(drop))
        }),
    ));
    cases.push((
        "contacts.suggest",
        Box::new(move || read(|conn| repos::suggest_contacts(conn, "an", 8).map(drop))),
    ));

    let mut statements: BTreeMap<String, Vec<&'static str>> = BTreeMap::new();
    let cases = cases
        .iter()
        .map(|(name, case)| time(name, case, &mut statements))
        .collect();
    let plans = db
        .read(|conn| {
            Ok(statements
                .into_iter()
                .filter_map(|(sql, used_by)| plan(conn, &sql, used_by).ok())
                .collect())
        })
        .unwrap_or_default();
    Benchmark { cases, plans }
}

fn newest_inbox_thread(conn: &Connection) -> Result<Option<String>, DbError> {
    let sql = "SELECT m.thread_key FROM messages m JOIN folders f ON f.id = m.folder_id
               WHERE f.special_use = '\\Inbox' ORDER BY m.date DESC LIMIT 1";
    Ok(conn.query_row(sql, [], |row| row.get(0)).optional()?)
}

fn time(
    name: &'static str,
    case: &dyn Fn() -> Result<(), DbError>,
    statements: &mut BTreeMap<String, Vec<&'static str>>,
) -> BenchmarkCase {
    let mut times = Vec::with_capacity(RUNS);
    let mut count = 0;
    let mut failed = false;
    for _ in 0..RUNS {
        let started = Instant::now();
        let (result, queries) = capture_queries(case);
        times.push(started.elapsed().as_secs_f64() * 1000.);
        failed |= result.is_err();
        count += queries.len();
        for sql in queries {
            let used_by = statements.entry(sql).or_default();
            if !used_by.contains(&name) {
                used_by.push(name);
            }
        }
    }
    times.sort_by(f64::total_cmp);
    BenchmarkCase {
        name,
        median_ms: times[RUNS / 2],
        max_ms: times[RUNS - 1],
        statements: count / RUNS,
        failed,
    }
}

fn plan(
    conn: &Connection,
    sql: &str,
    used_by: Vec<&'static str>,
) -> Result<QueryPlan, rusqlite::Error> {
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
    // The plan does not depend on the values, so none are bound.
    let mut rows = stmt.raw_query();
    let mut steps = Vec::new();
    while let Some(row) = rows.next()? {
        steps.push(row.get::<_, String>("detail")?);
    }
    Ok(QueryPlan {
        sql: without_values(sql),
        used_by,
        full_scans: full_scans(&steps),
        steps,
    })
}

/// `SCAN t` reads all of `t`. With an index it still does, but only the index.
fn full_scans(steps: &[String]) -> Vec<String> {
    let mut tables = Vec::new();
    for step in steps {
        let Some(rest) = step.strip_prefix("SCAN ") else {
            continue;
        };
        let (table, how) = rest.split_once(' ').unwrap_or((rest, ""));
        // A subquery is a part of the statement and no table.
        let subquery = table.starts_with('(');
        let indexed = how.contains("USING") || how.contains("VIRTUAL TABLE");
        if !subquery && !indexed && !tables.iter().any(|known| known == table) {
            tables.push(table.to_owned());
        }
    }
    tables
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::wiring_tests::{seed_mail, test_services};

    #[test]
    fn a_scan_counts_only_without_an_index() {
        let steps = [
            "SCAN messages",
            "SCAN m USING COVERING INDEX idx_date",
            "SCAN messages_fts VIRTUAL TABLE INDEX 0:M1",
            "SEARCH f USING INTEGER PRIMARY KEY (rowid=?)",
            "SCAN (subquery-2)",
            "SCAN messages",
        ];
        assert_eq!(full_scans(&steps.map(str::to_owned)), ["messages"]);
    }

    #[test]
    fn every_case_runs_and_changes_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let (services, _lock, db) = test_services(&dir).expect("services");
        seed_mail(&db).expect("seed");
        let benchmark = run(&services);
        let names: Vec<_> = benchmark.cases.iter().map(|case| case.name).collect();
        assert!(names.contains(&"thread.open(newest inbox)"), "{names:?}");
        for case in &benchmark.cases {
            assert!(!case.failed && case.statements > 0, "{case:?}");
            assert!(case.median_ms <= case.max_ms);
        }
        assert!(!benchmark.plans.is_empty());
        for plan in &benchmark.plans {
            assert!(!plan.steps.is_empty() && !plan.used_by.is_empty());
            // The words of the search stay out of the export.
            assert!(!plan.sql.contains("rechnung"), "{}", plan.sql);
        }
    }
}
