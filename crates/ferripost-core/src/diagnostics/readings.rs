//! What the running app and the benchmark have measured.

use serde::Serialize;

/// The load of the app during the last few seconds.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LoadSample {
    pub at_ms: i64,
    /// 100 is one processor core. `None` where the system does not tell.
    pub cpu_percent: Option<f64>,
    pub memory_mb: Option<f64>,
    /// How long the main thread took to react. `None` while nobody measured.
    pub main_thread_p99_ms: Option<f64>,
    pub main_thread_max_ms: Option<f64>,
    pub sql_calls: u64,
    pub sql_ms: f64,
}

/// One kind of work with the user's own mailbox.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BenchmarkCase {
    pub name: &'static str,
    pub median_ms: f64,
    pub max_ms: f64,
    /// Statements for each run. Many of them show a loop that asks one by one.
    pub statements: usize,
    pub failed: bool,
}

/// How the database answers one statement.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct QueryPlan {
    pub sql: String,
    pub used_by: Vec<&'static str>,
    pub steps: Vec<String>,
    /// Tables that are read completely, without an index.
    pub full_scans: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Benchmark {
    pub cases: Vec<BenchmarkCase>,
    pub plans: Vec<QueryPlan>,
}
