use super::*;
use ferripost_core::AppError;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

fn fast_policy() -> GatePolicy {
    GatePolicy {
        max_in_flight: 2,
        max_background_in_flight: 1,
        background_max_wait: Duration::from_millis(100),
        max_waiters: None,
    }
}

fn spawn_acquire(
    gate: &Arc<TwoLaneResourceGate>,
    lane: Lane,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<Result<GatePermit, AppError>> {
    let gate = Arc::clone(gate);
    tokio::spawn(async move { gate.acquire_lane(lane, &cancel).await })
}

#[tokio::test(start_paused = true)]
async fn foreground_jumps_ahead_of_queued_background() {
    let gate = Arc::new(TwoLaneResourceGate::new(fast_policy()));
    let p1 = gate.acquire_foreground().await.expect("p1");
    let p2 = gate.acquire_foreground().await.expect("p2");
    let bg = spawn_acquire(&gate, Lane::Background, CancellationToken::new());
    tokio::task::yield_now().await;
    assert_eq!(gate.queued(), 1);
    let fg = spawn_acquire(&gate, Lane::Foreground, CancellationToken::new());
    tokio::task::yield_now().await;
    drop(p1);
    let fg_permit = tokio::time::timeout(Duration::from_secs(1), fg)
        .await
        .expect("fg timeout")
        .expect("fg join")
        .expect("fg permit");
    assert!(!bg.is_finished());
    drop(fg_permit);
    drop(p2);
    let _bg_permit = tokio::time::timeout(Duration::from_secs(1), bg)
        .await
        .expect("bg timeout")
        .expect("bg join")
        .expect("bg permit");
    assert_eq!(gate.in_flight(), 1);
}

#[tokio::test(start_paused = true)]
async fn anti_starvation_promotes_old_background_ahead_of_foreground() {
    let gate = Arc::new(TwoLaneResourceGate::new(fast_policy()));
    let p1 = gate.acquire_foreground().await.expect("p1");
    let p2 = gate.acquire_foreground().await.expect("p2");
    let bg = spawn_acquire(&gate, Lane::Background, CancellationToken::new());
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_millis(150)).await;
    assert_eq!(gate.queued(), 1);
    let fg = spawn_acquire(&gate, Lane::Foreground, CancellationToken::new());
    tokio::task::yield_now().await;
    assert_eq!(gate.queued(), 2);
    drop(p1);
    let bg_permit = tokio::time::timeout(Duration::from_secs(1), bg)
        .await
        .expect("promotion timeout")
        .expect("bg join")
        .expect("bg permit");
    assert!(!fg.is_finished());
    drop(bg_permit);
    drop(p2);
    let _fg_permit = tokio::time::timeout(Duration::from_secs(1), fg)
        .await
        .expect("fg timeout")
        .expect("fg join")
        .expect("fg permit");
    assert_eq!(gate.in_flight(), 1);
}

#[tokio::test(start_paused = true)]
async fn cancellation_while_queued_frees_the_place() {
    let gate = Arc::new(TwoLaneResourceGate::new(fast_policy()));
    let p1 = gate.acquire_foreground().await.expect("p1");
    let p2 = gate.acquire_foreground().await.expect("p2");
    let cancel = CancellationToken::new();
    let waiter = spawn_acquire(&gate, Lane::Foreground, cancel.clone());
    tokio::task::yield_now().await;
    assert_eq!(gate.queued(), 1);
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(1), waiter)
        .await
        .expect("cancel timeout")
        .expect("join");
    assert!(matches!(result, Err(AppError::Cancelled)));
    assert_eq!(gate.queued(), 0);
    drop(p1);
    let p3 = gate.acquire_foreground().await.expect("p3");
    assert_eq!(gate.in_flight(), 2);
    drop(p3);
    drop(p2);
    assert_eq!(gate.in_flight(), 0);
}

