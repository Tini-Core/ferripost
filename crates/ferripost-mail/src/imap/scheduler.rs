//! Priority scheduler backed by the canonical drop-safe
//! [`ferripost_core::TwoLanePriorityGate`] (Review 3 P1-2 / P2 #4).
//!
//! Guarantees:
//! - Exact per-waiter cancellation (cancelling waiter B NEVER cancels waiter A).
//! - Drop-safe permits via RAII `SlotGrant` (dropping or aborting a queued
//!   waiter NEVER leaks a permit).
//! - Bounded waiter queue (`MAX_WAITERS = 64`).
//! - Interactive requests preempt active background permits via `preempted`.

use std::sync::Arc;
use std::time::Duration;

use ferripost_core::{AppError, GatePermit, GatePolicy, Lane, TwoLanePriorityGate};
use tokio_util::sync::CancellationToken;

use super::SyncPriority;

/// Maximum concurrent background sync permits.
const MAX_BACKGROUND: usize = 1;
/// Maximum total concurrent permits across all priorities.
const MAX_TOTAL_IN_FLIGHT: usize = 8;
/// Bounded waiter count — excess waiters fail with `AppError::Unavailable`.
const MAX_WAITERS: usize = 64;

/// Priority scheduler wrapping [`TwoLanePriorityGate`].
pub struct PriorityScheduler {
    gate: TwoLanePriorityGate,
    cancel: CancellationToken,
}

impl std::fmt::Debug for PriorityScheduler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PriorityScheduler")
            .field("snapshot", &self.gate.snapshot())
            .finish_non_exhaustive()
    }
}

/// Held permit — releasing on drop returns capacity immediately.
/// Background permits carry `preempted`, which fires when interactive work
/// arrives or [`PriorityScheduler::preempt_background`] is called.
pub struct SyncPermit {
    _permit: GatePermit,
    /// For background permits: cancelled when preempted by higher-priority
    /// work. Callers check this between work chunks.
    pub preempted: CancellationToken,
}

impl PriorityScheduler {
    pub fn new(cancel: CancellationToken) -> Arc<Self> {
        let policy = GatePolicy {
            max_in_flight: MAX_TOTAL_IN_FLIGHT,
            max_background_in_flight: MAX_BACKGROUND,
            background_max_wait: Duration::MAX,
            max_waiters: Some(MAX_WAITERS),
        };
        Arc::new(Self {
            gate: TwoLanePriorityGate::new(policy),
            cancel,
        })
    }

    /// Acquires a permit at `priority`. Cancellation of either `cancel` or the
    /// scheduler's shutdown token aborts only this waiter without affecting
    /// other waiters or leaking permits.
    pub async fn acquire(
        self: &Arc<Self>,
        priority: SyncPriority,
        cancel: &CancellationToken,
    ) -> Result<SyncPermit, AppError> {
        if cancel.is_cancelled() || self.cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }

        let (lane, sub_priority) = match priority {
            SyncPriority::Background => (Lane::Background, 0),
            SyncPriority::Normal => (Lane::Foreground, 1),
            SyncPriority::Foreground => (Lane::Foreground, 2),
            SyncPriority::Interactive => (Lane::Foreground, 3),
        };

        if priority == SyncPriority::Interactive {
            self.gate.preempt_background();
        }

        // Dropping the inner `acquire_with_priority` future when `self.cancel`
        // fires invokes `WaiterGuard::drop`, which removes ONLY this waiter
        // and releases any raced `SlotGrant`.
        let permit = tokio::select! {
            biased;
            _ = self.cancel.cancelled() => return Err(AppError::Cancelled),
            res = self.gate.acquire_with_priority(lane, sub_priority, cancel) => res?,
        };

