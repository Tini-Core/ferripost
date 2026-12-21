//! Burst coalescer.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

struct CoalescerState<T> {
    items: Vec<T>,
    first_at: Option<tokio::time::Instant>,
    generation: u64,
    timer: Option<tokio::task::JoinHandle<()>>,
}

/// Coalesces bursts of events into one run. Items added within `delay` of
/// each other are delivered together (trailing debounce); a continuous stream
/// is still flushed at least every `max_wait`, so refreshes never stall during
/// a long backfill.
///
/// Created inside a Tokio runtime; the `run` callback fires on the caller's
/// thread for [`Coalescer::add`]/[`Coalescer::flush`] and on a runtime worker
/// thread when the debounce timer expires, so it must be fast and thread-safe.
pub struct Coalescer<T: Send + 'static> {
    state: Arc<Mutex<CoalescerState<T>>>,
    run: Arc<dyn Fn(Vec<T>) + Send + Sync>,
    delay: Duration,
    max_wait: Duration,
    handle: tokio::runtime::Handle,
}

impl<T: Send + 'static> Coalescer<T> {
    /// `run` receives each flushed batch. Panics outside a Tokio runtime
    /// (the timer needs one), like `tokio::spawn` does.
    pub fn new(
        run: impl Fn(Vec<T>) + Send + Sync + 'static,
        delay: Duration,
        max_wait: Duration,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(CoalescerState {
                items: Vec::new(),
                first_at: None,
                generation: 0,
                timer: None,
            })),
            run: Arc::new(run),
            delay,
            max_wait,
            handle: tokio::runtime::Handle::current(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, CoalescerState<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds an item, (re)starting the debounce timer; flushes immediately
    /// once the oldest pending item has waited `max_wait`.
    pub fn add(&self, item: T) {
        let mut immediate: Option<Vec<T>> = None;
        {
            let mut state = self.lock();
            let now = tokio::time::Instant::now();
            if state.items.is_empty() {
                state.first_at = Some(now);
            }
            state.items.push(item);
            let first_at = state.first_at.unwrap_or(now);
            let waited = now.saturating_duration_since(first_at);
            state.generation += 1;
            if let Some(timer) = state.timer.take() {
                timer.abort();
            }
            if waited >= self.max_wait {
                state.first_at = None;
                immediate = Some(std::mem::take(&mut state.items));
            } else {
                let generation = state.generation;
                let wait = self.delay.min(self.max_wait.saturating_sub(waited));
                let state_ref = Arc::clone(&self.state);
                let run = Arc::clone(&self.run);
                state.timer = Some(self.handle.spawn(async move {
                    tokio::time::sleep(wait).await;
                    let batch = {
                        let mut state = state_ref.lock().unwrap_or_else(PoisonError::into_inner);
                        if state.generation != generation {
                            return;
                        }
                        state.timer = None;
                        state.first_at = None;
                        std::mem::take(&mut state.items)
                    };
                    if !batch.is_empty() {
                        run(batch);
                    }
                }));
            }
        }
        if let Some(batch) = immediate {
            (self.run)(batch);
        }
    }

    /// Runs pending items now (e.g. on shutdown or in tests).
    pub fn flush(&self) {
        let batch = {
            let mut state = self.lock();
            state.generation += 1;
            if let Some(timer) = state.timer.take() {
                timer.abort();
            }
            state.first_at = None;
            std::mem::take(&mut state.items)
        };
        if !batch.is_empty() {
            (self.run)(batch);
        }
    }

    /// Drops all pending items and the timer.
    pub fn cancel(&self) {
        let mut state = self.lock();
        state.generation += 1;
        if let Some(timer) = state.timer.take() {
            timer.abort();
        }
        state.first_at = None;
        state.items.clear();
    }

    /// Number of items waiting for the next flush.
    pub fn pending(&self) -> usize {
        self.lock().items.len()
    }
}

impl<T: Send + 'static> Drop for Coalescer<T> {
    fn drop(&mut self) {
        let mut state = self.lock();
        if let Some(timer) = state.timer.take() {
            timer.abort();
        }
        state.items.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    #[tokio::test(start_paused = true)]
    async fn coalescer_debounces_bursts() {
        let batches = Arc::new(StdMutex::new(Vec::<Vec<i32>>::new()));
        let captured = Arc::clone(&batches);
        let coalescer = Coalescer::new(
            move |items| captured.lock().expect("lock").push(items),
            Duration::from_millis(10),
            Duration::from_millis(100),
        );
        coalescer.add(1);
        coalescer.add(2);
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(5)).await;
        coalescer.add(3);
        tokio::task::yield_now().await; // let the timer task register its sleep
        assert_eq!(coalescer.pending(), 3);
        tokio::time::advance(Duration::from_millis(10)).await;
        tokio::task::yield_now().await;
        assert_eq!(*batches.lock().expect("lock"), vec![vec![1, 2, 3]]);
        assert_eq!(coalescer.pending(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn coalescer_flushes_at_most_max_wait() {
        let batches = Arc::new(StdMutex::new(Vec::<Vec<i32>>::new()));
        let captured = Arc::clone(&batches);
        let coalescer = Coalescer::new(
            move |items| captured.lock().expect("lock").push(items),
            Duration::from_millis(10),
            Duration::from_millis(12),
        );
        coalescer.add(1); // t=0, timer would fire at t=10
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(5)).await;
        coalescer.add(2); // t=5, timer reset to t=12 (max_wait cap)
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(4)).await;
        coalescer.add(3); // t=9, timer reset to t=12
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(3)).await; // t=12
        tokio::task::yield_now().await;
        assert_eq!(*batches.lock().expect("lock"), vec![vec![1, 2, 3]]);
    }

    #[tokio::test(start_paused = true)]
    async fn coalescer_flush_and_cancel() {
        let batches = Arc::new(StdMutex::new(Vec::<Vec<i32>>::new()));
        let captured = Arc::clone(&batches);
        let coalescer = Coalescer::new(
            move |items| captured.lock().expect("lock").push(items),
            Duration::from_millis(10),
            Duration::from_millis(100),
        );
        coalescer.add(1);
        coalescer.flush();
        assert_eq!(*batches.lock().expect("lock"), vec![vec![1]]);
        // The aborted timer must not fire a second batch.
        tokio::time::advance(Duration::from_millis(50)).await;
        assert_eq!(batches.lock().expect("lock").len(), 1);

        coalescer.add(2);
        coalescer.cancel();
        assert_eq!(coalescer.pending(), 0);
        tokio::time::advance(Duration::from_millis(50)).await;
        assert_eq!(batches.lock().expect("lock").len(), 1);
    }
}
