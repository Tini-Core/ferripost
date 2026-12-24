//! How long the operations of the app and its database queries take. Only the
//! names of operations, SQL without its values and numbers are kept.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use serde::Serialize;

/// Upper ends of the ranges in ms. Whatever is longer goes into one more range.
const RANGES_MS: [f64; 14] = [
    1., 2., 5., 10., 25., 50., 100., 250., 500., 1_000., 2_500., 5_000., 10_000., 30_000.,
];
/// Slow enough to be listed on its own.
const SLOW: Duration = Duration::from_millis(100);
const MAX_SLOW: usize = 100;
const MAX_QUERIES: usize = 1_000;
const MAX_QUERY_CHARS: usize = 400;
const OTHER: &str = "(other)";

pub(super) fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.
}

/// Two places are plenty for a time in ms.
pub(super) fn round(value: f64) -> f64 {
    (value * 100.).round() / 100.
}

#[derive(Clone, Debug, Default)]
struct Histogram {
    count: u64,
    total_ms: f64,
    max_ms: f64,
    ranges: [u64; RANGES_MS.len() + 1],
}

impl Histogram {
    fn add(&mut self, ms: f64) {
        self.count += 1;
        self.total_ms += ms;
        self.max_ms = self.max_ms.max(ms);
        self.ranges[RANGES_MS.partition_point(|end| *end < ms)] += 1;
    }

    /// The upper end of the range that holds this percentile, so it is never
    /// too low.
    fn percentile(&self, share: f64) -> f64 {
        let wanted = share * self.count as f64;
        let mut seen = 0;
        for (range, count) in self.ranges.iter().enumerate() {
            seen += count;
            if seen as f64 >= wanted {
                return RANGES_MS
                    .get(range)
                    .map_or(self.max_ms, |end| end.min(self.max_ms));
            }
        }
        self.max_ms
    }
}

/// All runs of one operation or query.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TimingSummary {
    pub name: String,
    pub count: u64,
    pub total_ms: f64,
    pub max_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
}

/// One run that took long.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SlowEvent {
    pub name: String,
    pub ms: f64,
    pub at_ms: i64,
}

/// What was measured since the start or the last deletion.
#[derive(Clone, Debug, Serialize)]
pub struct TimingSnapshot {
    pub started_at_ms: i64,
    pub operations: Vec<TimingSummary>,
    pub queries: Vec<TimingSummary>,
    pub slow: Vec<SlowEvent>,
}

#[derive(Debug)]
pub struct Timings {
    pub enabled: bool,
    started_at_ms: i64,
    operations: BTreeMap<&'static str, Histogram>,
    queries: HashMap<String, Histogram>,
    query_total: (u64, f64),
    slow: Vec<SlowEvent>,
}

impl Timings {
    pub(super) fn new(now_ms: i64) -> Self {
        Self {
            enabled: false,
            started_at_ms: now_ms,
            operations: BTreeMap::new(),
            queries: HashMap::new(),
            query_total: (0, 0.),
            slow: Vec::new(),
        }
    }

    /// Forgets all measurements and goes on measuring.
    pub(super) fn clear(&mut self, now_ms: i64) {
        *self = Self {
            enabled: self.enabled,
            ..Self::new(now_ms)
        };
    }

    pub(super) fn operation(&mut self, name: &'static str, took: Duration, now_ms: i64) {
        if !self.enabled {
            return;
        }
        self.operations.entry(name).or_default().add(ms(took));
        self.note_slow(name, took, now_ms);
    }

    pub(super) fn query(&mut self, sql: &str, took: Duration, now_ms: i64) {
        if !self.enabled || !is_plain_query(sql) {
            return;
        }
        let took_ms = ms(took);
        self.query_total.0 += 1;
        self.query_total.1 += took_ms;
        let mut name = without_values(sql);
        if !self.queries.contains_key(&name) && self.queries.len() >= MAX_QUERIES {
            OTHER.clone_into(&mut name);
        }
        if took >= SLOW {
            let short: String = name.chars().take(160).collect();
            self.note_slow(&format!("sql: {short}"), took, now_ms);
        }
        self.queries.entry(name).or_default().add(took_ms);
    }

