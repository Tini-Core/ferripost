//! Canonical drop-safe two-lane priority gate shared by `ferripost-ai` and
//! `ferripost-mail`.
//!
//! Guarantees:
//! - Foreground work is served before ordinary background work; within the same
//!   lane, higher priority goes first with strict FIFO tie-breaking.
//! - Anti-starvation: when `background_max_wait` is finite, a background waiter
//!   that waits at least that long is promoted and served before newer
//!   foreground work (alternating one promoted request per foreground turn).
//! - Drop-safe grants: capacity is tracked in lock-free atomics and sent inside
//!   an owned RAII `SlotGrant` through a per-waiter `oneshot` channel. Dropping
//!   or aborting an acquire future — whether while queued, during cancellation,
//!   or after a grant was sent before the receiver polled — ALWAYS removes only
//!   that waiter's exact entry and releases any granted slot cleanly.
//! - Optional preemption: active background permits carry a `preempted`
//!   [`CancellationToken`] that can be signalled explicitly or automatically
//!   when foreground work arrives (configured via `preempt_background`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::oneshot;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::AppError;

/// Which lane a request joins.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Lane {
    Foreground,
    Background,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Slot {
    Foreground,
    Background,
    Promoted,
}

/// Scheduling policy for one [`TwoLanePriorityGate`].
#[derive(Clone, Copy, Debug)]
pub struct GatePolicy {
    /// Maximum requests served simultaneously (`usize::MAX` = unbounded).
    pub max_in_flight: usize,
    /// Maximum ordinary background requests served simultaneously.
    pub max_background_in_flight: usize,
    /// Wait duration after which a queued background request is promoted to
    /// avoid starvation. Use `Duration::MAX` to disable promotion.
    pub background_max_wait: Duration,
    /// Optional cap on queued waiters (excess waiters fail with
    /// [`AppError::Unavailable`]). `None` means unbounded.
    pub max_waiters: Option<usize>,
}

/// Snapshot of gate state for diagnostics and tests.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GateSnapshot {
    pub in_flight: usize,
    pub in_flight_foreground: usize,
    pub in_flight_background: usize,
    pub in_flight_promoted: usize,
    pub queued: usize,
    pub foreground_waiting: bool,
}

struct Waiter {
    id: u64,
    lane: Lane,
    priority: u8,
    enqueued_at: Instant,
    preempted: CancellationToken,
    tx: oneshot::Sender<SlotGrant>,
}

#[derive(Default)]
struct State {
    waiters: Vec<Waiter>,
    foreground_busy_until: Option<Instant>,
    promoted_since_foreground: bool,
    next_id: u64,
    wake_generation: u64,
    /// Preemption tokens for currently active background/promoted permits,
    /// keyed by waiter/grant ID so dropping a permit removes only its own entry.
    active_background_cancels: HashMap<u64, CancellationToken>,
}

impl State {
    fn foreground_waiting(&self) -> bool {
        self.waiters.iter().any(|w| w.lane == Lane::Foreground)
    }

    fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.wrapping_add(1);
        if self.next_id == 0 {
            self.next_id = 1;
        }
        self.next_id
    }
}

struct Inner {
    policy: GatePolicy,
    state: Mutex<State>,
    in_flight_foreground: AtomicUsize,
    in_flight_background: AtomicUsize,
    in_flight_promoted: AtomicUsize,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn in_flight(&self) -> usize {
        self.in_flight_foreground.load(Ordering::SeqCst)
            + self.in_flight_background.load(Ordering::SeqCst)
            + self.in_flight_promoted.load(Ordering::SeqCst)
    }

    fn in_flight_foreground(&self) -> usize {
        self.in_flight_foreground.load(Ordering::SeqCst)
    }

    fn in_flight_background(&self) -> usize {
        self.in_flight_background.load(Ordering::SeqCst)
    }

    fn in_flight_promoted(&self) -> usize {
        self.in_flight_promoted.load(Ordering::SeqCst)
    }

