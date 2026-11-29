//! Per-frame reports and cumulative statistics (STREAMING.md §3.5).

use std::collections::VecDeque;

/// What one [`crate::Streamer::update`] did. Times are wall-clock µs of the frame thread
/// (statistics only; they never decide anything outside Realtime mode).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameReport {
    /// The frame index.
    pub frame: u64,
    /// Selection: walk, admission and forced merges (steps 4–5), µs.
    pub select_us: f64,
    /// Receipts, results, residency, transitions and sink operations (steps 1–3, 6, 8), µs.
    pub apply_us: f64,
    /// Wall masks of dirty nodes (step 7), µs.
    pub walls_us: f64,
    /// Requests (step 9), µs.
    pub publish_us: f64,
    /// Parts of `select_us`, µs: the skyline pass, the walk, and admission with forced merges.
    pub select_parts_us: [f64; 3],
    /// Nodes the walk touched.
    pub visits: u32,
    /// Live nodes.
    pub nodes: u32,
    /// Drawn chunks (held, resident, keeping a threshold).
    pub drawn: u32,
    /// Chunks held by the sink (summed over all grids; the hard cap's count).
    pub resident: u32,
    /// Held chunks with a Hidden display.
    pub hidden: u32,
    /// Held walls-only chunks.
    pub dormant_resident: u32,
    /// Drawn chunks meeting the Primary frustum (the hard cap's count).
    pub in_frustum: u32,
    /// Families whose ramp runs.
    pub open_families: u32,
    /// Families admitted and waiting for their members.
    pub preparing_families: u32,
    /// Ramps started this frame.
    pub new_transitions: u32,
    /// Of those, fast fades.
    pub fast_fades: u32,
    /// Of those, instant switches (Settle mode or a TAA cut).
    pub instant_switches: u32,
    /// Requests queued on the production side.
    pub queued: u32,
    /// Requests running.
    pub running: u32,
    /// Results drained this frame.
    pub results: u32,
    /// Of those, stale or unwanted items.
    pub stale: u32,
    /// Sink calls this frame (a group counts its members).
    pub sink_ops: u32,
    /// Bytes of meshes inserted or replaced this frame.
    pub upload_bytes: u64,
    /// Effective bias of the Primary view.
    pub bias: f64,
    /// True when a split was refused by a cap or the sink this frame.
    pub budget_limited: bool,
    /// Share of drawn non-void leaves in the Primary frustum with `e_eye > 1.15` at the current
    /// eye (A4).
    pub lag_share: f64,
    /// Largest `e_eye` of those leaves at the current eye.
    pub lag_max: f64,
    /// [`crate::Streamer::is_settled`] after this frame.
    pub settled: bool,
    /// Refusals of the sink this frame.
    pub refusals: u32,
    /// Edit groups applied this frame.
    pub groups_applied: u32,
    /// Walls-only chunks that need a wall but are not held yet (bootstrap only, else 0).
    pub dormant_pending: u32,
    /// True when the incremental walk reached the end of every grid this frame.
    pub walk_complete: bool,
}