    fn note_slow(&mut self, name: &str, took: Duration, now_ms: i64) {
        if took < SLOW {
            return;
        }
        self.slow.push(SlowEvent {
            name: name.to_owned(),
            ms: round(ms(took)),
            at_ms: now_ms,
        });
        if self.slow.len() > MAX_SLOW * 2 {
            self.sort_slow();
        }
    }

    /// Keeps the slowest, and the latest of equally slow ones.
    fn sort_slow(&mut self) {
        self.slow
            .sort_by(|a, b| b.ms.total_cmp(&a.ms).then(b.at_ms.cmp(&a.at_ms)));
        self.slow.truncate(MAX_SLOW);
    }

    /// How many queries ran since the start, and their time in ms.
    pub fn query_total(&self) -> (u64, f64) {
        self.query_total
    }

    /// The most expensive first.
    pub fn snapshot(&mut self) -> TimingSnapshot {
        self.sort_slow();
        let operations = self.operations.iter().map(|(name, h)| summary(name, h));
        let queries = self.queries.iter().map(|(name, h)| summary(name, h));
        TimingSnapshot {
            started_at_ms: self.started_at_ms,
            operations: most_expensive_first(operations.collect()),
            queries: most_expensive_first(queries.collect()),
            slow: self.slow.clone(),
        }
    }
}

fn summary(name: &str, histogram: &Histogram) -> TimingSummary {
    TimingSummary {
        name: name.to_owned(),
        count: histogram.count,
        total_ms: round(histogram.total_ms),
        max_ms: round(histogram.max_ms),
        p50_ms: round(histogram.percentile(0.5)),
        p95_ms: round(histogram.percentile(0.95)),
        p99_ms: round(histogram.percentile(0.99)),
    }
}

fn most_expensive_first(mut summaries: Vec<TimingSummary>) -> Vec<TimingSummary> {
    summaries.sort_by(|a, b| b.total_ms.total_cmp(&a.total_ms).then(a.name.cmp(&b.name)));
    summaries
}

/// Whether the statement reads or changes rows. `ATTACH` and `PRAGMA` can hold
/// a path or a key.
pub(super) fn is_plain_query(sql: &str) -> bool {
    let first = sql.split_whitespace().next().unwrap_or_default();
    ["SELECT", "WITH", "INSERT", "UPDATE", "DELETE", "REPLACE"]
        .iter()
        .any(|word| first.eq_ignore_ascii_case(word))
}

/// The statement in one line, with `?` in place of every text, number and list
/// of placeholders. Values are always bound, so this is only a safeguard, and
/// it keeps lists of different lengths together.
pub fn without_values(sql: &str) -> String {
    let mut plain = String::with_capacity(sql.len().min(MAX_QUERY_CHARS));
    let mut rest = sql.chars().peekable();
    while let Some(next) = rest.next() {
        let after_word = plain
            .chars()
            .last()
            .is_some_and(|last| last.is_alphanumeric() || last == '_');
        match next {
            '-' if rest.peek() == Some(&'-') => while rest.next_if(|c| *c != '\n').is_some() {},
            '\'' => {
                while let Some(c) = rest.next() {
                    if c == '\'' && rest.next_if_eq(&'\'').is_none() {
                        break;
                    }
                }
                push_value(&mut plain);
            }
            '?' => {
                while rest.next_if(char::is_ascii_digit).is_some() {}
                push_value(&mut plain);
            }
            '0'..='9' if !after_word => {
                while rest
                    .next_if(|c| c.is_ascii_alphanumeric() || *c == '.')
                    .is_some()
                {}
                push_value(&mut plain);
            }
            c if c.is_whitespace() => {
                if !plain.is_empty() && !plain.ends_with(' ') {
                    plain.push(' ');
                }
            }
            c => plain.push(c),
        }
        if plain.len() > MAX_QUERY_CHARS {
            break;
        }
    }
    plain
        .trim_end()
        .chars()
        .take(MAX_QUERY_CHARS)
        .collect::<String>()
}