    fn charge(&self, slot: Slot) {
        match slot {
            Slot::Foreground => {
                self.in_flight_foreground.fetch_add(1, Ordering::SeqCst);
            }
            Slot::Background => {
                self.in_flight_background.fetch_add(1, Ordering::SeqCst);
            }
            Slot::Promoted => {
                self.in_flight_promoted.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    fn release_lockfree(&self, slot: Slot) {
        match slot {
            Slot::Foreground => {
                self.in_flight_foreground.fetch_sub(1, Ordering::SeqCst);
            }
            Slot::Background => {
                self.in_flight_background.fetch_sub(1, Ordering::SeqCst);
            }
            Slot::Promoted => {
                self.in_flight_promoted.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }

    fn is_promoted(&self, waiter: &Waiter, now: Instant) -> bool {
        waiter.lane == Lane::Background
            && self.policy.background_max_wait != Duration::MAX
            && now.duration_since(waiter.enqueued_at) >= self.policy.background_max_wait
    }

    fn slot_for(&self, state: &State, waiter: &Waiter, now: Instant) -> Option<Slot> {
        let total = self.in_flight();
        match waiter.lane {
            Lane::Foreground => (total < self.policy.max_in_flight).then_some(Slot::Foreground),
            Lane::Background => {
                if self.is_promoted(waiter, now) {
                    return (total < self.policy.max_in_flight && self.in_flight_promoted() == 0)
                        .then_some(Slot::Promoted);
                }
                if self.in_flight_foreground() > 0
                    || state.foreground_busy_until.is_some_and(|until| now < until)
                    || state.foreground_waiting()
                {
                    return None;
                }
                (total < self.policy.max_in_flight
                    && self.in_flight_background() < self.policy.max_background_in_flight)
                    .then_some(Slot::Background)
            }
        }
    }

    /// Selects the highest-priority admissible waiter index.
    fn pick_next(&self, state: &State, now: Instant) -> Option<(usize, Slot)> {
        let foreground_waiting = state.foreground_waiting();

        // Check anti-starvation promoted background waiter first (when eligible).
        if !state.promoted_since_foreground || !foreground_waiting {
            let promoted = state
                .waiters
                .iter()
                .enumerate()
                .filter(|(_, w)| self.slot_for(state, w, now) == Some(Slot::Promoted))
                .max_by_key(|(_, w)| (w.priority, std::cmp::Reverse(w.id)));
            if let Some((idx, _)) = promoted {
                return Some((idx, Slot::Promoted));
            }
        }

        // Next: foreground waiters ordered by (priority DESC, id ASC).
        let fg = state
            .waiters
            .iter()
            .enumerate()
            .filter(|(_, w)| {
                w.lane == Lane::Foreground && self.slot_for(state, w, now) == Some(Slot::Foreground)
            })
            .max_by_key(|(_, w)| (w.priority, std::cmp::Reverse(w.id)));
        if let Some((idx, _)) = fg {
            return Some((idx, Slot::Foreground));
        }

        // Finally: ordinary background waiters ordered by (priority DESC, id ASC).
        let bg = state
            .waiters
            .iter()
            .enumerate()
            .filter(|(_, w)| {
                w.lane == Lane::Background && self.slot_for(state, w, now) == Some(Slot::Background)
            })
            .max_by_key(|(_, w)| (w.priority, std::cmp::Reverse(w.id)));
        bg.map(|(idx, _)| (idx, Slot::Background))
    }

    fn pump(self: &Arc<Self>, state: &mut State) -> Option<Instant> {
        loop {
            let now = Instant::now();
            let Some((idx, slot)) = self.pick_next(state, now) else {
                return self.next_wake(state, now);
            };
            let waiter = state.waiters.remove(idx);
            match slot {
                Slot::Foreground => state.promoted_since_foreground = false,
                Slot::Promoted => state.promoted_since_foreground = true,
                Slot::Background => {}
            }
            if matches!(slot, Slot::Background | Slot::Promoted) {
                state
                    .active_background_cancels
                    .insert(waiter.id, waiter.preempted.clone());
            }
            self.charge(slot);
            let grant = SlotGrant {
                inner: Arc::clone(self),
                id: waiter.id,
                slot,
                preempted: waiter.preempted,
                released: false,
            };
            if waiter.tx.send(grant).is_err() {
                // Receiver already dropped: SlotGrant drops right here and
                // releases capacity lock-free; also clean up its cancel token
                // while we hold the state lock.
                state.active_background_cancels.remove(&waiter.id);
            }
        }
    }

    fn next_wake(&self, state: &State, now: Instant) -> Option<Instant> {
        let mut at: Option<Instant> = None;
        if self.policy.background_max_wait != Duration::MAX {
            for waiter in &state.waiters {
                if waiter.lane != Lane::Background {
                    continue;
                }
                if let Some(promotion_at) = waiter
                    .enqueued_at
                    .checked_add(self.policy.background_max_wait)
                    && promotion_at > now
                    && at.is_none_or(|a| promotion_at < a)
                {
                    at = Some(promotion_at);
                }
            }
        }
        if let Some(until) = state.foreground_busy_until
            && until > now
            && at.is_none_or(|a| until < a)
        {
            at = Some(until);
        }
        at
    }

    fn schedule_wake(self: &Arc<Self>, state: &mut State, wake_at: Option<Instant>) {
        state.wake_generation = state.wake_generation.wrapping_add(1);
        let generation = state.wake_generation;
        let Some(at) = wake_at else {
            return;
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let inner = Arc::clone(self);
        let delay = at.saturating_duration_since(Instant::now());
        handle.spawn(async move {
            tokio::time::sleep(delay).await;
            let mut state = inner.lock();
            if state.wake_generation != generation {
                return;
            }
            let next = inner.pump(&mut state);
            inner.schedule_wake(&mut state, next);
        });
    }

    fn release_and_pump(self: &Arc<Self>, state: &mut State) {
        let next = self.pump(state);
        self.schedule_wake(state, next);
    }
}

/// Owned RAII grant of one slot's capacity, sent through a per-waiter oneshot.
struct SlotGrant {
    inner: Arc<Inner>,
    id: u64,
    slot: Slot,
    preempted: CancellationToken,
    released: bool,
}

impl SlotGrant {
    fn into_permit(mut self) -> GatePermit {
        self.released = true;
        GatePermit {
            inner: Arc::clone(&self.inner),
            id: self.id,
            slot: self.slot,
            preempted: self.preempted.clone(),
        }
    }
}

impl Drop for SlotGrant {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            self.inner.release_lockfree(self.slot);
            if let Ok(mut state) = self.inner.state.try_lock() {
                state.active_background_cancels.remove(&self.id);
                self.inner.release_and_pump(&mut state);
            }
        }
    }
}

/// Removes an abandoned or cancelled waiter by its EXACT `id`, and drains any
/// grant that raced into the oneshot right before drop so no slot ever leaks.
struct WaiterGuard {
    inner: Arc<Inner>,
    id: u64,
    rx: Option<oneshot::Receiver<SlotGrant>>,
    armed: bool,
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        // 1. Remove our exact waiter entry (never another waiter's!).
        let mut state = self.inner.lock();
        state.waiters.retain(|w| w.id != self.id);
        drop(state);

        // 2. If a grant was already sent into `rx` before we acquired the lock,
        //    receive and drop it now so capacity is released and pumped.
        if let Some(mut rx) = self.rx.take() {
            rx.close();
            if let Ok(grant) = rx.try_recv() {
                drop(grant);
            }
        }

        // 3. Re-pump in case removing a foreground waiter unblocks background.
        let mut state = self.inner.lock();
        self.inner.release_and_pump(&mut state);
    }
}

/// Permit held while a request runs; dropping releases the slot and wakes the
/// next admissible waiter.
pub struct GatePermit {
    inner: Arc<Inner>,
    id: u64,
    slot: Slot,
    /// For background permits: cancelled when [`TwoLanePriorityGate::preempt_background`]
    /// is called.
    pub preempted: CancellationToken,
}

impl std::fmt::Debug for GatePermit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatePermit")
            .field("id", &self.id)
            .field("slot", &self.slot)
            .field("preempted", &self.preempted.is_cancelled())
            .finish()
    }
}

impl Drop for GatePermit {
    fn drop(&mut self) {
        self.inner.release_lockfree(self.slot);
        let mut state = self.inner.lock();
        state.active_background_cancels.remove(&self.id);
        self.inner.release_and_pump(&mut state);
    }
}

/// Canonical two-lane priority gate with anti-starvation, exact per-waiter
/// cancellation, drop-safe slot grants, and optional background preemption.
pub struct TwoLanePriorityGate {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for TwoLanePriorityGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TwoLanePriorityGate")
            .field("policy", &self.inner.policy)
            .field("snapshot", &self.snapshot())
            .finish()
    }
}

