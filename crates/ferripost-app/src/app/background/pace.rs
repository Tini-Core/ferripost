//! Keeps background AI out of the user's way.
//!
//! Sorting and indexing load the graphics chip and the processor for seconds.
//! While someone uses the computer they start only in a pause, and rest
//! between two pieces of work. When nobody is there they run without a break.
//! Work that the user asked for does not wait.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ferripost_macos::power;
use tokio::sync::Notify;
use tokio::time::Instant;

/// No key, click or scroll for this long counts as a pause.
const PAUSE: Duration = Duration::from_millis(1_500);
/// After this long without input nobody is waiting for the computer.
const AWAY: Duration = Duration::from_secs(60);
/// Mail is sorted at the latest after this wait, also while someone types on.
const LONGEST_WAIT: Duration = Duration::from_secs(45);
/// How often a hot computer or one that saves energy is asked again.
const STRAINED_CHECK: Duration = Duration::from_secs(30);
const LONGEST_REST: Duration = Duration::from_secs(20);

/// What the computer and its user do right now.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Surroundings {
    /// Time since the last input. `None` when that is unknown.
    pub since_input: Option<Duration>,
    pub on_battery: bool,
    /// Hot, or in the mode that saves energy.
    pub strained: bool,
}

impl Surroundings {
    fn now() -> Self {
        Self {
            since_input: power::since_last_input(),
            on_battery: power::on_battery(),
            strained: power::is_strained(),
        }
    }

    fn user_is_here(&self) -> bool {
        self.since_input.is_some_and(|since| since < AWAY)
    }

    /// How long to rest after work that took `worked`.
    fn rest(&self, worked: Duration) -> Duration {
        let share = match (self.user_is_here(), self.on_battery) {
            (_, true) => 3,
            (true, false) => 1,
            (false, false) => 0,
        };
        (worked * share).min(LONGEST_REST)
    }
}

pub(crate) struct Pace {
    look: Box<dyn Fn() -> Surroundings + Send + Sync>,
    /// The user asked for the work and waits for it.
    requested: AtomicBool,
    changed: Notify,
}

impl Default for Pace {
    fn default() -> Self {
        Self::new(Surroundings::now)
    }
}

impl Pace {
    pub(crate) fn new(look: impl Fn() -> Surroundings + Send + Sync + 'static) -> Self {
        Self {
            look: Box::new(look),
            requested: AtomicBool::new(false),
            changed: Notify::new(),
        }
    }

    /// With `true`, work goes on without pauses until `false`.
    pub(crate) fn set_requested(&self, requested: bool) {
        self.requested.store(requested, Ordering::Relaxed);
        self.changed.notify_waiters();
    }

    /// Waits for a good moment to begin a piece of work.
    pub(crate) async fn wait_for_pause(&self) {
        let latest = Instant::now() + LONGEST_WAIT;
        loop {
            let now = (self.look)();
            let wait = if now.strained {
                STRAINED_CHECK
            } else {
                match now.since_input {
                    Some(since) if since < PAUSE && Instant::now() < latest => PAUSE - since,
                    _ => return,
                }
            };
            if self.sleep(wait).await {
                return;
            }
        }
    }

    /// Leaves the computer to the user for a while after `worked`.
    pub(crate) async fn rest(&self, worked: Duration) {
        self.sleep((self.look)().rest(worked)).await;
    }

    /// Whether the sleep ended early, or did not begin, because the user waits.
    async fn sleep(&self, duration: Duration) -> bool {
        let changed = self.changed.notified();
        tokio::pin!(changed);
        // From here on no change is missed.
        changed.as_mut().enable();
        if self.requested.load(Ordering::Relaxed) {
            return true;
        }
        tokio::select! {
            _ = tokio::time::sleep(duration) => false,
            _ = changed => self.requested.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A pace whose surroundings the test sets. The input happened at a fixed
    /// moment, so time goes on for it.
    fn pace(on_battery: bool, strained: bool, input: Arc<Mutex<Option<Instant>>>) -> Pace {
        Pace::new(move || Surroundings {
            since_input: input.lock().expect("input").map(|at| at.elapsed()),
            on_battery,
            strained,
        })
    }

    async fn time(work: impl Future<Output = ()>) -> Duration {
        let started = Instant::now();
        work.await;
        started.elapsed()
    }

    #[tokio::test(start_paused = true)]
    async fn work_begins_in_a_pause_and_rests_while_someone_is_there() {
        let input = Arc::new(Mutex::new(Some(Instant::now())));
        let pace = pace(false, false, input.clone());
        assert!(time(pace.wait_for_pause()).await >= PAUSE);
        let worked = Duration::from_secs(4);
        assert!(time(pace.rest(worked)).await >= worked);
        tokio::time::advance(AWAY).await;
        assert_eq!(time(pace.wait_for_pause()).await, Duration::ZERO);
        assert!(time(pace.rest(worked)).await < Duration::from_millis(5));
    }

    #[tokio::test(start_paused = true)]
    async fn someone_who_types_on_does_not_stop_the_sorting_for_good() {
        // The last key is always just now.
        let pace = Pace::new(|| Surroundings {
            since_input: Some(Duration::ZERO),
            on_battery: false,
            strained: false,
        });
        let waited = time(pace.wait_for_pause()).await;
        assert!(waited >= LONGEST_WAIT && waited < LONGEST_WAIT + 2 * PAUSE);
    }

    #[tokio::test(start_paused = true)]
    async fn battery_means_longer_rests() {
        let pace = pace(true, false, Arc::default());
        assert!(time(pace.rest(Duration::from_secs(1))).await >= Duration::from_secs(3));
        let long = time(pace.rest(Duration::from_secs(600))).await;
        assert!(long < LONGEST_REST + Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn work_that_was_asked_for_does_not_wait() {
        let pace = Arc::new(pace(true, true, Arc::default()));
        let waiting = tokio::spawn({
            let pace = pace.clone();
            async move { pace.wait_for_pause().await }
        });
        tokio::time::sleep(Duration::from_secs(300)).await;
        assert!(!waiting.is_finished(), "a hot computer waits");
        pace.set_requested(true);
        waiting.await.expect("ends at once");
        assert_eq!(
            time(pace.rest(Duration::from_secs(9))).await,
            Duration::ZERO
        );
    }
}
