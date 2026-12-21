//! Fixed-bucket duration histogram.

/// Bucket upper bounds in ms; the last bucket is "above".
pub const BUCKETS_MS: [f64; 14] = [
    1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10_000.0,
    30_000.0,
];

/// Fixed-bucket duration histogram (shared by main diagnostics and renderer).
#[derive(Clone, Debug)]
pub struct Histogram {
    pub count: u64,
    pub total_ms: f64,
    pub max_ms: f64,
    /// One counter per bucket bound plus the overflow bucket.
    pub buckets: [u64; BUCKETS_MS.len() + 1],
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            count: 0,
            total_ms: 0.0,
            max_ms: 0.0,
            buckets: [0; BUCKETS_MS.len() + 1],
        }
    }
}

impl Histogram {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(&mut self, ms: f64) {
        if !ms.is_finite() {
            return;
        }
        self.count += 1;
        self.total_ms += ms;
        if ms > self.max_ms {
            self.max_ms = ms;
        }
        let mut i = 0;
        while i < BUCKETS_MS.len() && ms > BUCKETS_MS[i] {
            i += 1;
        }
        self.buckets[i] += 1;
    }

    /// Percentile from the histogram: the bucket's upper bound, capped by the
    /// maximum.
    pub fn percentile(&self, q: f64) -> f64 {
        if self.count == 0 {
            return 0.0;
        }
        let target = q * self.count as f64;
        let mut seen = 0u64;
        for (i, bucket) in self.buckets.iter().enumerate() {
            seen += bucket;
            if seen as f64 >= target {
                let bound = BUCKETS_MS.get(i).copied().unwrap_or(self.max_ms);
                return bound.min(self.max_ms);
            }
        }
        self.max_ms
    }
}

/// Rounded summary of a histogram for display and export.
#[derive(Clone, Debug)]
pub struct TimingSummary {
    pub name: String,
    pub count: u64,
    pub total_ms: f64,
    pub mean_ms: f64,
    pub max_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
}

pub fn summarize(name: &str, h: &Histogram) -> TimingSummary {
    let round = |n: f64| (n * 100.0).round() / 100.0;
    TimingSummary {
        name: name.to_owned(),
        count: h.count,
        total_ms: round(h.total_ms),
        mean_ms: round(if h.count > 0 {
            h.total_ms / h.count as f64
        } else {
            0.0
        }),
        max_ms: round(h.max_ms),
        p50_ms: round(h.percentile(0.5)),
        p95_ms: round(h.percentile(0.95)),
        p99_ms: round(h.percentile(0.99)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_percentiles_and_summary() {
        let mut h = Histogram::new();
        assert_eq!(h.percentile(0.5), 0.0);
        for ms in [0.5, 3.0, 7.0, 60.0, 700.0, 20_000.0] {
            h.observe(ms);
        }
        assert_eq!(h.count, 6);
        assert_eq!(h.max_ms, 20_000.0);
        // 0.5→bucket 0, 3→bucket 2 (≤5), 7→bucket 3 (≤10), 60→bucket 6 (≤100),
        // 700→bucket 9 (≤1000), 20000→bucket 13 (≤30000).
        assert_eq!(h.buckets[0], 1);
        assert_eq!(h.buckets[2], 1);
        assert_eq!(h.buckets[3], 1);
        assert_eq!(h.buckets[6], 1);
        assert_eq!(h.buckets[9], 1);
        assert_eq!(h.buckets[13], 1);
        // Median: the third-closest sample lands in the ≤10 bucket.
        assert_eq!(h.percentile(0.5), 10.0);
        let summary = summarize("ui.test", &h);
        assert_eq!(summary.count, 6);
        assert_eq!(summary.name, "ui.test");
        assert!(summary.mean_ms > 0.0);
        assert_eq!(summary.max_ms, 20_000.0);
    }

    #[test]
    fn non_finite_values_are_ignored() {
        let mut h = Histogram::new();
        h.observe(f64::NAN);
        h.observe(f64::INFINITY);
        h.observe(f64::NEG_INFINITY);
        assert_eq!(h.count, 0);
        assert_eq!(h.total_ms, 0.0);
        h.observe(5.0);
        assert_eq!(h.count, 1);
    }
}