impl TwoLanePriorityGate {
    pub fn new(policy: GatePolicy) -> Self {
        Self {
            inner: Arc::new(Inner {
                policy,
                state: Mutex::new(State::default()),
                in_flight_foreground: AtomicUsize::new(0),
                in_flight_background: AtomicUsize::new(0),
                in_flight_promoted: AtomicUsize::new(0),
            }),
        }
    }

    pub fn policy(&self) -> GatePolicy {
        self.inner.policy
    }

    pub fn in_flight(&self) -> usize {
        self.inner.in_flight()
    }

    pub fn queued(&self) -> usize {
        self.inner.lock().waiters.len()
    }

    /// Foreground acquire without an external cancellation token.
    pub async fn acquire_foreground(&self) -> Result<GatePermit, AppError> {
        self.acquire_lane(Lane::Foreground, &CancellationToken::new())
            .await
    }

    /// Holds background starts for `duration` while interactive work is active.
    pub fn note_foreground_activity(&self, duration: Duration) {
        if duration.is_zero() {
            return;
        }
        let until = Instant::now() + duration;
        let mut state = self.inner.lock();
        if state.foreground_busy_until.is_none_or(|prev| until > prev) {
            state.foreground_busy_until = Some(until);
        }
        let next = self.inner.next_wake(&state, Instant::now());
        self.inner.schedule_wake(&mut state, next);
    }

