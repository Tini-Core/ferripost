//! Schedule background work after startup.
//!
//! Initialization (window creation, the database open) stays strictly before
//! the first paint; only the *autonomous* background stages
//! (`Network -> Ai -> Calendar -> Updates`) wait here:
//!
//! * one shot: the group starts exactly once; later signals are ignored,
//! * renderer signal first: `inbox_usable()` starts the group on a background
//!   thread so the foreground keeps painting,
//! * bounded fallback: without a signal (onboarding, hidden start) the group
//!   starts after `fallback_delay` — the wait is always bounded,
//! * error isolation: a panicking stage is caught and never blocks the rest,
//! * user actions are never deferred: `ensure(id)` starts one stage now,
//! * shutdown: `dispose()` cancels the [`CancellationToken`], drops pending
//!   stages and no stage starts afterwards.
//!
//! Stage closures must be lightweight: they kick off engines (sync, indexing,
//! reminder ticks) rather than running them inline.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

/// The autonomous background stages, in start order.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum BackgroundStageId {
    Network,
    Ai,
    Calendar,
    Updates,
}

impl BackgroundStageId {
    /// All stages in their canonical start order.
    pub const ALL: [Self; 4] = [Self::Network, Self::Ai, Self::Calendar, Self::Updates];
}

/// One stage: its id plus the start closure. The closure receives the
/// scheduler's [`CancellationToken`] so in-flight work stops on quit.
pub struct BackgroundStage {
    pub id: BackgroundStageId,
    pub start: Box<dyn FnOnce(CancellationToken) + Send>,
}

impl BackgroundStage {
    pub fn new(
        id: BackgroundStageId,
        start: impl FnOnce(CancellationToken) + Send + 'static,
    ) -> Self {
        Self {
            id,
            start: Box::new(start),
        }
    }
}

/// Why the group (or a single stage) started.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartupTrigger {
    /// The renderer reported the first usable inbox paint.
    InboxUsable,
    /// The bounded fallback delay elapsed without a signal.
    Fallback,
    /// A user-invoked action needed one stage immediately.
    UserAction,
}

/// A point-in-time copy of the scheduler state (for tests and diagnostics).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SchedulerSnapshot {
    pub armed: bool,
    pub started: bool,
    pub disposed: bool,
    pub trigger: Option<StartupTrigger>,
    pub ran: Vec<BackgroundStageId>,
    pub pending: Vec<BackgroundStageId>,
    /// Stages currently executing on the background thread.
    pub inflight: usize,
}

type StageStart = Box<dyn FnOnce(CancellationToken) + Send>;

struct Inner {
    stages: Vec<(BackgroundStageId, Option<StageStart>)>,
    armed: bool,
    armed_at: Option<Instant>,
    started: bool,
    disposed: bool,
    trigger: Option<StartupTrigger>,
    ran: Vec<BackgroundStageId>,
    buffered_signal: bool,
    inflight: usize,
}

impl Inner {
    fn pending_ids(&self) -> Vec<BackgroundStageId> {
        self.stages
            .iter()
            .filter(|(_, stage)| stage.is_some())
            .map(|(id, _)| *id)
            .collect()
    }

    fn take_stage(&mut self, id: BackgroundStageId) -> Option<StageStart> {
        self.stages
            .iter_mut()
            .find(|(stage_id, stage)| *stage_id == id && stage.is_some())
            .and_then(|(_, stage)| stage.take())
    }
}

/// Lock a mutex, recovering the inner value after a panic in a stage.
fn lock_ignore_poison<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The startup background scheduler. Always used through the `Arc` returned
/// by [`new`](Self::new); the composition root shares it with the shell
/// (which reports `inbox_usable`) and the quit path (which disposes it).
pub struct StartupBackgroundScheduler {
    inner: Mutex<Inner>,
    cancel: CancellationToken,
    fallback_delay: Duration,
}