/// Cumulative statistics since the streamer was created.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StreamStats {
    /// Chunk builds finished (production side).
    pub completed: u64,
    /// Builds with an uploaded quad.
    pub non_empty: u64,
    /// Children found void from their quick class, never requested.
    pub void_quick: u64,
    /// Builds that found the chunk void.
    pub void_job: u64,
    /// Walls-only builds.
    pub dormant: u64,
    /// Requests cancelled.
    pub cancelled: u64,
    /// Result items that were stale or no longer wanted (sent to the memory cache).
    pub stale: u64,
    /// Failed builds.
    pub failed: u64,
    /// Memory-cache hits.
    pub mem_hits: u64,
    /// Disk-cache hits.
    pub disk_hits: u64,
    /// Disk-cache misses.
    pub disk_misses: u64,
    /// Corrupt disk records.
    pub disk_corrupt: u64,
    /// Dropped disk writes.
    pub disk_writes_dropped: u64,
    /// Median job time, ms.
    pub job_ms_p50: f64,
    /// 99th percentile of the job time, ms.
    pub job_ms_p99: f64,
    /// Median refine latency, ms: per finished split of a drawn leaf, the time from the first
    /// frame the leaf had `e_eye > 1` until its fade ended; 0 for a leaf refined before that.
    /// Over the refinements since the last [`crate::Streamer::reset_refine_samples`].
    pub refine_ms_p50: f64,
    /// 99th percentile of the refine latency, ms.
    pub refine_ms_p99: f64,
    /// Longest refine latency, ms.
    pub refine_ms_max: f64,
    /// Refinements sampled.
    pub refinements: u64,
    /// Of those, the refinements with a latency above 0 (the leaf was seen too coarse).
    pub refinements_lagging: u64,
    /// 99th percentile of the refine latency of the lagging refinements alone, ms.
    pub refine_ms_lagging_p99: f64,
    /// Non-empty meshes accepted in the last second of frame clock.
    pub chunks_per_s: f64,
    /// Frames with `budget_limited`.
    pub budget_limited_frames: u64,
    /// Ramps started.
    pub transitions: u64,
    /// Fast fades started.
    pub fast_fades: u64,
    /// Instant switches.
    pub instant_switches: u64,
    /// Sink refusals.
    pub refusals: u64,
    /// Edit groups applied.
    pub groups_applied: u64,
    /// Most frames between a receipt and the update that applied its group (I11: at most 2).
    pub group_frames_max: u64,
    /// Drawn chunks removed while they kept a threshold (must stay 0).
    pub removed_while_drawn: u64,
    /// Frames whose walk check found a difference to a full walk (must stay 0).
    pub walk_mismatches: u64,
    /// Walk checks run (Deterministic mode and validated runs: every 64th frame, or the first
    /// complete walk after it).
    pub walk_checks: u64,
    /// Frames whose automatic validation failed (Deterministic mode, `--check`; must stay 0).
    pub invariant_failures: u64,
    /// How often each cause set `budget_limited`, indexed by [`LimitCause`] (events, not
    /// frames: a frame may count several).
    pub limit_causes: [u64; LimitCause::COUNT],
    /// Ready families that could not start because every ramp slot was taken or the frame's
    /// starts were used up (events: one per family and frame).
    pub slot_waits: u64,
    /// Switches of families none of whose members is held by the sink (void nodes, walls-only
    /// chunks without a wall): nothing on screen changes, so they take no time and no ramp
    /// slot, and they are not counted in [`Self::transitions`].
    pub unseen_transitions: u64,
}

/// What set [`FrameReport::budget_limited`] (diagnostics, [`StreamStats::limit_causes`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LimitCause {
    /// A split refused by the resident admission limit (80 % of the cap).
    AdmitResident = 0,
    /// A split refused by the in-frustum admission limit.
    AdmitFrustum = 1,
    /// A split refused because the sink's pool or item list is nearly full.
    AdmitSink = 2,
    /// A bootstrap split refused by a limit.
    Bootstrap = 3,
    /// Forced merges above a cap.
    ForcedMerge = 4,
    /// A reversal or a ramp start held back by the in-frustum start limit.
    StartFrustum = 5,
    /// An insert held back at the resident cap.
    InsertCap = 6,
    /// A refusal of the sink.
    SinkRefusal = 7,
    /// An edit group waiting for room.
    GroupRoom = 8,
}

