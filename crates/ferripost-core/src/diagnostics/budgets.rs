//! The performance budgets: is the app as fast as it should be? They are always
//! measured, so that there are numbers when the app felt slow. That is cheap,
//! because only the last launches and a few times of each are kept.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::timings::{ms, round};

const FILE_FORMAT: &str = "ferripost-performance-budgets/1";
/// Launches whose start time is kept.
const MAX_LAUNCHES: usize = 50;
/// Launches of which the single operations are kept too.
const MAX_DETAILED: usize = 10;
const MAX_SAMPLES: usize = 100;
/// Longer is a sleeping computer or a missing connection, not a slow app.
const MAX_SAMPLE: Duration = Duration::from_secs(120);

/// The phases and operations that can make a moment feel slow.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Pool {
    DbOpen,
    DbMigrate,
    Services,
    Window,
    /// Another folder, account or filter, until the list is on the screen.
    FolderSwitch,
    /// A mail that is on this device.
    ThreadOpen,
    /// A mail whose text the server had to send first.
    ThreadFetch,
    /// The longest wait for the main thread within two seconds.
    MainThread,
}

impl Pool {
    /// The name of the operation in the list and the export.
    pub fn operation(self) -> &'static str {
        match self {
            Self::DbOpen => "start.database",
            Self::DbMigrate => "start.migration",
            Self::Services => "start.services",
            Self::Window => "start.window",
            Self::FolderSwitch => "ui.folder",
            Self::ThreadOpen => "ui.thread",
            Self::ThreadFetch => "ui.thread.fetched",
            Self::MainThread => "ui.wait",
        }
    }

    /// What the user waits for while everything needed is on this device.
    fn is_cached_interaction(self) -> bool {
        matches!(self, Self::FolderSwitch | Self::ThreadOpen)
    }
}

/// Times in ms, apart for a quiet app and one that syncs or uses AI.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Samples {
    idle: Vec<f64>,
    busy: Vec<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Launch {
    started_at_ms: i64,
    /// The app was running already and only the window was built again.
    warm: bool,
    inbox_ms: Option<f64>,
    #[serde(default)]
    pools: BTreeMap<Pool, Samples>,
}

