//! Watches how fast the app is while it runs (Settings › Help, expert mode).
//!
//! Every five seconds the monitor notes how much the app works. The start and
//! the clicks are timed until their result is on the screen. All of it stays
//! in the `diagnostics` folder of this device.

use std::cell::Cell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use ferripost_core::{
    LoadSample, Pool, TimingSnapshot, is_working, performance, record_pool, write_private,
};
use gpui::{App, AsyncApp, Global, IntoElement, Styled, canvas, px};
use serde::Serialize;

const SAMPLE_EVERY: Duration = Duration::from_secs(5);
/// One hour.
const MAX_SAMPLES: usize = 720;
const SAVE_EVERY: Duration = Duration::from_secs(300);
const KEPT_SESSIONS: usize = 5;
const PING_EVERY: Duration = Duration::from_millis(100);
/// How often to look whether there is something to measure.
const IDLE_CHECK: Duration = Duration::from_secs(1);
/// The main thread counts for its budget in pieces of this length.
const WINDOW: Duration = Duration::from_secs(2);

static PROCESS_START: OnceLock<Instant> = OnceLock::new();

/// When the app started. `main` calls this first.
pub fn process_start() -> Instant {
    *PROCESS_START.get_or_init(Instant::now)
}

fn budgets_file(folder: &Path) -> PathBuf {
    folder.join("budgets.json")
}

/// Starts the measurements of this launch, before the database opens.
pub fn begin_launch(folder: &Path) {
    performance(|p| {
        p.timings.enabled = true;
        p.budgets.load(&budgets_file(folder));
        p.budgets
            .begin_launch(false, chrono::Local::now().timestamp_millis());
    });
}

/// The user unlocked the running app, and the inbox is loaded again.
pub fn begin_warm_launch() -> Instant {
    performance(|p| {
        p.budgets
            .begin_launch(true, chrono::Local::now().timestamp_millis());
    });
    Instant::now()
}

/// A run of the app as it is stored.
#[derive(Serialize)]
struct Session<'a> {
    started_at_ms: i64,
    timings: TimingSnapshot,
    samples: &'a VecDeque<LoadSample>,
}

/// Everything that was noted since the start.
pub(crate) struct Monitor {
    folder: PathBuf,
    samples: VecDeque<LoadSample>,
    /// The panel is on the screen, so the main thread is measured as well.
    pub(super) watched: Cell<bool>,
    saved_at: Instant,
}

impl Global for Monitor {}

