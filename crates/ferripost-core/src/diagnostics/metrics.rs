//! Metric name allowlists and performance budgets.

/// Clock scopes are strictly process-local and monotonic. Main-process and
/// renderer-process milestones MUST NEVER be subtracted across processes:
/// each process has its own timeOrigin.
pub const MAIN_CLOCK_SCOPE: &str = "main-monotonic-ms";
pub const RENDERER_CLOCK_SCOPE: &str = "renderer-monotonic-ms";

/// Maximum retained exact numeric timing samples in the renderer ring buffer.
pub const MAX_RENDERER_SAMPLES: usize = 500;

/// Main-process startup timings recorded into main's Metrics store.
pub const MAIN_STARTUP_TIMINGS: [&str; 10] = [
    "startup.main.moduleLoaded",
    "startup.main.appReady",
    "startup.main.dbOpen",
    "startup.main.dbMigrate",
    "startup.main.servicesInit",
    "startup.main.windowCreate",
    "startup.main.readyToShow",
    "startup.main.windowCreateToReadyToShow",
    "startup.main.windowShown",
    "startup.main.didFinishLoad",
];

/// Fixed-name renderer timings exported in renderer.json.
pub const RENDERER_TIMING_NAMES: [&str; 18] = [
    "startup.renderer.boot",
    "startup.renderer.reactMounted",
    "startup.renderer.firstInboxResolved",
    "startup.renderer.firstInboxPaint",
    "startup.renderer.firstInboxPaint.rows",
    "startup.renderer.firstInboxPaint.empty",
    "startup.renderer.firstInboxError",
    "startup.renderer.firstThreadPaint",
    "ui.folderNav.paint",
    "ui.folderNav.paint.cached",
    "ui.folderNav.paint.uncached",
    "ui.folderNav.paint.empty",
    "ui.folderNav.error",
    "ui.threadOpen.paint",
    "ui.threadOpen.paint.cached",
    "ui.threadOpen.paint.uncached",
    "ui.threadOpen.paint.empty",
    "ui.threadOpen.error",
];

/// Fixed-name renderer counters exported in renderer.json.
pub const RENDERER_COUNTER_NAMES: [&str; 23] = [
    "startup.renderer.firstInbox.rows",
    "startup.renderer.firstInbox.empty",
    "startup.renderer.firstInbox.error",
    "startup.renderer.firstInbox.onboarding",
    "startup.renderer.firstInbox.cancelled",
    "startup.renderer.firstThread.loaded",
    "startup.renderer.firstThread.empty",
    "startup.renderer.firstThread.error",
    "startup.renderer.firstThread.cancelled",
    "ui.folderNav.started",
    "ui.folderNav.completed",
    "ui.folderNav.cacheHit",
    "ui.folderNav.cacheMiss",
    "ui.folderNav.empty",
    "ui.folderNav.error",
    "ui.folderNav.cancelled",
    "ui.threadOpen.started",
    "ui.threadOpen.completed",
    "ui.threadOpen.cacheHit",
    "ui.threadOpen.cacheMiss",
    "ui.threadOpen.empty",
    "ui.threadOpen.error",
    "ui.threadOpen.cancelled",
];

pub fn is_renderer_timing_name(name: &str) -> bool {
    RENDERER_TIMING_NAMES.contains(&name)
}

pub fn is_renderer_counter_name(name: &str) -> bool {
    RENDERER_COUNTER_NAMES.contains(&name)
}

// --- Performance budgets (Settings → Leistungsdiagnose) ----------------------

/// The explicit budgets. Thresholds are the product targets, not measurements.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BudgetId {
    ColdLaunch,
    WarmLaunch,
    CachedInteraction,
    ContentionDelta,
    LoopDelay,
}

/// Percentile a threshold applies to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BudgetMetric {
    P95,
    P99,
}

/// `Absolute` compares the percentile, `Delta` compares it against the idle
/// baseline.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BudgetKind {
    Absolute,
    Delta,
}

/// One explicit performance budget.
#[derive(Clone, Copy, Debug)]
pub struct PerformanceBudget {
    pub id: BudgetId,
    pub metric: BudgetMetric,
    pub kind: BudgetKind,
    pub threshold_ms: f64,
    /// Below this many samples the budget is reported as `insufficient`,
    /// never as pass/fail.
    pub min_samples: u32,
    /// For `Delta`: minimum samples of the idle baseline.
    pub min_baseline_samples: u32,
}