#[derive(Deserialize, Serialize)]
struct Stored {
    format: String,
    launches: Vec<Launch>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BudgetId {
    ColdLaunch,
    WarmLaunch,
    CachedInteraction,
    /// How much slower the app reacts while it syncs or uses AI.
    ExtraUnderLoad,
    MainThreadUnderLoad,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BudgetStatus {
    Pass,
    Fail,
    /// Too few times for a verdict.
    Insufficient,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BudgetResult {
    pub id: BudgetId,
    /// 95 or 99.
    pub percentile: u8,
    pub threshold_ms: f64,
    pub measured_ms: Option<f64>,
    /// The time without load, for `ExtraUnderLoad`.
    pub baseline_ms: Option<f64>,
    pub samples: usize,
    pub status: BudgetStatus,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PoolSummary {
    pub pool: Pool,
    pub count: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct BudgetReport {
    /// Whether this launch is a warm one. `None` before the first launch.
    pub warm: Option<bool>,
    pub launches: usize,
    pub results: Vec<BudgetResult>,
    /// The slowest first.
    pub pools: Vec<PoolSummary>,
    pub idle_clicks: usize,
    pub busy_clicks: usize,
    pub main_thread_windows: usize,
}

fn percentile(samples: &[f64], percent: u8) -> Option<f64> {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = (sorted.len() * usize::from(percent)).div_ceil(100);
    sorted.get(rank.saturating_sub(1)).copied()
}

fn verdict(
    id: BudgetId,
    percentile: u8,
    threshold_ms: f64,
    min_samples: usize,
    samples: usize,
    measured_ms: Option<f64>,
) -> BudgetResult {
    let status = match measured_ms {
        Some(measured) if samples >= min_samples => {
            if measured <= threshold_ms {
                BudgetStatus::Pass
            } else {
                BudgetStatus::Fail
            }
        }
        _ => BudgetStatus::Insufficient,
    };
    BudgetResult {
        id,
        percentile,
        threshold_ms,
        measured_ms,
        baseline_ms: None,
        samples,
        status,
    }
}

/// The last launches with their times, the oldest first.
#[derive(Debug, Default)]
pub struct Budgets {
    launches: Vec<Launch>,
}

impl Budgets {
    /// Adds what earlier launches left. An unreadable file counts as none.
    pub fn load(&mut self, file: &Path) {
        let stored = std::fs::read(file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Stored>(&bytes).ok())
            .filter(|stored| stored.format == FILE_FORMAT);
        let mut launches = stored.map(|stored| stored.launches).unwrap_or_default();
        let is_sound = |ms: &f64| (0. ..=super::timings::ms(MAX_SAMPLE)).contains(ms);
        for launch in &mut launches {
            launch.inbox_ms = launch.inbox_ms.filter(is_sound);
            for samples in launch.pools.values_mut() {
                for list in [&mut samples.idle, &mut samples.busy] {
                    list.retain(is_sound);
                    list.truncate(MAX_SAMPLES);
                }
            }
        }
        launches.append(&mut self.launches);
        self.launches = launches;
        self.trim();
    }

    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        let stored = Stored {
            format: FILE_FORMAT.to_owned(),
            launches: self.launches.clone(),
        };
        super::write_private(file, &serde_json::to_vec(&stored)?)
    }

    fn trim(&mut self) {
        let extra = self.launches.len().saturating_sub(MAX_LAUNCHES);
        self.launches.drain(..extra);
        let old = self.launches.len().saturating_sub(MAX_DETAILED);
        for launch in &mut self.launches[..old] {
            launch.pools.clear();
        }
    }

    pub fn begin_launch(&mut self, warm: bool, now_ms: i64) {
        self.launches.push(Launch {
            started_at_ms: now_ms,
            warm,
            inbox_ms: None,
            pools: BTreeMap::new(),
        });
        self.trim();
    }

    /// Forgets everything and goes on with this launch.
    pub(super) fn clear(&mut self, now_ms: i64) {
        if let Some(warm) = self.launches.last().map(|launch| launch.warm) {
            self.launches.clear();
            self.begin_launch(warm, now_ms);
        }
    }

    /// The inbox of this launch can be used. Only the first time counts.
    pub fn inbox_ready(&mut self, took: Duration) {
        if let Some(launch) = self.launches.last_mut()
            && launch.inbox_ms.is_none()
            && took <= MAX_SAMPLE
        {
            launch.inbox_ms = Some(round(ms(took)));
        }
    }

    pub(super) fn add(&mut self, pool: Pool, took: Duration, busy: bool) {
        let Some(launch) = self.launches.last_mut().filter(|_| took <= MAX_SAMPLE) else {
            return;
        };
        let samples = launch.pools.entry(pool).or_default();
        let list = if busy {
            &mut samples.busy
        } else {
            &mut samples.idle
        };
        if list.len() == MAX_SAMPLES {
            list.remove(0);
        }
        list.push(round(ms(took)));
    }

    fn times(&self, wanted: impl Fn(Pool) -> bool) -> (Vec<f64>, Vec<f64>) {
        let (mut idle, mut busy) = (Vec::new(), Vec::new());
        for launch in &self.launches {
            for (_, samples) in launch.pools.iter().filter(|(pool, _)| wanted(**pool)) {
                idle.extend(&samples.idle);
                busy.extend(&samples.busy);
            }
        }
        (idle, busy)
    }

    pub fn report(&self) -> BudgetReport {
        let starts = |warm| -> Vec<f64> {
            self.launches
                .iter()
                .filter(|launch| launch.warm == warm)
                .filter_map(|launch| launch.inbox_ms)
                .collect()
        };
        let (cold, warm) = (starts(false), starts(true));
        let (idle, busy) = self.times(Pool::is_cached_interaction);
        let all = [idle.as_slice(), busy.as_slice()].concat();
        let (_, waits) = self.times(|pool| pool == Pool::MainThread);

        let baseline = percentile(&idle, 95);
        let extra = percentile(&busy, 95)
            .zip(baseline)
            .map(|(busy, idle)| round(busy - idle));
        // Few times without load say nothing about the difference.
        let compared = if idle.len() < 5 { 0 } else { busy.len() };
        let results = vec![
            verdict(
                BudgetId::ColdLaunch,
                95,
                1_500.,
                1,
                cold.len(),
                percentile(&cold, 95),
            ),
            verdict(
                BudgetId::WarmLaunch,
                95,
                750.,
                1,
                warm.len(),
                percentile(&warm, 95),
            ),
            verdict(
                BudgetId::CachedInteraction,
                95,
                150.,
                5,
                all.len(),
                percentile(&all, 95),
            ),
            BudgetResult {
                samples: busy.len(),
                baseline_ms: baseline,
                ..verdict(BudgetId::ExtraUnderLoad, 95, 50., 5, compared, extra)
            },
            verdict(
                BudgetId::MainThreadUnderLoad,
                99,
                25.,
                3,
                waits.len(),
                percentile(&waits, 99),
            ),
        ];
        BudgetReport {
            warm: self.launches.last().map(|launch| launch.warm),
            launches: self.launches.len(),
            results,
            pools: self.pools(),
            idle_clicks: idle.len(),
            busy_clicks: busy.len(),
            main_thread_windows: waits.len(),
        }
    }

    fn pools(&self) -> Vec<PoolSummary> {
        let mut merged: BTreeMap<Pool, Vec<f64>> = BTreeMap::new();
        for (pool, samples) in self.launches.iter().flat_map(|launch| &launch.pools) {
            let times = merged.entry(*pool).or_default();
            times.extend(&samples.idle);
            times.extend(&samples.busy);
        }
        let mut summaries: Vec<_> = merged
            .into_iter()
            .filter_map(|(pool, times)| {
                Some(PoolSummary {
                    pool,
                    count: times.len(),
                    p50_ms: percentile(&times, 50)?,
                    p95_ms: percentile(&times, 95)?,
                    max_ms: percentile(&times, 100)?,
                })
            })
            .collect();
        summaries.sort_by(|a, b| b.p95_ms.total_cmp(&a.p95_ms).then(b.count.cmp(&a.count)));
        summaries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn millis(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn result(budgets: &Budgets, id: BudgetId) -> BudgetResult {
        let report = budgets.report();
        let found = report.results.into_iter().find(|result| result.id == id);
        found.expect("every budget is reported")
    }

    #[test]
    fn a_percentile_is_one_of_the_times() {
        assert_eq!(percentile(&[], 95), None);
        assert_eq!(percentile(&[3.], 95), Some(3.));
        let hundred: Vec<f64> = (1..=100).rev().map(f64::from).collect();
        assert_eq!(percentile(&hundred, 50), Some(50.));
        assert_eq!(percentile(&hundred, 95), Some(95.));
        assert_eq!(percentile(&hundred, 100), Some(100.));
    }

    #[test]
    fn cold_and_warm_launches_have_their_own_budget() {
        let mut budgets = Budgets::default();
        budgets.inbox_ready(millis(5));
        assert_eq!(budgets.report().warm, None, "no launch, nothing to time");

        budgets.begin_launch(false, 1);
        budgets.inbox_ready(millis(1_500));
        budgets.inbox_ready(millis(9_000));
        let cold = result(&budgets, BudgetId::ColdLaunch);
        assert_eq!(cold.measured_ms, Some(1_500.), "the first time counts");
        assert_eq!(cold.status, BudgetStatus::Pass, "the limit still passes");
        let warm = result(&budgets, BudgetId::WarmLaunch);
        assert_eq!(warm.status, BudgetStatus::Insufficient);

        budgets.begin_launch(true, 2);
        budgets.inbox_ready(millis(751));
        let warm = result(&budgets, BudgetId::WarmLaunch);
        assert_eq!(warm.status, BudgetStatus::Fail);
        assert_eq!(budgets.report().warm, Some(true));
    }

    #[test]
    fn the_extra_time_under_load_needs_times_of_both_kinds() {
        let mut budgets = Budgets::default();
        budgets.begin_launch(false, 1);
        for _ in 0..5 {
            budgets.add(Pool::FolderSwitch, millis(90), true);
        }
        budgets.add(Pool::ThreadOpen, millis(20), false);
        let extra = result(&budgets, BudgetId::ExtraUnderLoad);
        assert_eq!(extra.status, BudgetStatus::Insufficient);
        assert_eq!(extra.samples, 5);
        for _ in 0..4 {
            budgets.add(Pool::ThreadOpen, millis(20), false);
        }
        // Fetching a mail depends on the server and is no cached click.
        budgets.add(Pool::ThreadFetch, millis(5_000), true);
        let extra = result(&budgets, BudgetId::ExtraUnderLoad);
        assert_eq!(extra.measured_ms, Some(70.));
        assert_eq!(extra.baseline_ms, Some(20.));
        assert_eq!(extra.status, BudgetStatus::Fail);
        let cached = result(&budgets, BudgetId::CachedInteraction);
        assert_eq!((cached.samples, cached.status), (10, BudgetStatus::Pass));
        let report = budgets.report();
        assert_eq!((report.idle_clicks, report.busy_clicks), (5, 5));
        assert_eq!(report.pools[0].pool, Pool::ThreadFetch, "slowest first");
    }

    #[test]
    fn a_time_after_sleep_or_without_a_connection_does_not_count() {
        let mut budgets = Budgets::default();
        budgets.begin_launch(false, 1);
        budgets.add(Pool::ThreadFetch, MAX_SAMPLE + millis(1), false);
        budgets.inbox_ready(MAX_SAMPLE + millis(1));
        assert!(budgets.report().pools.is_empty());
        let cold = result(&budgets, BudgetId::ColdLaunch);
        assert_eq!(cold.measured_ms, None);
    }

    #[test]
    fn the_history_stays_small_and_survives_a_restart() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("performance").join("budgets.json");
        let mut budgets = Budgets::default();
        for launch in 0..60 {
            budgets.begin_launch(false, launch);
            for _ in 0..150 {
                budgets.add(Pool::ThreadOpen, millis(3), false);
            }
        }
        let report = budgets.report();
        assert_eq!(report.launches, MAX_LAUNCHES);
        assert_eq!(report.idle_clicks, MAX_DETAILED * MAX_SAMPLES);
        budgets.save(&file).expect("save");

        let mut next = Budgets::default();
        next.begin_launch(true, 99);
        next.load(&file);
        let report = next.report();
        assert_eq!(report.warm, Some(true), "this launch stays the last one");
        assert_eq!(report.launches, MAX_LAUNCHES);
        assert_eq!(report.idle_clicks, (MAX_DETAILED - 1) * MAX_SAMPLES);
    }

    #[test]
    fn a_damaged_file_is_ignored() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("budgets.json");
        for text in [
            "{",
            r#"{"format":"other/1","launches":[]}"#,
            r#"{"format":"ferripost-performance-budgets/1","launches":[{"started_at_ms":1,
                "warm":false,"inbox_ms":-5,"pools":{"threadOpen":{"idle":[1e300,-1]}}}]}"#,
        ] {
            std::fs::write(&file, text).expect("write");
            let mut budgets = Budgets::default();
            budgets.load(&file);
            assert!(budgets.times(|_| true).0.is_empty());
            let cold = result(&budgets, BudgetId::ColdLaunch);
            assert_eq!(cold.measured_ms, None);
        }
    }
}
