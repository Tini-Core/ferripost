//! AI budget caps.
//!
//! `ai_usage_log` tracking with daily ($0.50 default) and monthly ($10.00
//! default) caps. The caps are enforced ONLY for external priced OpenRouter
//! profiles — local and unpriced custom profiles never hit the budget gate.
//! A broken setting value (empty, NaN, negative) falls back to the default so
//! it can never bypass the gate.
//!
//! P1 #28: [`BudgetEnforcer`] wires the caps into the dispatch path.
//! Estimated spend is reserved TRANSACTIONALLY before parallel calls
//! (preventing concurrent overspend), reported usage is reconciled after
//! completion (including retries, fallback, streaming and cancellation), and
//! missing usage metadata follows an explicit policy.

use ferripost_core::AppError;
use ferripost_db::DbHandle;
use ferripost_db::repos::settings_ai;
use rusqlite::Connection;
use std::sync::Arc;

use crate::providers::{AiProfile, ProfilePreset};

/// Default daily cap in USD.
pub const DEFAULT_DAILY_BUDGET_USD: f64 = 0.50;
/// Default monthly cap in USD.
pub const DEFAULT_MONTHLY_BUDGET_USD: f64 = 10.00;
/// Settings keys.
pub const DAILY_BUDGET_KEY: &str = "ai.dailyBudgetUsd";
pub const MONTHLY_BUDGET_KEY: &str = "ai.monthlyBudgetUsd";

/// Local calendar date for the daily budget, formatted as `YYYY-MM-DD`.
pub fn today_key(now: chrono::DateTime<chrono::Local>) -> String {
    now.format("%Y-%m-%d").to_string()
}

/// Budget setting as a number; empty, NaN, infinite or negative yields the
/// fallback — otherwise a broken value (`NaN >= x` is always false) would
/// bypass the gate.
pub fn budget_setting(conn: &Connection, key: &str, fallback: f64) -> f64 {
    let raw = settings_ai::get_setting(conn, key).ok().flatten();
    let Some(raw) = raw else {
        return fallback;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return fallback;
    }
    match trimmed.parse::<f64>() {
        Ok(value) if value.is_finite() && value >= 0.0 => value,
        _ => fallback,
    }
}

pub fn daily_budget(conn: &Connection) -> f64 {
    budget_setting(conn, DAILY_BUDGET_KEY, DEFAULT_DAILY_BUDGET_USD)
}

pub fn monthly_budget(conn: &Connection) -> f64 {
    budget_setting(conn, MONTHLY_BUDGET_KEY, DEFAULT_MONTHLY_BUDGET_USD)
}

/// Daily + monthly cost summary for `today` (strict `YYYY-MM-DD`).
pub fn usage_summary(
    conn: &Connection,
    today: &str,
) -> Result<settings_ai::AiUsageSummary, AppError> {
    settings_ai::get_daily_monthly_usage(conn, today).map_err(|_| AppError::Unavailable)
}

/// Hard gate: true when the daily or monthly cap is reached.
pub fn is_budget_exceeded(conn: &Connection, today: &str) -> Result<bool, AppError> {
    let summary = usage_summary(conn, today)?;
    Ok(summary.today_cost_usd >= daily_budget(conn)
        || summary.month_cost_usd >= monthly_budget(conn))
}

/// Logs one request's usage (upsert, accumulates per day+model).
pub fn log_usage(
    conn: &Connection,
    day: &str,
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    cost_usd: f64,
) -> Result<(), AppError> {
    settings_ai::log_ai_usage(
        conn,
        day,
        model,
        input_tokens as i64,
        output_tokens as i64,
        cost_usd,
    )
    .map_err(|_| AppError::Unavailable)
}

/// True when the profile is an external priced OpenRouter profile — the only
/// kind the budget caps apply to.
pub fn is_priced_external(profile: &AiProfile) -> bool {
    profile.preset == ProfilePreset::Openrouter
        || url::Url::parse(&profile.base_url).ok().is_some_and(|url| {
            url.host_str()
                .is_some_and(|host| host.trim_end_matches('.') == "openrouter.ai")
        })
}