        let preempted = permit.preempted.clone();
        Ok(SyncPermit {
            _permit: permit,
            preempted,
        })
    }

    /// Preempts all currently active background permit holders.
    pub fn preempt_background(&self) {
        self.gate.preempt_background();
    }

    /// Number of background tasks currently active.
    pub fn background_active(&self) -> usize {
        let snap = self.gate.snapshot();
        snap.in_flight_background + snap.in_flight_promoted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn interactive_preempts_background() {
        let cancel = CancellationToken::new();
        let scheduler = PriorityScheduler::new(cancel);

        let bg_permit = scheduler
            .acquire(SyncPriority::Background, &CancellationToken::new())
            .await
            .expect("bg permit");
        assert_eq!(scheduler.background_active(), 1);

        let interactive_permit = scheduler
            .acquire(SyncPriority::Interactive, &CancellationToken::new())
            .await
            .expect("interactive permit");

        assert!(
            bg_permit.preempted.is_cancelled(),
            "background permit must be preempted"
        );

        drop(interactive_permit);
        drop(bg_permit);
        assert_eq!(scheduler.background_active(), 0);
    }

    #[tokio::test]
    async fn cancelled_acquire_fails_before_grant() {
        let cancel = CancellationToken::new();
        let scheduler = PriorityScheduler::new(cancel.clone());
        cancel.cancel();
        let result = scheduler
            .acquire(SyncPriority::Interactive, &CancellationToken::new())
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn cancelled_waiter_token_fails() {
        let cancel = CancellationToken::new();
        let scheduler = PriorityScheduler::new(cancel);
        let waiter_cancel = CancellationToken::new();
        waiter_cancel.cancel();
        let result = scheduler
            .acquire(SyncPriority::Normal, &waiter_cancel)
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn background_yields_to_foreground() {
        let cancel = CancellationToken::new();
        let scheduler = PriorityScheduler::new(cancel);

        let bg = scheduler
            .acquire(SyncPriority::Background, &CancellationToken::new())
            .await
            .expect("bg");

        let fg = scheduler
            .acquire(SyncPriority::Foreground, &CancellationToken::new())
            .await
            .expect("fg");

        drop(fg);
        drop(bg);
    }

    #[tokio::test]
    async fn bounded_waiter_count() {
        let cancel = CancellationToken::new();
        let scheduler = PriorityScheduler::new(cancel);

        let _bg = scheduler
            .acquire(SyncPriority::Background, &CancellationToken::new())
            .await
            .expect("bg");

        // Fill all waiter slots.
        let mut handles = Vec::new();
        for _ in 0..MAX_WAITERS {
            let sched = Arc::clone(&scheduler);
            handles.push(tokio::spawn(async move {
                sched
                    .acquire(SyncPriority::Background, &CancellationToken::new())
                    .await
            }));
        }
        tokio::time::sleep(Duration::from_millis(30)).await;

        // One more waiter must be rejected.
        let result = scheduler
            .acquire(SyncPriority::Background, &CancellationToken::new())
            .await;
        assert!(result.is_err(), "excess waiter must be rejected");

        drop(_bg);
        for h in handles {
            let _ = h.await;
        }
    }

    /// Review 3 Probe 2a: cancelling waiter B must NOT cancel waiter A.
    #[tokio::test]
    async fn probe_2a_cancelling_waiter_b_does_not_cancel_waiter_a() {
        let scheduler = PriorityScheduler::new(CancellationToken::new());
        let holder = scheduler
            .acquire(SyncPriority::Background, &CancellationToken::new())
            .await
            .expect("holder");

        let cancel_a = CancellationToken::new();
        let cancel_b = CancellationToken::new();

        let s_a = Arc::clone(&scheduler);
        let ca = cancel_a.clone();
        let task_a = tokio::spawn(async move { s_a.acquire(SyncPriority::Background, &ca).await });

        let s_b = Arc::clone(&scheduler);
        let cb = cancel_b.clone();
        let task_b = tokio::spawn(async move { s_b.acquire(SyncPriority::Background, &cb).await });

        tokio::time::sleep(Duration::from_millis(20)).await;

        // Cancel waiter B ONLY.
        cancel_b.cancel();
        let res_b = task_b.await.expect("join b");
        assert!(matches!(res_b, Err(AppError::Cancelled)));

        // Release holder: never-cancelled waiter A must acquire cleanly!
        drop(holder);
        let permit_a = tokio::time::timeout(Duration::from_secs(1), task_a)
            .await
            .expect("waiter A must not time out")
            .expect("join a")
            .expect("waiter A must NOT be cancelled when waiter B is cancelled");
        drop(permit_a);
        assert_eq!(scheduler.background_active(), 0);
    }

    /// Review 3 Probe 2b: aborting/dropping a queued waiter while a slot is
    /// held must NOT leak the permit.
    #[tokio::test]
    async fn probe_2b_aborted_waiter_never_leaks_permit() {
        let scheduler = PriorityScheduler::new(CancellationToken::new());
        let holder = scheduler
            .acquire(SyncPriority::Background, &CancellationToken::new())
            .await
            .expect("holder");

        let s = Arc::clone(&scheduler);
        let aborted = tokio::spawn(async move {
            s.acquire(SyncPriority::Background, &CancellationToken::new())
                .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;

        aborted.abort();
        let _ = aborted.await;
        drop(holder);

        // Subsequent background acquire MUST succeed immediately.
        let next = tokio::time::timeout(
            Duration::from_millis(200),
            scheduler.acquire(SyncPriority::Background, &CancellationToken::new()),
        )
        .await
        .expect("permit leaked after aborted waiter")
        .expect("acquire next");
        assert_eq!(scheduler.background_active(), 1);
        drop(next);
        assert_eq!(scheduler.background_active(), 0);
    }
}
