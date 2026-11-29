//! Summaries of measured values: mean and nearest-rank percentiles.

/// Mean, percentiles and extremes of a series of measurements.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Summary {
    /// Number of values.
    pub count: usize,
    /// Arithmetic mean; 0 without values.
    pub mean: f64,
    /// Median (nearest rank).
    pub p50: f64,
    /// 95th percentile (nearest rank).
    pub p95: f64,
    /// 99th percentile (nearest rank).
    pub p99: f64,
    /// Smallest value.
    pub min: f64,
    /// Largest value.
    pub max: f64,
}

impl Summary {
    /// The summary of `values`; NaN values sort last (`f64::total_cmp`).
    pub fn of(values: &[f64]) -> Self {
        if values.is_empty() {
            return Self::default();
        }
        let mut sorted = values.to_vec();
        sorted.sort_by(f64::total_cmp);
        Self {
            count: values.len(),
            mean: values.iter().sum::<f64>() / values.len() as f64,
            p50: nearest_rank(&sorted, 50.0),
            p95: nearest_rank(&sorted, 95.0),
            p99: nearest_rank(&sorted, 99.0),
            min: sorted[0],
            max: sorted[sorted.len() - 1],
        }
    }
}

/// The nearest-rank `percent` percentile of `sorted` (ascending, as `f64::total_cmp` sorts):
/// the smallest value with at least `percent` % of the values at or below it. `percent` is
/// clamped to `0..=100` (0 gives the smallest value); an empty slice gives 0.
#[must_use]
pub fn nearest_rank(sorted: &[f64], percent: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let share = percent.clamp(0.0, 100.0) / 100.0;
    let index = (share * sorted.len() as f64).ceil() as usize;
    sorted[index.clamp(1, sorted.len()) - 1]
}

/// The nearest-rank `percent` percentile of unsorted `values` (see [`nearest_rank`]).
#[must_use]
pub fn percentile(values: &[f64], percent: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    nearest_rank(&sorted, percent)
}

/// The share (`0..=1`) of `values` for which `keep` holds; 0 without values.
#[must_use]
pub fn share(values: &[f64], keep: impl Fn(f64) -> bool) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().filter(|&&value| keep(value)).count() as f64 / values.len() as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_use_the_nearest_rank() {
        let values: Vec<f64> = (1..=100).map(f64::from).collect();
        let summary = Summary::of(&values);
        assert_eq!(summary.count, 100);
        assert_eq!(summary.mean, 50.5);
        assert_eq!(summary.p50, 50.0);
        assert_eq!(summary.p95, 95.0);
        assert_eq!(summary.p99, 99.0);
        assert_eq!((summary.min, summary.max), (1.0, 100.0));
        let one = Summary::of(&[7.0]);
        assert_eq!((one.p50, one.p95, one.p99, one.max), (7.0, 7.0, 7.0, 7.0));
        assert_eq!(Summary::of(&[]), Summary::default());
    }

    /// The definition read literally: the smallest value `v` of the series such that at
    /// least `percent` % of the values are `<= v` (and the smallest value for 0 %).
    fn reference(values: &[f64], percent: f64) -> f64 {
        let need = (percent / 100.0 * values.len() as f64).ceil();
        let mut best = f64::INFINITY;
        for &candidate in values {
            let at_or_below = values.iter().filter(|&&v| v <= candidate).count() as f64;
            if at_or_below >= need && candidate < best {
                best = candidate;
            }
        }
        best
    }

    #[test]
    fn the_percentile_helper_matches_the_definition() {
        // A deterministic series with repeats, from a small LCG.
        let mut state = 12_345_u64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((state >> 33) % 97) as f64 / 4.0
        };
        for len in [1_usize, 2, 3, 7, 10, 99, 100, 101, 640] {
            let values: Vec<f64> = (0..len).map(|_| next()).collect();
            for percent in [
                0.0, 0.1, 1.0, 5.0, 25.0, 50.0, 90.0, 95.0, 99.0, 99.9, 100.0,
            ] {
                assert_eq!(
                    percentile(&values, percent),
                    reference(&values, percent),
                    "{len} values, {percent} %"
                );
            }
            let summary = Summary::of(&values);
            assert_eq!(summary.p95, reference(&values, 95.0));
            assert_eq!(summary.p99, reference(&values, 99.0));
        }
        assert_eq!(percentile(&[], 50.0), 0.0);
        assert_eq!(percentile(&[3.0, 1.0, 2.0], -5.0), 1.0);
        assert_eq!(percentile(&[3.0, 1.0, 2.0], 500.0), 3.0);
        assert_eq!(share(&[1.0, 2.0, 3.0, 4.0], |v| v > 2.5), 0.5);
        assert_eq!(share(&[], |_| true), 0.0);
    }
}