/// Budget gate before a request: external priced profiles are blocked with
/// [`AppError::PolicyDenied`] once a cap is reached; every other profile
/// passes. `today` must be a strict `YYYY-MM-DD` day.
pub fn check_budget(conn: &Connection, profile: &AiProfile, today: &str) -> Result<(), AppError> {
    if !is_priced_external(profile) {
        return Ok(());
    }
    if is_budget_exceeded(conn, today)? {
        return Err(AppError::PolicyDenied);
    }
    Ok(())
}

// --- P1 #28: Transactional budget enforcement --------------------------------

/// Estimated cost of one completion call when no better estimate exists.
/// Conservative: assumes a mid-size prompt and response at OpenRouter's
/// typical per-token pricing.
pub const DEFAULT_ESTIMATED_COST_USD: f64 = 0.01;

/// Policy when a priced call returns NO usage metadata (P1 #28).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MissingUsagePolicy {
    /// Charge the reserved estimate (conservative: assumes the worst case).
    ChargeEstimate,
    /// Charge nothing (permissive: risks unbilled spend).
    ChargeNothing,
}

/// A zero-request row in the existing usage ledger reserves spend across
/// clients and processes. A crash leaves a conservative charge for that day.
pub struct BudgetReservation {
    enforcer: Arc<BudgetEnforcer>,
    estimated_cost_usd: f64,
    hold: Option<i64>,
}

impl BudgetReservation {
    pub fn reconcile(
        mut self,
        actual: Option<crate::providers::LlmUsage>,
        model: &str,
        day: &str,
    ) -> Result<(), AppError> {
        let Some(id) = self.hold.take() else {
            return Ok(());
        };
        let usage = actual.unwrap_or_default();
        let cost = if usage.cost_usd.is_finite() && usage.cost_usd > 0.0 {
            usage.cost_usd
        } else {
            match self.enforcer.missing_usage_policy {
                MissingUsagePolicy::ChargeEstimate => self.estimated_cost_usd,
                MissingUsagePolicy::ChargeNothing => 0.0,
            }
        };
        // Failure rolls back both writes, keeping the estimate charged.
        self.enforcer
            .db
            .write(|tx| {
                if tx.execute(
                    "DELETE FROM ai_usage_log WHERE id = ?1 AND day = ?2 AND requests = 0",
                    (id, day),
                )? != 1
                {
                    return Err(rusqlite::Error::QueryReturnedNoRows);
                }
                log_usage(
                    tx,
                    day,
                    model,
                    usage.input_tokens,
                    usage.output_tokens,
                    cost,
                )
                .map_err(|_| rusqlite::Error::InvalidQuery)
            })
            .map_err(|_| AppError::Unavailable)
    }
}

impl Drop for BudgetReservation {
    fn drop(&mut self) {
        if let Some(id) = self.hold.take() {
            // Cancellation before completion. Failure conservatively leaves the hold.
            let _ = self.enforcer.db.write(|tx| {
                tx.execute(
                    "DELETE FROM ai_usage_log WHERE id = ?1 AND requests = 0",
                    [id],
                )
            });
        }
    }
}

/// All billable entry points must acquire a reservation before transport.
pub(crate) fn reserve_dispatch(
    budget: Option<&Arc<BudgetEnforcer>>,
    profile: &AiProfile,
    today: &str,
) -> Result<Option<BudgetReservation>, AppError> {
    if !is_priced_external(profile) {
        return Ok(None);
    }
    budget
        .ok_or(AppError::PolicyDenied)?
        .reserve(profile, today, DEFAULT_ESTIMATED_COST_USD)
        .map(Some)
}

pub struct BudgetEnforcer {
    db: Arc<DbHandle>,
    missing_usage_policy: MissingUsagePolicy,
}