impl LimitCause {
    /// Number of causes.
    pub const COUNT: usize = 9;
    /// The causes in index order with their names.
    pub const ALL: [(Self, &'static str); Self::COUNT] = [
        (Self::AdmitResident, "admit_resident"),
        (Self::AdmitFrustum, "admit_frustum"),
        (Self::AdmitSink, "admit_sink"),
        (Self::Bootstrap, "bootstrap"),
        (Self::ForcedMerge, "forced_merge"),
        (Self::StartFrustum, "start_frustum"),
        (Self::InsertCap, "insert_cap"),
        (Self::SinkRefusal, "sink_refusal"),
        (Self::GroupRoom, "group_room"),
    ];
}

/// Latency samples in whole milliseconds with percentiles: a histogram, so that adding a
/// sample and reading a percentile cost the same after an hour as after a second (a sorted
/// window of the samples cost milliseconds of the frame thread once it was full).
#[derive(Clone, Debug, Default)]
pub(crate) struct Samples {
    /// Samples per millisecond; the last bucket holds every longer one.
    buckets: Vec<u64>,
    count: u64,
    max: f64,
    dirty: bool,
}

/// Buckets of [`Samples`]: 0 ms to 4,095 ms and one for everything longer.
const SAMPLE_BUCKETS: usize = 4097;

impl Samples {
    /// Adds a sample (ms, rounded to a whole millisecond for the percentiles).
    pub(crate) fn push(&mut self, value: f64) {
        if self.buckets.is_empty() {
            self.buckets = vec![0; SAMPLE_BUCKETS];
        }
        let bucket = if value.is_nan() || value <= 0.0 {
            0
        } else {
            // In [0.5, 4096.5): the truncating cast rounds.
            (cp_core::det::min(value, (SAMPLE_BUCKETS - 1) as f64) + 0.5) as usize
        };
        self.buckets[bucket.min(SAMPLE_BUCKETS - 1)] += 1;
        self.count += 1;
        self.max = cp_core::det::max(self.max, value);
        self.dirty = true;
    }

    /// Forgets every sample.
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// The sample of rank `round((n − 1) · q)` among the `n` samples from bucket `first` on
    /// (ms), 0 without samples.
    fn rank(&self, first: usize, q: f64) -> f64 {
        let n: u64 = self.buckets.iter().skip(first).sum();
        if n == 0 {
            return 0.0;
        }
        let rank = ((n - 1) as f64 * q).round() as u64;
        let mut seen = 0_u64;
        for (ms, &count) in self.buckets.iter().enumerate().skip(first) {
            seen += count;
            if seen > rank {
                return ms as f64;
            }
        }
        (SAMPLE_BUCKETS - 1) as f64
    }

    /// Samples kept, and how many of them are above 0 with their 99th percentile (0 without).
    pub(crate) fn positive(&self) -> (u64, u64, f64) {
        let zero = self.buckets.first().copied().unwrap_or(0);
        (self.count, self.count - zero, self.rank(1, 0.99))
    }

    /// `(p50, p99, max)` if samples changed since the last call.
    pub(crate) fn summary(&mut self) -> Option<(f64, f64, f64)> {
        if !self.dirty || self.count == 0 {
            return None;
        }
        self.dirty = false;
        Some((self.rank(0, 0.5), self.rank(0, 0.99), self.max))
    }
}

/// Non-empty meshes accepted per second of frame clock.
#[derive(Clone, Debug, Default)]
pub(crate) struct Rate {
    frames: VecDeque<(u32, u32)>,
    sum: u64,
}

impl Rate {
    /// Records `count` at `clock_ms` and returns the count of the last 1,000 ms.
    pub(crate) fn record(&mut self, clock_ms: u32, count: u32) -> f64 {
        self.frames.push_back((clock_ms, count));
        self.sum += u64::from(count);
        while let Some(&(t, c)) = self.frames.front() {
            if clock_ms.wrapping_sub(t) >= 1000 {
                self.frames.pop_front();
                self.sum -= u64::from(c);
            } else {
                break;
            }
        }
        self.sum as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_of_a_window() {
        let mut samples = Samples::default();
        for v in 1..=100 {
            samples.push(f64::from(v));
        }
        let (p50, p99, max) = samples.summary().expect("samples");
        assert_eq!((p50, p99, max), (51.0, 99.0, 100.0));
        assert!(samples.summary().is_none());
        // Samples of 0 count for the percentiles of all, not for those of the positive ones.
        for _ in 0..900 {
            samples.push(0.0);
        }
        let (p50, p99, max) = samples.summary().expect("samples");
        assert_eq!((p50, p99, max), (0.0, 90.0, 100.0));
        assert_eq!(samples.positive(), (1000, 100, 99.0));
        samples.clear();
        assert_eq!(samples.positive(), (0, 0, 0.0));
        assert!(samples.summary().is_none());
    }

    #[test]
    fn rate_over_one_second() {
        let mut rate = Rate::default();
        assert_eq!(rate.record(0, 10), 10.0);
        assert_eq!(rate.record(500, 5), 15.0);
        assert_eq!(rate.record(1000, 1), 6.0);
        assert_eq!(rate.record(2600, 0), 0.0);
    }
}