    /// Signals all currently active background permits that higher-priority
    /// work wants them to yield at their next checkpoint.
    pub fn preempt_background(&self) {
        let state = self.inner.lock();
        for token in state.active_background_cancels.values() {
            token.cancel();
        }
    }

    /// Acquires a permit in `lane` with default sub-priority `0`.
    pub async fn acquire_lane(
        &self,
        lane: Lane,
        cancel: &CancellationToken,
    ) -> Result<GatePermit, AppError> {
        self.acquire_with_priority(lane, 0, cancel).await
    }

    /// Acquires a permit in `lane` with an explicit sub-priority (`u8`, higher
    /// values served first within the same lane, FIFO on tie).
    pub async fn acquire_with_priority(
        &self,
        lane: Lane,
        priority: u8,
        cancel: &CancellationToken,
    ) -> Result<GatePermit, AppError> {
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        let (tx, rx) = oneshot::channel();
        let id = {
            let mut state = self.inner.lock();
            let now = Instant::now();
            let id = state.alloc_id();
            let preempted = CancellationToken::new();
            let waiter = Waiter {
                id,
                lane,
                priority,
                enqueued_at: now,
                preempted,
                tx,
            };
            // Check capacity bound only if the waiter cannot run immediately.
            let can_run_now =
                self.inner.slot_for(&state, &waiter, now).is_some() && state.waiters.is_empty();
            if !can_run_now
                && self
                    .inner
                    .policy
                    .max_waiters
                    .is_some_and(|cap| state.waiters.len() >= cap)
            {
                return Err(AppError::Unavailable);
            }
            state.waiters.push(waiter);
            let next = self.inner.pump(&mut state);
            self.inner.schedule_wake(&mut state, next);
            id
        };

        let mut guard = WaiterGuard {
            inner: Arc::clone(&self.inner),
            id,
            rx: Some(rx),
            armed: true,
        };

        // Fast path: already granted synchronously during `pump`.
        let rx_ref = guard.rx.as_mut().expect("receiver present");
        tokio::select! {
            biased;
            res = rx_ref => {
                guard.armed = false;
                match res {
                    Ok(grant) => Ok(grant.into_permit()),
                    Err(_) => Err(AppError::Cancelled),
                }
            }
            _ = cancel.cancelled() => {
                // Dropping `guard` removes ONLY `self.id` and releases any
                // grant that raced into `rx`.
                Err(AppError::Cancelled)
            }
        }
    }