impl Monitor {
    pub(super) fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            samples: VecDeque::new(),
            watched: Cell::new(false),
            saved_at: Instant::now(),
        }
    }

    pub(super) fn samples(&self) -> &VecDeque<LoadSample> {
        &self.samples
    }

    pub(super) fn add(&mut self, sample: LoadSample) {
        if self.samples.len() == MAX_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    /// The stored runs, oldest first, without this one.
    pub(super) fn earlier_sessions(&self) -> Vec<PathBuf> {
        let current = session_name(performance(|p| p.timings.snapshot()).started_at_ms);
        let mut sessions = session_files(&self.folder);
        sessions.retain(|file| file.file_name().is_none_or(|name| *name != *current));
        sessions
    }

    /// Stores this run and the budgets.
    fn save(&self) -> std::io::Result<()> {
        let (measuring, timings) = performance(|p| {
            p.budgets.save(&budgets_file(&self.folder))?;
            std::io::Result::Ok((p.timings.enabled, p.timings.snapshot()))
        })?;
        if !measuring {
            return Ok(());
        }
        let session = Session {
            started_at_ms: timings.started_at_ms,
            timings,
            samples: &self.samples,
        };
        let file = self.folder.join(session_name(session.started_at_ms));
        write_private(&file, &serde_json::to_vec(&session)?)?;
        let sessions = session_files(&self.folder);
        for old in &sessions[..sessions.len().saturating_sub(KEPT_SESSIONS)] {
            std::fs::remove_file(old)?;
        }
        Ok(())
    }

    /// Deletes all measurements, also the stored ones.
    pub(super) fn clear(&mut self) -> std::io::Result<()> {
        performance(|p| p.clear());
        self.samples.clear();
        match std::fs::remove_dir_all(&self.folder) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

fn session_name(started_at_ms: i64) -> String {
    format!("session-{started_at_ms}.json")
}

fn session_files(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|file| {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            name.starts_with("session-") && name.ends_with(".json")
        })
        .collect();
    files.sort();
    files
}

/// Watches the app until it quits.
pub fn start(folder: PathBuf, enabled: bool, cx: &mut App) {
    performance(|p| p.timings.enabled = enabled);
    cx.set_global(Monitor::new(folder));
    cx.on_app_quit(|cx| {
        report_unsaved(cx.global::<Monitor>().save());
        async {}
    })
    .detach();
    cx.spawn(async move |cx| watch(cx).await).detach();
}

fn report_unsaved(result: std::io::Result<()>) {
    if let Err(error) = result {
        eprintln!("ferripost: measurements not saved: {error}");
    }
}

/// The counters at the start of a sample.
struct Counters {
    at: Instant,
    cpu: Option<Duration>,
    sql: (u64, f64),
}

impl Counters {
    fn read() -> Self {
        Self {
            at: Instant::now(),
            cpu: ferripost_macos::process::cpu_time(),
            sql: performance(|p| p.timings.query_total()),
        }
    }

    /// What happened from here until `now`.
    fn sample(&self, now: &Self, waits: &mut [f64]) -> LoadSample {
        let took = now.at.duration_since(self.at).as_secs_f64();
        waits.sort_by(f64::total_cmp);
        LoadSample {
            at_ms: chrono::Local::now().timestamp_millis(),
            cpu_percent: self
                .cpu
                .zip(now.cpu)
                .map(|(before, now)| now.saturating_sub(before).as_secs_f64() / took * 100.),
            memory_mb: ferripost_macos::process::memory()
                .map(|bytes| bytes as f64 / (1024. * 1024.)),
            main_thread_p99_ms: p99(waits),
            main_thread_max_ms: waits.last().copied(),
            // The counters start again when the user deletes everything.
            sql_calls: now.sql.0.saturating_sub(self.sql.0),
            sql_ms: (now.sql.1 - self.sql.1).max(0.),
        }
    }
}

fn p99(sorted: &[f64]) -> Option<f64> {
    let rank = (sorted.len() * 99).div_ceil(100);
    sorted.get(rank.checked_sub(1)?).copied()
}

async fn watch(cx: &mut AsyncApp) {
    let clock = cx.background_executor().clone();
    let mut before = Counters::read();
    let mut waits = Vec::new();
    // The waits of the current piece, all of them under load.
    let mut window: Vec<f64> = Vec::new();
    let mut window_start = Instant::now();
    loop {
        let working = is_working();
        let Ok(watched) = cx.read_global(|monitor: &Monitor, _| monitor.watched.get()) else {
            return;
        };
        if working || watched {
            let timer = clock.clone();
            let ready = clock
                .spawn(async move {
                    timer.timer(PING_EVERY).await;
                    Instant::now()
                })
                .await;
            let wait = ready.elapsed().as_secs_f64() * 1000.;
            waits.push(wait);
            if !working {
                window.clear();
            } else {
                if window.is_empty() {
                    window_start = Instant::now();
                }
                window.push(wait);
                if window_start.elapsed() >= WINDOW {
                    window.sort_by(f64::total_cmp);
                    if let Some(wait) = p99(&window) {
                        record_pool(Pool::MainThread, Duration::from_secs_f64(wait / 1000.));
                    }
                    window.clear();
                }
            }
        } else {
            window.clear();
            clock.timer(IDLE_CHECK).await;
        }
        if before.at.elapsed() < SAMPLE_EVERY {
            continue;
        }
        let now = Counters::read();
        let sample = before.sample(&now, &mut waits);
        waits.clear();
        before = now;
        // The window looks at the new numbers, and says if the panel is open.
        let updated = cx.update_global(|monitor: &mut Monitor, _| {
            monitor.watched.set(false);
            if performance(|p| p.timings.enabled) {
                monitor.add(sample);
            }
            if monitor.saved_at.elapsed() >= SAVE_EVERY {
                monitor.saved_at = Instant::now();
                report_unsaved(monitor.save());
            }
        });
        if updated.is_err() {
            return;
        }
    }
}

/// What the user waits for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Wait {
    Nothing,
    /// The data is on its way.
    Loading(Pool, Instant),
    /// The next picture shows it.
    Loaded(Pool, Instant),
}

/// Times the start and the clicks until their result is painted.
#[derive(Clone)]
pub(crate) struct PaintWatch {
    launch: Rc<Cell<Wait>>,
    click: Rc<Cell<Wait>>,
}

impl Default for PaintWatch {
    fn default() -> Self {
        Self {
            launch: Rc::new(Cell::new(Wait::Nothing)),
            click: Rc::new(Cell::new(Wait::Nothing)),
        }
    }
}

impl PaintWatch {
    /// The inbox is still empty, because the app only started then.
    pub(crate) fn launched(&self, at: Instant) {
        self.launch.set(Wait::Loading(Pool::FolderSwitch, at));
    }

    /// The user clicked on a folder or a mail.
    pub(crate) fn clicked(&self, what: Pool) {
        self.click.set(Wait::Loading(what, Instant::now()));
    }