fn push_value(plain: &mut String) {
    let list = plain.trim_end_matches([' ', ',']);
    if list.len() < plain.trim_end().len() && list.ends_with(['?', '…']) {
        plain.truncate(list.len());
        if !plain.ends_with('…') {
            plain.push('…');
        }
    } else {
        plain.push('?');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measuring() -> Timings {
        let mut timings = Timings::new(0);
        timings.enabled = true;
        timings
    }

    #[test]
    fn a_percentile_is_never_too_low() {
        let mut histogram = Histogram::default();
        assert_eq!(histogram.percentile(0.95), 0.);
        for ms in [0.5, 1., 3., 7., 60.] {
            histogram.add(ms);
        }
        assert_eq!(histogram.ranges[0], 2, "the end belongs to its range");
        assert_eq!(histogram.percentile(0.5), 5.);
        assert_eq!(histogram.percentile(1.), 60., "never above the maximum");
        histogram.add(90_000.);
        assert_eq!(histogram.percentile(1.), 90_000.);
    }

    #[test]
    fn values_never_reach_the_names_of_queries() {
        for (sql, plain) in [
            (
                "SELECT *\n  FROM mail -- all 'of it'\n WHERE a = 'it''s secret' AND n > 12.5",
                "SELECT * FROM mail WHERE a = ? AND n > ?",
            ),
            (
                "SELECT x1 FROM t WHERE id IN (?1, ?2,?3)",
                "SELECT x1 FROM t WHERE id IN (?…)",
            ),
            ("VALUES (?, 7, x'00ff')", "VALUES (?…, x?)"),
            ("SELECT 'open", "SELECT ?"),
        ] {
            assert_eq!(without_values(sql), plain);
        }
        let long = format!("SELECT {}", "ä, ".repeat(900));
        assert!(without_values(&long).chars().count() <= MAX_QUERY_CHARS);
    }

    #[test]
    fn statements_with_keys_or_paths_are_not_measured() {
        let mut timings = measuring();
        for sql in [
            "ATTACH DATABASE '/home/x' AS copy KEY 'secret'",
            "PRAGMA key = 'secret'",
            "",
        ] {
            timings.query(sql, SLOW, 1);
        }
        let snapshot = timings.snapshot();
        assert!(snapshot.queries.is_empty() && snapshot.slow.is_empty());
        timings.query(" select 1", SLOW, 1);
        assert_eq!(timings.query_total(), (1, 100.));
        assert_eq!(timings.snapshot().slow[0].name, "sql: select ?");
    }

    #[test]
    fn nothing_is_kept_while_measuring_is_off() {
        let mut timings = Timings::new(0);
        timings.operation("mail.sync", SLOW, 1);
        timings.query("SELECT 1", SLOW, 1);
        let snapshot = timings.snapshot();
        assert!(snapshot.operations.is_empty() && snapshot.queries.is_empty());
        assert!(snapshot.slow.is_empty());
    }

    #[test]
    fn the_slowest_events_stay_and_clearing_keeps_measuring() {
        let mut timings = measuring();
        for i in 0..500 {
            timings.operation("mail.sync", Duration::from_millis(i), i as i64);
        }
        timings.operation("ai.job", Duration::from_secs(900), 1);
        let snapshot = timings.snapshot();
        assert_eq!(snapshot.slow.len(), MAX_SLOW);
        assert_eq!(snapshot.slow[1].ms, 499.);
        assert_eq!(
            snapshot.operations[0].name, "ai.job",
            "most expensive first"
        );

        timings.clear(7);
        assert!(timings.enabled);
        assert_eq!(timings.snapshot().started_at_ms, 7);
        assert!(timings.snapshot().operations.is_empty());
    }
}