#[tokio::test(start_paused = true)]
async fn cancel_before_acquire_is_immediate() {
    let gate = TwoLaneResourceGate::new(fast_policy());
    let cancel = CancellationToken::new();
    cancel.cancel();
    let result = gate.acquire_lane(Lane::Foreground, &cancel).await;
    assert!(matches!(result, Err(AppError::Cancelled)));
    assert_eq!(gate.queued(), 0);
}

#[tokio::test(start_paused = true)]
async fn abandoned_acquire_leaves_no_queue_entry() {
    let gate = Arc::new(TwoLaneResourceGate::new(fast_policy()));
    let p1 = gate.acquire_foreground().await.expect("p1");
    let p2 = gate.acquire_foreground().await.expect("p2");
    let waiter = spawn_acquire(&gate, Lane::Foreground, CancellationToken::new());
    tokio::task::yield_now().await;
    assert_eq!(gate.queued(), 1);
    waiter.abort();
    let _ = waiter.await;
    tokio::task::yield_now().await;
    assert_eq!(gate.queued(), 0);
    drop(p1);
    drop(p2);
    assert_eq!(gate.in_flight(), 0);
}

// --- P1 #26: drop-safe grant tests ---------------------------------------

/// P1 #26 regression: poll a queued acquisition once (so it enqueues),
/// release the current permit so the grant is SENT, then drop the queued
/// future BEFORE re-polling. The unpolled grant must release capacity.
#[tokio::test(start_paused = true)]
async fn dropped_queued_future_after_grant_sent_recovers_capacity_foreground() {
    let gate = Arc::new(TwoLaneResourceGate::new(fast_policy()));
    let p1 = gate.acquire_foreground().await.expect("p1");
    let p2 = gate.acquire_foreground().await.expect("p2");
    assert_eq!(gate.in_flight(), 2);

    let waiter = spawn_acquire(&gate, Lane::Foreground, CancellationToken::new());
    tokio::task::yield_now().await;
    assert_eq!(gate.queued(), 1);

    drop(p1);
    tokio::task::yield_now().await;
    waiter.abort();
    let _ = waiter.await;
    tokio::task::yield_now().await;

    assert_eq!(
        gate.in_flight(),
        1,
        "dropped unpolled grant must release capacity (P1 #26)"
    );
    drop(p2);
    assert_eq!(gate.in_flight(), 0);
}

#[tokio::test(start_paused = true)]
async fn dropped_queued_future_after_grant_sent_recovers_capacity_background() {
    let gate = Arc::new(TwoLaneResourceGate::new(fast_policy()));
    let p1 = gate.acquire_foreground().await.expect("p1");

    let waiter = spawn_acquire(&gate, Lane::Background, CancellationToken::new());
    tokio::task::yield_now().await;
    assert_eq!(gate.queued(), 1);

    drop(p1);
    tokio::task::yield_now().await;
    waiter.abort();
    let _ = waiter.await;
    tokio::task::yield_now().await;

    assert_eq!(
        gate.in_flight(),
        0,
        "dropped unpolled background grant must release capacity"
    );
}

#[tokio::test(start_paused = true)]
async fn dropped_queued_future_after_promoted_grant_recovers_capacity() {
    let gate = Arc::new(TwoLaneResourceGate::new(fast_policy()));
    let p1 = gate.acquire_foreground().await.expect("p1");
    let p2 = gate.acquire_foreground().await.expect("p2");

    let waiter = spawn_acquire(&gate, Lane::Background, CancellationToken::new());
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_millis(150)).await;
    assert_eq!(gate.queued(), 1);

    drop(p1);
    tokio::task::yield_now().await;
    waiter.abort();
    let _ = waiter.await;
    tokio::task::yield_now().await;

    assert_eq!(
        gate.in_flight(),
        1,
        "dropped unpolled promoted grant must release capacity"
    );
    drop(p2);
    assert_eq!(gate.in_flight(), 0);
}