    pub(super) fn list_loaded(&self) {
        for wait in [&self.launch, &self.click] {
            if let Wait::Loading(Pool::FolderSwitch, since) = wait.get() {
                wait.set(Wait::Loaded(Pool::FolderSwitch, since));
            }
        }
    }

    pub(super) fn mail_loaded(&self, complete: bool) {
        match self.click.get() {
            // The mail is only open once its text came from the server.
            Wait::Loading(Pool::ThreadOpen, since) if !complete => {
                self.click.set(Wait::Loading(Pool::ThreadFetch, since));
            }
            Wait::Loading(what @ (Pool::ThreadOpen | Pool::ThreadFetch), since) if complete => {
                self.click.set(Wait::Loaded(what, since));
            }
            _ => {}
        }
    }

    /// It did not work, so it says nothing about the speed.
    pub(super) fn failed(&self) {
        self.click.set(Wait::Nothing);
    }

    fn painted(&self) {
        if let Wait::Loaded(_, since) = self.launch.get() {
            self.launch.set(Wait::Nothing);
            performance(|p| p.budgets.inbox_ready(since.elapsed()));
        }
        if let Wait::Loaded(what, since) = self.click.get() {
            self.click.set(Wait::Nothing);
            record_pool(what, since.elapsed());
        }
    }

    /// Invisible. It has to come last in the window, so that it is painted
    /// after everything else.
    pub(crate) fn marker(&self) -> Option<impl IntoElement + use<>> {
        let waits = [self.launch.get(), self.click.get()];
        waits
            .iter()
            .any(|wait| matches!(wait, Wait::Loaded(..)))
            .then(|| {
                let watch = self.clone();
                canvas(|_, _, _| (), move |_, (), _, _| watch.painted())
                    .absolute()
                    .size(px(0.))
            })
    }
}

/// The measurements belong to the whole process, so tests that count or delete
/// them take turns.
#[cfg(test)]
pub(super) static STORE_IN_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(at_ms: i64) -> LoadSample {
        LoadSample {
            at_ms,
            cpu_percent: Some(3.),
            memory_mb: Some(120.),
            main_thread_p99_ms: None,
            main_thread_max_ms: None,
            sql_calls: 2,
            sql_ms: 0.4,
        }
    }

    #[test]
    fn a_mail_counts_as_open_when_its_text_is_there() {
        let watch = PaintWatch::default();
        watch.clicked(Pool::ThreadOpen);
        watch.list_loaded();
        assert!(watch.marker().is_none());
        watch.mail_loaded(false);
        assert!(watch.marker().is_none());
        watch.mail_loaded(true);
        assert!(matches!(
            watch.click.get(),
            Wait::Loaded(Pool::ThreadFetch, _)
        ));
        watch.painted();
        assert!(watch.marker().is_none());
        // A sync loads the open mail again, and nobody waits for it.
        watch.mail_loaded(true);
        assert!(watch.marker().is_none());
    }

    #[test]
    fn a_failed_click_is_forgotten() {
        let watch = PaintWatch::default();
        watch.clicked(Pool::FolderSwitch);
        watch.failed();
        watch.list_loaded();
        assert!(watch.marker().is_none());
    }

    #[test]
    fn only_the_last_runs_and_the_last_hour_are_kept() {
        let _store = STORE_IN_TESTS.lock();
        let folder = tempfile::tempdir().expect("folder");
        for started in 1_700_000_000_001..=1_700_000_000_007 {
            std::fs::write(folder.path().join(session_name(started)), "{}").expect("write");
        }
        performance(|p| p.timings.enabled = true);
        let mut monitor = Monitor::new(folder.path().to_owned());
        for at in 0..800 {
            monitor.add(sample(at));
        }
        assert_eq!(monitor.samples().len(), MAX_SAMPLES);
        monitor.save().expect("save");
        assert_eq!(session_files(folder.path()).len(), KEPT_SESSIONS);
        assert_eq!(monitor.earlier_sessions().len(), KEPT_SESSIONS - 1);
        assert!(budgets_file(folder.path()).exists());
    }

    #[test]
    fn the_load_is_measured_between_two_moments() {
        let before = Counters {
            at: Instant::now(),
            cpu: Some(Duration::from_secs(10)),
            sql: (5, 20.),
        };
        let after = Counters {
            at: before.at + Duration::from_secs(5),
            cpu: Some(Duration::from_secs(11)),
            sql: (9, 32.),
        };
        let sample = before.sample(&after, &mut [4., 1., 2.]);
        assert_eq!(sample.cpu_percent, Some(20.));
        assert_eq!(sample.main_thread_max_ms, Some(4.));
        assert_eq!((sample.sql_calls, sample.sql_ms), (4, 12.));
        // Deleting the measurements starts the counters again.
        assert_eq!(after.sample(&before, &mut []).sql_calls, 0);
    }
}