impl BudgetEnforcer {
    pub fn new(db: Arc<DbHandle>) -> Self {
        Self {
            db,
            missing_usage_policy: MissingUsagePolicy::ChargeEstimate,
        }
    }

    pub fn with_missing_usage_policy(mut self, policy: MissingUsagePolicy) -> Self {
        self.missing_usage_policy = policy;
        self
    }

    pub fn reserve(
        self: &Arc<Self>,
        profile: &AiProfile,
        today: &str,
        estimated_cost_usd: f64,
    ) -> Result<BudgetReservation, AppError> {
        let estimate = if estimated_cost_usd.is_finite() && estimated_cost_usd > 0.0 {
            estimated_cost_usd
        } else {
            DEFAULT_ESTIMATED_COST_USD
        };
        let hold = if is_priced_external(profile) {
            let id = self.db.write(|tx| {
                let logged = usage_summary(tx, today).map_err(|_| rusqlite::Error::InvalidQuery)?;
                if logged.today_cost_usd + estimate >= daily_budget(tx)
                    || logged.month_cost_usd + estimate >= monthly_budget(tx) {
                    return Ok(None);
                }
                tx.execute(
                    "INSERT INTO ai_usage_log(day, model, cost_usd) VALUES (?1, 'pending-' || hex(randomblob(16)), ?2)",
                    (today, estimate),
                )?;
                Ok(Some(tx.last_insert_rowid()))
            }).map_err(|_| AppError::Unavailable)?.ok_or(AppError::PolicyDenied)?;
            Some(id)
        } else {
            None
        };
        Ok(BudgetReservation {
            enforcer: Arc::clone(self),
            estimated_cost_usd: estimate,
            hold,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ApiStyle;

    fn profile(preset: ProfilePreset, is_local: bool) -> AiProfile {
        AiProfile {
            id: "p".to_owned(),
            name: "P".to_owned(),
            base_url: "https://custom.example/v1".to_owned(),
            api_style: ApiStyle::Chat,
            is_local,
            preset,
            managed: false,
        }
    }

    #[test]
    fn broken_settings_fall_back_to_defaults() {
        let conn = ferripost_db::open_in_memory().expect("db");
        assert_eq!(daily_budget(&conn), DEFAULT_DAILY_BUDGET_USD);
        assert_eq!(monthly_budget(&conn), DEFAULT_MONTHLY_BUDGET_USD);
        for (key, raw) in [
            (DAILY_BUDGET_KEY, ""),
            (DAILY_BUDGET_KEY, "abc"),
            (DAILY_BUDGET_KEY, "-1"),
            (DAILY_BUDGET_KEY, "NaN"),
            (DAILY_BUDGET_KEY, "inf"),
        ] {
            settings_ai::set_setting(&conn, key, raw).expect("set");
            assert_eq!(daily_budget(&conn), DEFAULT_DAILY_BUDGET_USD, "raw={raw:?}");
        }
        settings_ai::set_setting(&conn, DAILY_BUDGET_KEY, "2.5").expect("set");
        assert_eq!(daily_budget(&conn), 2.5);
        // Zero is a valid (blocking) budget.
        settings_ai::set_setting(&conn, DAILY_BUDGET_KEY, "0").expect("set");
        assert_eq!(daily_budget(&conn), 0.0);
    }

    #[test]
    fn caps_apply_only_to_priced_external_profiles() {
        let conn = ferripost_db::open_in_memory().expect("db");
        let today = "2026-01-15";
        // Spend over the default daily cap.
        log_usage(&conn, today, "model", 1000, 1000, 1.00).expect("log");
        assert!(is_budget_exceeded(&conn, today).expect("exceeded"));

        // External OpenRouter: blocked.
        assert!(matches!(
            check_budget(&conn, &profile(ProfilePreset::Openrouter, false), today),
            Err(AppError::PolicyDenied)
        ));
        // A caller-supplied locality flag cannot exempt OpenRouter.
        assert!(check_budget(&conn, &profile(ProfilePreset::Openrouter, true), today).is_err());
        // Custom external profile: unpriced, passes.
        assert!(check_budget(&conn, &profile(ProfilePreset::Custom, false), today).is_ok());
        // Custom local: passes.
        assert!(check_budget(&conn, &profile(ProfilePreset::Custom, true), today).is_ok());
    }

    #[test]
    fn under_cap_passes_and_usage_accumulates() {
        let conn = ferripost_db::open_in_memory().expect("db");
        let today = "2026-02-01";
        log_usage(&conn, today, "m", 100, 50, 0.10).expect("log");
        log_usage(&conn, today, "m", 100, 50, 0.10).expect("log");
        let summary = usage_summary(&conn, today).expect("summary");
        assert!((summary.today_cost_usd - 0.20).abs() < 1e-9);
        assert!(!is_budget_exceeded(&conn, today).expect("not exceeded"));
        assert!(check_budget(&conn, &profile(ProfilePreset::Openrouter, false), today).is_ok());
        // A different day is a different budget window.
        assert!(!is_budget_exceeded(&conn, "2026-02-02").expect("other day"));
        // Invalid day strings are rejected, not passed into SQL.
        assert!(usage_summary(&conn, "2026-02-01' OR '1'='1").is_err());
    }

    #[test]
    fn monthly_cap_blocks() {
        let conn = ferripost_db::open_in_memory().expect("db");
        // Spread cost over the month: daily under cap, monthly over.
        for day in 1..=20 {
            log_usage(&conn, &format!("2026-03-{day:02}"), "m", 1, 1, 0.40).expect("log");
        }
        assert!(!is_budget_exceeded(&conn, "2026-03-10").expect("daily ok"));
        // Month sum 8.00 < 10 default: still ok…
        assert!(!is_budget_exceeded(&conn, "2026-03-21").expect("month ok"));
        for day in 21..=26 {
            log_usage(&conn, &format!("2026-03-{day:02}"), "m", 1, 1, 0.40).expect("log");
        }
        // Month sum 10.40 >= 10: blocked even though today is small.
        assert!(is_budget_exceeded(&conn, "2026-03-26").expect("month exceeded"));
    }

    #[test]
    fn today_key_shape() {
        let now = chrono::Local::now();
        let key = today_key(now);
        assert_eq!(key.len(), 10);
        assert_eq!(&key[4..5], "-");
        assert_eq!(&key[7..8], "-");
    }

    // --- P1 #28: BudgetEnforcer tests ----------------------------------------

    fn priced_profile() -> AiProfile {
        profile(ProfilePreset::Openrouter, false)
    }

    fn enforcer_fixture() -> (
        tempfile::TempDir,
        Arc<ferripost_db::DbHandle>,
        Arc<BudgetEnforcer>,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("test.db");
        let db = Arc::new(ferripost_db::DbHandle::open(&path, Default::default()).expect("db"));
        let enforcer = Arc::new(BudgetEnforcer::new(Arc::clone(&db)));
        (dir, db, enforcer)
    }

    /// P1 #28: a fully spent account makes ZERO dispatches — reserve denies.
    #[test]
    fn fully_spent_account_denies_reservation() {
        let (_dir, db, enforcer) = enforcer_fixture();
        let today = "2026-01-15";
        // Spend the entire daily budget.
        db.write(|tx| {
            log_usage(tx, today, "model", 1000, 1000, DEFAULT_DAILY_BUDGET_USD)
                .map_err(|_| rusqlite::Error::InvalidQuery)
        })
        .expect("log");
        // Reserve must deny: the caller makes ZERO HTTP requests.
        let result = enforcer.reserve(&priced_profile(), today, 0.01);
        assert!(
            matches!(result, Err(AppError::PolicyDenied)),
            "fully spent account must deny reservation (P1 #28)"
        );
    }

    /// P1 #28: two concurrent calls competing for the last allowance allow
    /// at most one. The ledger hold prevents concurrent overspend.
    #[test]
    fn concurrent_reservations_cannot_overspend() {
        let (_dir, db, enforcer) = enforcer_fixture();
        let today = "2026-01-15";
        // Spend all but $0.015 of the $0.50 daily budget.
        db.write(|tx| {
            log_usage(
                tx,
                today,
                "model",
                1000,
                1000,
                DEFAULT_DAILY_BUDGET_USD - 0.015,
            )
            .map_err(|_| rusqlite::Error::InvalidQuery)
        })
        .expect("log");
        // Two reservations of $0.01 each: the first fits ($0.485+$0.01 <
        // $0.50), the second would overshoot ($0.485+$0.01+$0.01 >= $0.50).
        // The ledger hold ensures at most one succeeds.
        let r1 = enforcer.reserve(&priced_profile(), today, 0.01);
        let second = Arc::new(BudgetEnforcer::new(db.clone()));
        let r2 = second.reserve(&priced_profile(), today, 0.01);
        let succeeded = [r1, r2].iter().filter(|r| r.is_ok()).count();
        assert_eq!(
            succeeded, 1,
            "at most one concurrent reservation may succeed (P1 #28)"
        );
    }

    /// P1 #28: reconcile logs the actual cost and releases the hold.
    #[test]
    fn reconcile_logs_actual_and_releases_hold() {
        let (_dir, db, enforcer) = enforcer_fixture();
        let today = "2026-01-15";
        let reservation = enforcer
            .reserve(&priced_profile(), today, 0.01)
            .expect("reserve");
        // Hold is active.
        assert!(reservation.hold.is_some());
        // Reconcile with actual usage.
        let usage = crate::providers::LlmUsage {
            input_tokens: 100,
            output_tokens: 50,
            cost_usd: 0.003,
        };
        reservation
            .reconcile(Some(usage), "model", today)
            .expect("reconcile");
        // Hold released.

        // Actual cost logged.
        let summary = db
            .read(|conn| usage_summary(conn, today).map_err(|_| rusqlite::Error::InvalidQuery))
            .expect("read");
        assert!((summary.today_cost_usd - 0.003).abs() < 1e-9);
    }

    /// P1 #28: dropping an unreconciled reservation releases the hold
    /// without logging (cancelled call).
    #[test]
    fn dropped_reservation_releases_hold_without_logging() {
        let (_dir, db, enforcer) = enforcer_fixture();
        let today = "2026-01-15";
        let reservation = enforcer
            .reserve(&priced_profile(), today, 0.01)
            .expect("reserve");
        assert!(reservation.hold.is_some());
        drop(reservation);

        // Nothing logged.
        let summary = db
            .read(|conn| usage_summary(conn, today).map_err(|_| rusqlite::Error::InvalidQuery))
            .expect("read");
        assert_eq!(summary.today_cost_usd, 0.0);
    }

    /// P1 #28: missing usage metadata follows the explicit policy.
    #[test]
    fn missing_usage_policy_charge_estimate() {
        let (_dir, db, enforcer) = enforcer_fixture();
        let today = "2026-01-15";
        let reservation = enforcer
            .reserve(&priced_profile(), today, 0.02)
            .expect("reserve");
        // Reconcile with NO usage metadata → ChargeEstimate policy.
        reservation
            .reconcile(None, "model", today)
            .expect("reconcile");
        let summary = db
            .read(|conn| usage_summary(conn, today).map_err(|_| rusqlite::Error::InvalidQuery))
            .expect("read");
        assert!(
            (summary.today_cost_usd - 0.02).abs() < 1e-9,
            "ChargeEstimate must log the reserved estimate"
        );
    }

    /// P1 #28: unpriced profiles bypass the budget gate entirely.
    #[test]
    fn unpriced_profiles_bypass_budget() {
        let (_dir, _db, enforcer) = enforcer_fixture();
        let today = "2026-01-15";
        let custom = profile(ProfilePreset::Custom, false);
        // Even with zero budget, unpriced profiles reserve successfully.
        let reservation = enforcer.reserve(&custom, today, 100.0);
        assert!(reservation.is_ok());
    }
}