pub const PERFORMANCE_BUDGETS: [PerformanceBudget; 5] = [
    PerformanceBudget {
        id: BudgetId::ColdLaunch,
        metric: BudgetMetric::P95,
        kind: BudgetKind::Absolute,
        threshold_ms: 1500.0,
        min_samples: 1,
        min_baseline_samples: 0,
    },
    PerformanceBudget {
        id: BudgetId::WarmLaunch,
        metric: BudgetMetric::P95,
        kind: BudgetKind::Absolute,
        threshold_ms: 750.0,
        min_samples: 1,
        min_baseline_samples: 0,
    },
    PerformanceBudget {
        id: BudgetId::CachedInteraction,
        metric: BudgetMetric::P95,
        kind: BudgetKind::Absolute,
        threshold_ms: 150.0,
        min_samples: 5,
        min_baseline_samples: 0,
    },
    PerformanceBudget {
        id: BudgetId::ContentionDelta,
        metric: BudgetMetric::P95,
        kind: BudgetKind::Delta,
        threshold_ms: 50.0,
        min_samples: 5,
        min_baseline_samples: 5,
    },
    PerformanceBudget {
        id: BudgetId::LoopDelay,
        metric: BudgetMetric::P99,
        kind: BudgetKind::Absolute,
        threshold_ms: 25.0,
        min_samples: 3,
        min_baseline_samples: 0,
    },
];

/// Breakdown pools: the operations/phases that can dominate a slow moment,
/// named by the existing diagnostic metric they come from.
pub const BUDGET_POOLS: [&str; 10] = [
    "main.dbOpen",
    "main.dbMigrate",
    "main.servicesInit",
    "main.windowCreateToReadyToShow",
    "main.didFinishLoad",
    "ui.folderNav.cached",
    "ui.folderNav.uncached",
    "ui.threadOpen.cached",
    "ui.threadOpen.uncached",
    "loop.windowP99",
];

/// The existing main-process timing that carries "launch to actionable inbox".
pub const BUDGET_LAUNCH_METRIC: &str = "startup.renderer.firstInboxPaint";

/// Existing metric names that feed the budget view (always-on subset).
pub const MAIN_BUDGET_METRIC_NAMES: [&str; 5] = [
    "startup.main.dbOpen",
    "startup.main.dbMigrate",
    "startup.main.servicesInit",
    "startup.main.windowCreateToReadyToShow",
    "startup.main.didFinishLoad",
];

pub const RENDERER_BUDGET_METRIC_NAMES: [&str; 5] = [
    BUDGET_LAUNCH_METRIC,
    "ui.folderNav.paint.cached",
    "ui.folderNav.paint.uncached",
    "ui.threadOpen.paint.cached",
    "ui.threadOpen.paint.uncached",
];

/// Cached interaction pools are split by activity (idle vs AI-and-sync active).
pub const BUDGET_SPLIT_POOLS: [&str; 3] = [
    "ui.folderNav.cached",
    "ui.threadOpen.cached",
    "loop.windowP99",
];

/// Pool of a budget metric name; `None` for a launch sample or an unknown name.
pub fn budget_pool_for(name: &str) -> Option<&'static str> {
    if name == BUDGET_LAUNCH_METRIC {
        return None;
    }
    Some(match name {
        "startup.main.dbOpen" => "main.dbOpen",
        "startup.main.dbMigrate" => "main.dbMigrate",
        "startup.main.servicesInit" => "main.servicesInit",
        "startup.main.windowCreateToReadyToShow" => "main.windowCreateToReadyToShow",
        "startup.main.didFinishLoad" => "main.didFinishLoad",
        "ui.folderNav.paint.cached" => "ui.folderNav.cached",
        "ui.folderNav.paint.uncached" => "ui.folderNav.uncached",
        "ui.threadOpen.paint.cached" => "ui.threadOpen.cached",
        "ui.threadOpen.paint.uncached" => "ui.threadOpen.uncached",
        "loop.windowP99" => "loop.windowP99",
        _ => return None,
    })
}

pub fn is_renderer_budget_metric_name(name: &str) -> bool {
    RENDERER_BUDGET_METRIC_NAMES.contains(&name)
}

pub fn budget_splits_by_activity(pool: &str) -> bool {
    BUDGET_SPLIT_POOLS.contains(&pool)
}

/// File name inside the diagnostics folder (app data, owner-only).
pub const BUDGET_FILE_NAME: &str = "budgets.json";
pub const BUDGET_FILE_FORMAT: &str = "ferripost-performance-budgets/1";

/// Bounded history caps so the file stays small.
pub const MAX_BUDGET_DETAIL_LAUNCHES: usize = 10;
pub const MAX_BUDGET_LAUNCH_HISTORY: usize = 50;
pub const MAX_BUDGET_POOL_SAMPLES: usize = 100;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_names_are_allowlisted() {
        assert!(is_renderer_timing_name("ui.folderNav.paint"));
        assert!(!is_renderer_timing_name("ui.folderNav.subject"));
        assert!(is_renderer_counter_name("ui.threadOpen.cancelled"));
        assert!(!is_renderer_counter_name("ui.threadOpen.paint.rows"));
        assert_eq!(budget_pool_for("startup.main.dbOpen"), Some("main.dbOpen"));
        assert_eq!(budget_pool_for(BUDGET_LAUNCH_METRIC), None);
        assert_eq!(budget_pool_for("unknown.metric"), None);
        assert!(budget_splits_by_activity("ui.folderNav.cached"));
        assert!(!budget_splits_by_activity("main.dbOpen"));
        assert!(is_renderer_budget_metric_name("ui.threadOpen.paint.cached"));
        assert_eq!(PERFORMANCE_BUDGETS.len(), 5);
    }
}