impl StartupBackgroundScheduler {
    /// `fallback_delay` bounds the wait for the renderer's inbox signal
    /// (1,500 ms in the original implementation).
    pub fn new(stages: Vec<BackgroundStage>, fallback_delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                stages: stages
                    .into_iter()
                    .map(|stage| (stage.id, Some(stage.start)))
                    .collect(),
                armed: false,
                armed_at: None,
                started: false,
                disposed: false,
                trigger: None,
                ran: Vec::new(),
                buffered_signal: false,
                inflight: 0,
            }),
            cancel: CancellationToken::new(),
            fallback_delay,
        })
    }

    /// The token every stage receives; cancelled by [`dispose`](Self::dispose).
    pub fn cancellation(&self) -> CancellationToken {
        self.cancel.clone()
    }

    /// Arms the bounded fallback. A signal buffered before `arm` starts the
    /// group immediately.
    pub fn arm(self: &Arc<Self>) {
        {
            let mut inner = lock_ignore_poison(&self.inner);
            if inner.armed || inner.disposed {
                return;
            }
            inner.armed = true;
            inner.armed_at = Some(Instant::now());
            if !inner.buffered_signal {
                let scheduler = Arc::clone(self);
                drop(inner);
                std::thread::spawn(move || scheduler.fallback_loop());
                return;
            }
        }
        self.start_group(StartupTrigger::InboxUsable);
    }

    /// The renderer's "first inbox usable" signal. One shot; a signal that
    /// arrives before `arm` is buffered.
    pub fn inbox_usable(self: &Arc<Self>) {
        {
            let mut inner = lock_ignore_poison(&self.inner);
            if inner.disposed || inner.started {
                return;
            }
            if !inner.armed {
                inner.buffered_signal = true;
                return;
            }
        }
        self.start_group(StartupTrigger::InboxUsable);
    }

    /// A user-invoked action that needs one stage: runs it immediately on the
    /// caller's thread, never deferred. The rest of the group still waits for
    /// its trigger; the stage never runs twice.
    pub fn ensure(&self, id: BackgroundStageId) {
        let stage = {
            let mut inner = lock_ignore_poison(&self.inner);
            if inner.disposed {
                return;
            }
            inner.take_stage(id)
        };
        let Some(start) = stage else {
            return;
        };
        {
            let mut inner = lock_ignore_poison(&self.inner);
            if inner.trigger.is_none() {
                inner.trigger = Some(StartupTrigger::UserAction);
            }
            inner.inflight += 1;
        }
        run_stage(start, self.cancel.clone());
        let mut inner = lock_ignore_poison(&self.inner);
        inner.ran.push(id);
        inner.inflight -= 1;
    }

    /// Quit: cancels the token, drops every pending stage and prevents any
    /// further start. In-flight stages see the cancellation.
    pub fn dispose(&self) {
        self.cancel.cancel();
        let mut inner = lock_ignore_poison(&self.inner);
        inner.disposed = true;
        for (_, stage) in inner.stages.iter_mut() {
            stage.take();
        }
    }

    /// A point-in-time copy of the state.
    pub fn snapshot(&self) -> SchedulerSnapshot {
        let inner = lock_ignore_poison(&self.inner);
        SchedulerSnapshot {
            armed: inner.armed,
            started: inner.started,
            disposed: inner.disposed,
            trigger: inner.trigger,
            ran: inner.ran.clone(),
            pending: inner.pending_ids(),
            inflight: inner.inflight,
        }
    }

    /// The fallback thread: waits the bounded delay in small slices so a
    /// dispose lands promptly, then starts the group if no signal came.
    fn fallback_loop(self: Arc<Self>) {
        loop {
            if self.cancel.is_cancelled() {
                return;
            }
            let elapsed = {
                let inner = lock_ignore_poison(&self.inner);
                if inner.disposed || inner.started {
                    return;
                }
                inner.armed_at.map(|at| at.elapsed())
            };
            match elapsed {
                Some(elapsed) if elapsed >= self.fallback_delay => {
                    self.start_group(StartupTrigger::Fallback);
                    return;
                }
                Some(_) => std::thread::sleep(Duration::from_millis(5)),
                None => return,
            }
        }
    }

    /// One-shot group start: takes every pending stage and runs them in order
    /// on one background thread (each stage its own slice, panics isolated,
    /// cancellation checked between stages).
    fn start_group(self: &Arc<Self>, trigger: StartupTrigger) {
        let stages = {
            let mut inner = lock_ignore_poison(&self.inner);
            if inner.started || inner.disposed {
                return;
            }
            inner.started = true;
            if inner.trigger.is_none() {
                inner.trigger = Some(trigger);
            }
            inner
                .stages
                .iter_mut()
                .filter_map(|(id, stage)| stage.take().map(|start| (*id, start)))
                .collect::<Vec<_>>()
        };
        let scheduler = Arc::clone(self);
        std::thread::spawn(move || {
            for (id, start) in stages {
                if scheduler.cancel.is_cancelled() {
                    return;
                }
                {
                    let mut inner = lock_ignore_poison(&scheduler.inner);
                    inner.inflight += 1;
                }
                run_stage(start, scheduler.cancel.clone());
                let mut inner = lock_ignore_poison(&scheduler.inner);
                inner.ran.push(id);
                inner.inflight -= 1;
            }
        });
    }
}

/// Runs one stage, isolating panics so a throwing stage never blocks the
/// remaining stages (the original implementation logs and counts them).
fn run_stage(start: StageStart, cancel: CancellationToken) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| start(cancel)));
    if result.is_err() {
        eprintln!("startup background stage panicked; continuing with the rest");
    }
}