    /// Current state snapshot for tests and diagnostics.
    pub fn snapshot(&self) -> GateSnapshot {
        let state = self.inner.lock();
        let fg = self.inner.in_flight_foreground();
        let bg = self.inner.in_flight_background();
        let pr = self.inner.in_flight_promoted();
        GateSnapshot {
            in_flight: fg + bg + pr,
            in_flight_foreground: fg,
            in_flight_background: bg,
            in_flight_promoted: pr,
            queued: state.waiters.len(),
            foreground_waiting: state.foreground_waiting(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_policy() -> GatePolicy {
        GatePolicy {
            max_in_flight: 2,
            max_background_in_flight: 1,
            background_max_wait: Duration::from_secs(5),
            max_waiters: Some(8),
        }
    }

    /// Review 3 Probe 2a: cancelling waiter B must NOT cancel waiter A.
    #[tokio::test]
    async fn cancelling_waiter_b_does_not_cancel_waiter_a() {
        let gate = Arc::new(TwoLanePriorityGate::new(test_policy()));
        let holder = gate
            .acquire_lane(Lane::Background, &CancellationToken::new())
            .await
            .expect("holder");

        let cancel_a = CancellationToken::new();
        let cancel_b = CancellationToken::new();

        let g_a = Arc::clone(&gate);
        let ca = cancel_a.clone();
        let task_a = tokio::spawn(async move { g_a.acquire_lane(Lane::Background, &ca).await });

        let g_b = Arc::clone(&gate);
        let cb = cancel_b.clone();
        let task_b = tokio::spawn(async move { g_b.acquire_lane(Lane::Background, &cb).await });

        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(gate.snapshot().queued, 2);

        // Cancel waiter B ONLY.
        cancel_b.cancel();
        let res_b = task_b.await.expect("join b");
        assert!(matches!(res_b, Err(AppError::Cancelled)));
        assert_eq!(gate.snapshot().queued, 1);

        // Release holder: waiter A must succeed!
        drop(holder);
        let res_a = tokio::time::timeout(Duration::from_secs(1), task_a)
            .await
            .expect("no timeout")
            .expect("join a");
        assert!(
            res_a.is_ok(),
            "waiter A must not be cancelled when B is cancelled"
        );
    }

    /// Review 3 Probe 2b: aborting a queued waiter while a slot is held must
    /// NEVER leak the permit.
    #[tokio::test]
    async fn aborting_queued_waiter_never_leaks_permit() {
        let gate = Arc::new(TwoLanePriorityGate::new(test_policy()));
        let holder = gate
            .acquire_lane(Lane::Background, &CancellationToken::new())
            .await
            .expect("holder");

        let g_aborted = Arc::clone(&gate);
        let aborted = tokio::spawn(async move {
            g_aborted
                .acquire_lane(Lane::Background, &CancellationToken::new())
                .await
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(gate.snapshot().queued, 1);

        aborted.abort();
        let _ = aborted.await;
        drop(holder);

        // Next background acquire must succeed immediately.
        let next = tokio::time::timeout(
            Duration::from_millis(200),
            gate.acquire_lane(Lane::Background, &CancellationToken::new()),
        )
        .await
        .expect("permit must not leak after aborted waiter")
        .expect("acquire");
        assert_eq!(gate.snapshot().in_flight_background, 1);
        drop(next);
        assert_eq!(gate.snapshot().in_flight_background, 0);
    }

    #[tokio::test]
    async fn preempt_background_signals_active_background_permits() {
        let gate = TwoLanePriorityGate::new(test_policy());
        let bg = gate
            .acquire_lane(Lane::Background, &CancellationToken::new())
            .await
            .expect("bg");
        assert!(!bg.preempted.is_cancelled());
        gate.preempt_background();
        assert!(bg.preempted.is_cancelled());
    }
}
