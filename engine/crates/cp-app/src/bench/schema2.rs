//! The report layout of the streaming benchmarks, schema 2 (docs/STREAMING.md §8.5).
//!
//! A benchmark records one [`FrameSample`] per measured frame plus the GPU results of the
//! renderer's frames as they arrive ([`RouteRun`]); [`route_report`] turns a run into the
//! report:
//!
//! | section | contents |
//! |---|---|
//! | `frames` | count; `frame_ms` = max(CPU wall time, GPU total of the same frame; the frame's GPU latency bound where its timestamps did not arrive), `cpu_frame_ms`, `gpu_total_ms`, `gpu_latency_ms` as mean/p50/p95/p99/min/max; `over_16_6`, `over_20`; frames without timestamps (`missing_gpu_timings`), with the latency bound instead (`bounded_frames`) and with neither (`unknown_frames`, frame time +∞); frames that started late |
//! | `gpu_ms` | per pass (cull, gbuffer, hiz, cull_late, gbuffer_late, lighting, taa, composite), `visibility` (cull + hiz + cull_late) and `gbuffer_both`, each with `p99_all`: the P99 over every measured frame with the frames whose timestamps did not arrive counted as slower than all others |
//! | `cpu` | µs of the stream's steps (select, apply, walls, publish), the scene flush with the item writes, and their sums of §7.1 |
//! | `stream` | residency, in-frustum, drawn per level, chunks per second, cumulative counters, lag, transitions, bias, budget limits |
//! | `uploads`, `pool`, `hiz`, `vram`, `generation` | bytes per second and frame, pool use and wall share, the two Hi-Z phases, the renderer's memory, generation and meshing times |
//! | `timeline`, `segments` | every 0.5 s; per route segment |
//!
//! [`check_layout`] checks that a report has every field of the schema with its type.

use std::collections::BTreeMap;

use cp_render::voxel::{MemoryReport, VisibleCounts};
use cp_stream::{FrameReport, StreamStats};

use crate::bench::summary_json;
use crate::json::Json;
use crate::scene::cube::RouteSegment;
use crate::stats::{Summary, share};

/// The frame-time limits of gate A5 (ms).
pub const FRAME_LIMIT_MS: f64 = 16.6;
/// See [`FRAME_LIMIT_MS`].
pub const FRAME_SPIKE_MS: f64 = 20.0;
/// A frame that starts more than this after its schedule is late (ms).
pub const LATE_MS: f64 = 1.0;
/// Step of the timeline (s).
pub const TIMELINE_STEP_S: f64 = 0.5;
/// Length of a throughput window (frames of 60 Hz).
pub const WINDOW_FRAMES: usize = 60;
/// The passes reported one by one, in frame-graph order.
pub const PASSES: [&str; 8] = [
    "cull",
    "gbuffer",
    "hiz",
    "cull_late",
    "gbuffer_late",
    "lighting",
    "taa",
    "composite",
];
/// LOD levels of the per-level counts.
pub const LEVELS: usize = 21;

/// One measured frame of a streaming benchmark.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameSample {
    /// Route time of the frame's camera (s).
    pub t: f64,
    /// Eye altitude above the reference surface, `‖q‖∞ − R` (m).
    pub altitude: f64,
    /// Eye height above the level-0 ground (m).
    pub height: f64,
    /// Eye speed (m/s).
    pub speed: f64,
    /// The renderer's index of the frame (matches the GPU timings).
    pub render_frame: u64,
    /// CPU wall time of the frame: stream update, light and the renderer's `render` (ms).
    pub cpu_ms: f64,
    /// How much later than its schedule the frame started (ms; 0 when on time).
    pub late_ms: f64,
    /// The stream's report of the frame.
    pub stream: FrameReport,
    /// `StreamStats::chunks_per_s` after the frame: non-empty meshes accepted in the last
    /// second of frame clock.
    pub chunks_per_s: f64,
    /// CPU time of the scene flush and the draw item writes in `render` (ms).
    pub upload_ms: f64,
    /// Bytes of draw items written in `render`.
    pub item_write_bytes: u64,
    /// Bytes of quads copied into the pool in `render`.
    pub uploaded_bytes: u64,
    /// Bytes still waiting for upload after `render`.
    pub pending_bytes: u64,
    /// Quads the pool can hold (its capacity, `SceneStats::pool_quads`).
    pub pool_quads: u64,
    /// Quads free in the pool after the frame (whole allocation units).
    pub pool_free_quads: u64,
    /// Quads of the largest free range of the pool.
    pub pool_largest_free_quads: u64,
}

/// The GPU times of one renderer frame (ms).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuFrame {
    /// Sum of the pass times.
    pub total_ms: f64,
    /// Time of each pass, by name.
    pub passes: Vec<(String, f64)>,
}

impl GpuFrame {
    /// The time of pass `name`, if the frame recorded it.
    #[must_use]
    pub fn pass(&self, name: &str) -> Option<f64> {
        self.passes
            .iter()
            .find(|(pass, _)| pass == name)
            .map(|(_, ms)| *ms)
    }
}

/// Generation and meshing times of a sample of drawn chunks, measured on one thread after the
/// route (ms per chunk).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GenerationSample {
    /// `VoxelSnapshot::try_sample_padded_with` per chunk (one padded fill).
    pub fill_ms: Vec<f64>,
    /// `VoxelSnapshot::try_sample_padded_family` per family, divided by its eight children.
    pub family_ms_per_child: Vec<f64>,
    /// `Mesher::mesh_into` per chunk.
    pub mesh_ms: Vec<f64>,
    /// `VoxelSnapshot::classify` per chunk.
    pub classify_ms: Vec<f64>,
    /// Quads a streamed chunk of the sample uploads (STREAMING.md §5.3).
    pub uploaded_quads: u64,
    /// Of those, wall quads.
    pub wall_quads: u64,
}

/// How a run settled before it was measured.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SettleSummary {
    /// Stream updates.
    pub frames: u32,
    /// Wall-clock seconds.
    pub seconds: f64,
    /// Chunks resident when settled.
    pub resident: u32,
}

/// Everything a streaming benchmark recorded.
#[derive(Clone, Debug, Default)]
pub struct RouteRun {
    /// One per measured frame, in order.
    pub samples: Vec<FrameSample>,
    /// GPU times by renderer frame index (frames whose timings arrived).
    pub gpu: BTreeMap<u64, GpuFrame>,
    /// Upper bounds of the GPU time by renderer frame index (ms): from no later than the
    /// frame's submission to the moment the CPU saw it finished (`InFlight`).
    pub latency: BTreeMap<u64, f64>,
    /// Path A's counters by the frame they were counted in.
    pub counts: BTreeMap<u64, VisibleCounts>,
    /// Drawn chunks per level, sampled every [`TIMELINE_STEP_S`].
    pub drawn_levels: Vec<[u32; LEVELS]>,
    /// The renderer's memory, sampled with the drawn levels.
    pub memory: Vec<MemoryReport>,
    /// The route's segments.
    pub segments: Vec<RouteSegment>,
    /// The settle before the run.
    pub settle: SettleSummary,
    /// The stream's statistics after the run.
    pub stats: StreamStats,
    /// Refusals the sink counted (all frames, settle included).
    pub sink_refusals: u64,
    /// Edit receipts the route applied.
    pub receipts: u32,
    /// Generation and meshing sample.
    pub generation: GenerationSample,
    /// Wall-clock seconds of the measured frames.
    pub wall_s: f64,
}

impl RouteRun {
    /// The GPU time of a sample's frame (ms): its GPU total where its timestamps arrived, else
    /// the upper bound of its latency, else `+∞` (unknown, so that no limit holds for it).
    fn gpu_ms(&self, sample: &FrameSample) -> f64 {
        self.gpu.get(&sample.render_frame).map_or_else(
            || {
                self.latency
                    .get(&sample.render_frame)
                    .copied()
                    .unwrap_or(f64::INFINITY)
            },
            |g| g.total_ms,
        )
    }

    /// `frame_ms` of every sample: the larger of its CPU wall time and the GPU time of its
    /// renderer frame (see [`Self::gpu_ms`]: never the CPU time alone, so a frame whose
    /// timestamps were lost cannot pass a limit it broke on the GPU).
    #[must_use]
    pub fn frame_ms(&self) -> Vec<f64> {
        self.samples
            .iter()
            .map(|sample| sample.cpu_ms.max(self.gpu_ms(sample)))
            .collect()
    }

    /// The GPU frames of the samples, in sample order (only those that arrived).
    fn sample_gpu(&self) -> impl Iterator<Item = &GpuFrame> {
        self.samples
            .iter()
            .filter_map(|sample| self.gpu.get(&sample.render_frame))
    }

    /// Non-overlapping windows of [`WINDOW_FRAMES`] samples: `(chunks per second at the
    /// window's end, saturated)`, saturated when requests were queued in every frame.
    #[must_use]
    pub fn windows(&self) -> Vec<(f64, bool)> {
        self.samples
            .as_chunks::<WINDOW_FRAMES>()
            .0
            .iter()
            .map(|window| {
                let last = window[window.len() - 1];
                let saturated = window.iter().all(|sample| sample.stream.queued > 0);
                (last.chunks_per_s, saturated)
            })
            .collect()
    }
}

fn values(samples: &[FrameSample], value: impl Fn(&FrameSample) -> f64) -> Vec<f64> {
    samples.iter().map(value).collect()
}

fn max_of(samples: &[FrameSample], value: impl Fn(&FrameSample) -> f64) -> f64 {
    samples.iter().map(value).fold(0.0, f64::max)
}

fn mean_of(samples: &[FrameSample], value: impl Fn(&FrameSample) -> f64) -> f64 {
    if samples.is_empty() {
        0.0
    } else {
        samples.iter().map(value).sum::<f64>() / samples.len() as f64
    }
}

fn summary(values: &[f64]) -> Json {
    summary_json(&Summary::of(values))
}

/// The nearest-rank P99 over `total` frames of which `arrived` were measured, the others
/// counted as slower than every measured one; `None` when they reach the 99th percentile (or
/// there are no frames).
#[must_use]
pub fn p99_counting_missing_as_slowest(arrived: &[f64], total: usize) -> Option<f64> {
    if total == 0 || arrived.len() > total {
        return None;
    }
    let rank = ((0.99 * total as f64).ceil() as usize).clamp(1, total);
    if rank > arrived.len() {
        return None;
    }
    let mut sorted = arrived.to_vec();
    sorted.sort_by(f64::total_cmp);
    Some(sorted[rank - 1])
}

/// [`summary`] of the values of the frames whose timestamps arrived, with `p99_all`
/// ([`p99_counting_missing_as_slowest`] over `total` frames).
fn summary_all(arrived: &[f64], total: usize) -> Json {
    summary(arrived).with("p99_all", p99_counting_missing_as_slowest(arrived, total))
}

/// The `frames` section.
fn frames_json(run: &RouteRun) -> Json {
    let frame_ms = run.frame_ms();
    let cpu = values(&run.samples, |s| s.cpu_ms);
    let gpu: Vec<f64> = run.sample_gpu().map(|g| g.total_ms).collect();
    let latency: Vec<f64> = run
        .samples
        .iter()
        .filter_map(|sample| run.latency.get(&sample.render_frame).copied())
        .collect();
    let untimed: Vec<&FrameSample> = run
        .samples
        .iter()
        .filter(|sample| !run.gpu.contains_key(&sample.render_frame))
        .collect();
    let bounded = untimed
        .iter()
        .filter(|sample| run.latency.contains_key(&sample.render_frame))
        .count();
    let late = values(&run.samples, |s| s.late_ms);
    let late_frames = late.iter().filter(|&&ms| ms > LATE_MS).count();
    Json::object()
        .with("count", run.samples.len())
        .with("frame_ms", summary(&frame_ms))
        .with("cpu_frame_ms", summary(&cpu))
        .with("gpu_total_ms", summary(&gpu))
        .with("gpu_latency_ms", summary(&latency))
        .with(
            "over_16_6",
            frame_ms.iter().filter(|&&ms| ms > FRAME_LIMIT_MS).count(),
        )
        .with(
            "over_20",
            frame_ms.iter().filter(|&&ms| ms > FRAME_SPIKE_MS).count(),
        )
        .with("missing_gpu_timings", untimed.len())
        .with("bounded_frames", bounded)
        .with("unknown_frames", untimed.len() - bounded)
        .with("late_frames", late_frames)
        .with(
            "late_share",
            if run.samples.is_empty() {
                0.0
            } else {
                late_frames as f64 / run.samples.len() as f64
            },
        )
        .with("late_ms_max", late.iter().copied().fold(0.0, f64::max))
}

/// The `gpu_ms` section.
fn gpu_json(run: &RouteRun) -> Json {
    let mut out = Json::object();
    for pass in PASSES {
        let times: Vec<f64> = run.sample_gpu().filter_map(|g| g.pass(pass)).collect();
        out = out.with(pass, (!times.is_empty()).then(|| summary(&times)));
    }
    let visibility: Vec<f64> = run
        .sample_gpu()
        .map(|g| {
            ["cull", "hiz", "cull_late"]
                .iter()
                .filter_map(|p| g.pass(p))
                .sum()
        })
        .collect();
    let gbuffer: Vec<f64> = run
        .sample_gpu()
        .map(|g| {
            ["gbuffer", "gbuffer_late"]
                .iter()
                .filter_map(|p| g.pass(p))
                .sum()
        })
        .collect();
    let total = run.samples.len();
    out.with("visibility", summary_all(&visibility, total))
        .with("gbuffer_both", summary_all(&gbuffer, total))
}

/// The `cpu` section (µs).
fn cpu_json(run: &RouteRun) -> Json {
    let s = &run.samples;
    Json::object()
        .with("select_us", summary(&values(s, |s| s.stream.select_us)))
        .with("apply_us", summary(&values(s, |s| s.stream.apply_us)))
        .with("walls_us", summary(&values(s, |s| s.stream.walls_us)))
        .with("publish_us", summary(&values(s, |s| s.stream.publish_us)))
        .with(
            "flush_uploads_us",
            summary(&values(s, |s| s.upload_ms * 1.0e3)),
        )
        .with(
            "write_items",
            Json::object()
                .with("bytes", summary(&values(s, |s| s.item_write_bytes as f64)))
                .with(
                    "note",
                    "cp-render times the scene flush and the draw item writes together \
                     (FrameStats::upload_ms, in flush_uploads_us); this is their byte count",
                ),
        )
        .with(
            "selection_us",
            summary(&values(s, |s| s.stream.select_us + s.stream.publish_us)),
        )
        .with(
            "items_and_uploads_us",
            summary(&values(s, |s| {
                s.stream.apply_us + s.stream.walls_us + s.upload_ms * 1.0e3
            })),
        )
        .with("frame_thread_ms", summary(&values(s, |s| s.cpu_ms)))
}

/// The `stream` section.
fn stream_json(run: &RouteRun) -> Json {
    let s = &run.samples;
    let st = &run.stats;
    let levels_mean: Vec<Json> = (0..LEVELS)
        .map(|level| {
            let n = run.drawn_levels.len().max(1) as f64;
            Json::from(
                run.drawn_levels
                    .iter()
                    .map(|c| f64::from(c[level]))
                    .sum::<f64>()
                    / n,
            )
        })
        .collect();
    let levels_max: Vec<Json> = (0..LEVELS)
        .map(|level| Json::from(run.drawn_levels.iter().map(|c| c[level]).max().unwrap_or(0)))
        .collect();
    let windows = run.windows();
    let saturated: Vec<f64> = windows
        .iter()
        .filter(|(_, saturated)| *saturated)
        .map(|(rate, _)| *rate)
        .collect();
    let window_mean = if windows.is_empty() {
        0.0
    } else {
        windows.iter().map(|(rate, _)| rate).sum::<f64>() / windows.len() as f64
    };
    let lag = values(s, |s| s.stream.lag_share);
    let bias = values(s, |s| s.stream.bias);
    let frames = s.len().max(1) as f64;
    let budget_limited = s.iter().filter(|s| s.stream.budget_limited).count();
    Json::object()
        .with(
            "resident",
            Json::object()
                .with("max", max_of(s, |s| f64::from(s.stream.resident)))
                .with("mean", mean_of(s, |s| f64::from(s.stream.resident))),
        )
        .with(
            "in_frustum",
            Json::object()
                .with("max", max_of(s, |s| f64::from(s.stream.in_frustum)))
                .with("mean", mean_of(s, |s| f64::from(s.stream.in_frustum))),
        )
        .with(
            "drawn",
            Json::object()
                .with("max", max_of(s, |s| f64::from(s.stream.drawn)))
                .with("mean", mean_of(s, |s| f64::from(s.stream.drawn))),
        )
        .with("hidden_max", max_of(s, |s| f64::from(s.stream.hidden)))
        .with(
            "dormant_resident_max",
            max_of(s, |s| f64::from(s.stream.dormant_resident)),
        )
        .with(
            "drawn_by_level",
            Json::object()
                .with("samples", run.drawn_levels.len())
                .with("mean", levels_mean)
                .with("max", levels_max),
        )
        .with(
            "chunks_per_s",
            Json::object()
                .with("mean", window_mean)
                .with(
                    "saturated_min",
                    (!saturated.is_empty())
                        .then(|| saturated.iter().copied().fold(f64::INFINITY, f64::min)),
                )
                .with(
                    "saturated_mean",
                    (!saturated.is_empty())
                        .then(|| saturated.iter().sum::<f64>() / saturated.len() as f64),
                )
                .with("windows", windows.len())
                .with("saturated_windows", saturated.len()),
        )
        .with("completed", st.completed)
        .with("non_empty", st.non_empty)
        .with("void_quick", st.void_quick)
        .with("void_job", st.void_job)
        .with("dormant", st.dormant)
        .with("cancelled", st.cancelled)
        .with("stale", st.stale)
        .with("failed", st.failed)
        .with("mem_hits", st.mem_hits)
        .with("disk_hits", st.disk_hits)
        .with("disk_misses", st.disk_misses)
        .with("disk_corrupt", st.disk_corrupt)
        .with("disk_writes_dropped", st.disk_writes_dropped)
        .with(
            "job_ms",
            Json::object()
                .with("p50", st.job_ms_p50)
                .with("p99", st.job_ms_p99),
        )
        .with(
            "lag",
            Json::object()
                .with("share_p99", Summary::of(&lag).p99)
                .with("share_max", lag.iter().copied().fold(0.0, f64::max))
                .with("e_eye_max", max_of(s, |s| s.stream.lag_max))
                .with("refine_ms_p50", st.refine_ms_p50)
                .with("refine_ms_p99", st.refine_ms_p99)
                .with("refine_ms_max", st.refine_ms_max)
                .with("refinements", st.refinements)
                .with("refinements_lagging", st.refinements_lagging)
                .with("refine_ms_lagging_p99", st.refine_ms_lagging_p99),
        )
        .with("transitions", st.transitions)
        .with("fast_fades", st.fast_fades)
        .with("instant_switches", st.instant_switches)
        .with(
            "fast_fade_share",
            if st.transitions == 0 {
                0.0
            } else {
                st.fast_fades as f64 / st.transitions as f64
            },
        )
        .with(
            "frame_fast_fades",
            s.iter()
                .map(|s| u64::from(s.stream.fast_fades))
                .sum::<u64>(),
        )
        .with(
            "frame_instant_switches",
            s.iter()
                .map(|s| u64::from(s.stream.instant_switches))
                .sum::<u64>(),
        )
        .with(
            "frame_transitions",
            s.iter()
                .map(|s| u64::from(s.stream.new_transitions))
                .sum::<u64>(),
        )
        .with(
            "bias",
            Json::object()
                .with("mean", mean_of(s, |s| s.stream.bias))
                .with("max", bias.iter().copied().fold(0.0, f64::max))
                .with("share_at_most_1_2", share(&bias, |b| b <= 1.2)),
        )
        .with("budget_limited_frames", budget_limited)
        .with("budget_limited_share", budget_limited as f64 / frames)
        .with(
            "open_families_max",
            max_of(s, |s| f64::from(s.stream.open_families)),
        )
        .with(
            "preparing_families_max",
            max_of(s, |s| f64::from(s.stream.preparing_families)),
        )
        .with("queued_max", max_of(s, |s| f64::from(s.stream.queued)))
        .with("running_max", max_of(s, |s| f64::from(s.stream.running)))
        .with(
            "refusals",
            Json::object()
                .with(
                    "frames",
                    s.iter().map(|s| u64::from(s.stream.refusals)).sum::<u64>(),
                )
                .with("stream_total", st.refusals)
                .with("sink_total", run.sink_refusals),
        )
        .with("receipts", run.receipts)
        .with("groups_applied", st.groups_applied)
        .with("group_frames_max", st.group_frames_max)
        .with("removed_while_drawn", st.removed_while_drawn)
        .with("walk_mismatches", st.walk_mismatches)
        .with("invariant_failures", st.invariant_failures)
        .with(
            "limit_causes",
            cp_stream::LimitCause::ALL
                .iter()
                .fold(Json::object(), |json, &(cause, name)| {
                    json.with(name, st.limit_causes[cause as usize])
                }),
        )
        .with("slot_waits", st.slot_waits)
        .with("unseen_transitions", st.unseen_transitions)
}

/// The `uploads` section.
fn uploads_json(run: &RouteRun) -> Json {
    let s = &run.samples;
    let bytes: f64 = s.iter().map(|s| s.uploaded_bytes as f64).sum();
    let seconds = s.len() as f64 / 60.0;
    Json::object()
        .with(
            "mb_per_s",
            if seconds > 0.0 {
                bytes / seconds / 1.0e6
            } else {
                0.0
            },
        )
        .with(
            "kb_per_frame",
            Json::object()
                .with("max", max_of(s, |s| s.uploaded_bytes as f64 / 1.0e3))
                .with("mean", mean_of(s, |s| s.uploaded_bytes as f64 / 1.0e3)),
        )
        .with(
            "stream_kb_per_frame_max",
            max_of(s, |s| s.stream.upload_bytes as f64 / 1.0e3),
        )
        .with("pending_bytes_max", max_of(s, |s| s.pending_bytes as f64))
}

/// The `pool` section.
fn pool_json(run: &RouteRun) -> Json {
    let s = &run.samples;
    let capacity = s.iter().map(|s| s.pool_quads).max().unwrap_or(0);
    // Allocated quads, in whole units of the allocator.
    let quads_max = s
        .iter()
        .map(|s| s.pool_quads.saturating_sub(s.pool_free_quads))
        .max()
        .unwrap_or(0);
    let g = &run.generation;
    Json::object()
        .with("quads_max", quads_max)
        .with("capacity_quads", capacity)
        .with(
            "use_max_share",
            if capacity == 0 {
                0.0
            } else {
                quads_max as f64 / capacity as f64
            },
        )
        .with(
            "largest_free_min",
            s.iter()
                .map(|s| s.pool_largest_free_quads)
                .min()
                .unwrap_or(0),
        )
        .with("refusals", run.sink_refusals)
        .with(
            "wall_share",
            if g.uploaded_quads == 0 {
                0.0
            } else {
                g.wall_quads as f64 / g.uploaded_quads as f64
            },
        )
        .with(
            "wall_share_method",
            "wall quads among the quads a streamed chunk uploads, over the generation sample",
        )
}

/// The `hiz` section: path A's counters of the sampled frames.
fn hiz_json(run: &RouteRun) -> Json {
    let counts: Vec<&VisibleCounts> = run
        .samples
        .iter()
        .filter_map(|sample| run.counts.get(&sample.render_frame))
        .collect();
    let phase1: Vec<f64> = counts.iter().map(|c| f64::from(c.early_items)).collect();
    let phase2: Vec<f64> = counts
        .iter()
        .map(|c| {
            f64::from(
                c.in_frustum_items
                    .saturating_sub(c.early_items)
                    .saturating_sub(c.hiz_culled_items),
            )
        })
        .collect();
    let culled: Vec<f64> = counts
        .iter()
        .map(|c| {
            if c.in_frustum_items == 0 {
                0.0
            } else {
                f64::from(c.hiz_culled_items) / f64::from(c.in_frustum_items)
            }
        })
        .collect();
    Json::object()
        .with("frames_counted", counts.len())
        .with("phase1_items", summary(&phase1))
        .with("phase2_items", summary(&phase2))
        .with("culled_share", Summary::of(&culled).mean)
        .with(
            "in_frustum_items",
            summary(
                &counts
                    .iter()
                    .map(|c| f64::from(c.in_frustum_items))
                    .collect::<Vec<_>>(),
            ),
        )
}

/// A [`MemoryReport`] as JSON (bytes).
#[must_use]
pub fn memory_json(memory: &MemoryReport) -> Json {
    Json::object()
        .with("pool", memory.pool)
        .with("items", memory.items)
        .with("objects", memory.objects)
        .with("targets", memory.targets)
        .with("history", memory.history)
        .with("hiz", memory.hiz)
        .with("textures", memory.textures)
        .with("ground_maps", memory.ground_maps)
        .with("staging", memory.staging)
        .with("total", memory.total)
}

/// The `vram` section: the sample with the largest total.
fn vram_json(run: &RouteRun) -> Json {
    match run.memory.iter().max_by_key(|memory| memory.total) {
        Some(memory) => memory_json(memory).with("samples", run.memory.len()),
        None => memory_json(&MemoryReport::default()).with("samples", 0_u32),
    }
}

/// The `generation` section.
fn generation_json(g: &GenerationSample) -> Json {
    Json::object()
        .with("fill_ms", summary(&g.fill_ms))
        .with("family_ms_per_child", summary(&g.family_ms_per_child))
        .with("mesh_ms", summary(&g.mesh_ms))
        .with("classify_ms", summary(&g.classify_ms))
        .with("chunks", g.fill_ms.len())
        .with("families", g.family_ms_per_child.len())
        .with(
            "method",
            "after the route, on the frame thread: drawn non-empty chunks of levels 0-6 and \
             the families of their parents, generated again from the snapshot",
        )
}

/// The `timeline` section: one entry per [`TIMELINE_STEP_S`] of samples.
fn timeline_json(run: &RouteRun) -> Json {
    let frame_ms = run.frame_ms();
    let step = (TIMELINE_STEP_S * 60.0).round() as usize;
    let mut out = Vec::new();
    for (index, window) in run.samples.chunks(step).enumerate() {
        let last = window[window.len() - 1];
        let start = index * step;
        let worst = frame_ms[start..start + window.len()]
            .iter()
            .copied()
            .fold(0.0, f64::max);
        out.push(
            Json::object()
                .with("t", last.t)
                .with("altitude", last.altitude)
                .with("height", last.height)
                .with("speed", last.speed)
                .with("frame_ms_max", worst)
                .with("resident", last.stream.resident)
                .with("in_frustum", last.stream.in_frustum)
                .with("chunks_per_s", last.chunks_per_s)
                .with("queued", last.stream.queued),
        );
    }
    Json::Array(out)
}

/// The `segments` section.
fn segments_json(run: &RouteRun) -> Json {
    let frame_ms = run.frame_ms();
    let mut out = Vec::new();
    for segment in &run.segments {
        let picked: Vec<usize> = (0..run.samples.len())
            .filter(|&i| {
                let t = run.samples[i].t;
                t >= segment.start && t < segment.end
            })
            .collect();
        let samples: Vec<FrameSample> = picked.iter().map(|&i| run.samples[i]).collect();
        let times: Vec<f64> = picked.iter().map(|&i| frame_ms[i]).collect();
        let summary = Summary::of(&times);
        out.push(
            Json::object()
                .with("name", segment.name)
                .with("start", segment.start)
                .with("end", segment.end)
                .with("frames", samples.len())
                .with(
                    "frame_ms",
                    Json::object()
                        .with("p50", summary.p50)
                        .with("p95", summary.p95)
                        .with("p99", summary.p99)
                        .with("max", summary.max),
                )
                .with(
                    "resident_max",
                    max_of(&samples, |s| f64::from(s.stream.resident)),
                )
                .with(
                    "in_frustum_max",
                    max_of(&samples, |s| f64::from(s.stream.in_frustum)),
                )
                .with("lag_share_max", max_of(&samples, |s| s.stream.lag_share))
                .with("e_eye_max", max_of(&samples, |s| s.stream.lag_max))
                .with("chunks_per_s_mean", mean_of(&samples, |s| s.chunks_per_s)),
        );
    }
    Json::Array(out)
}

/// One line per measured frame of `run` as tab-separated text with a header line: the frame's
/// route time, CPU scopes (µs), stream counters and GPU pass times (ms, empty where the
/// timestamps did not arrive). A developer aid for finding which frames carry a percentile;
/// `cpe bench --route` writes it where the environment variable `CP_BENCH_TRACE` names a file.
#[must_use]
pub fn trace_text(run: &RouteRun) -> String {
    use std::fmt::Write as _;
    let mut out = String::from(
        "t\tcpu_ms\tselect_us\tapply_us\twalls_us\tpublish_us\tupload_us\tvisits\tnodes\tresident\tin_frustum\topen\tpreparing\tnew\tresults\tsink_ops\tupload_bytes\titem_bytes\tbias\tlimited\tqueued\tearly_items\tin_frustum_items\thiz_culled\tlate_draws\tdraws\tquads\tskyline_us\twalk_us\tadmit_us",
    );
    for pass in PASSES {
        let _ = write!(out, "\t{pass}");
    }
    out.push('\n');
    for sample in &run.samples {
        let r = &sample.stream;
        let counts = run.counts.get(&sample.render_frame);
        let _ = write!(
            out,
            "{:.4}\t{:.4}\t{:.1}\t{:.1}\t{:.1}\t{:.1}\t{:.1}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.3}\t{}\t{}\t{}\t{}",
            sample.t,
            sample.cpu_ms,
            r.select_us,
            r.apply_us,
            r.walls_us,
            r.publish_us,
            sample.upload_ms * 1000.0,
            r.visits,
            r.nodes,
            r.resident,
            r.in_frustum,
            r.open_families,
            r.preparing_families,
            r.new_transitions,
            r.results,
            r.sink_ops,
            r.upload_bytes,
            sample.item_write_bytes,
            r.bias,
            u8::from(r.budget_limited),
            r.queued,
            counts.map_or(0, |c| c.early_items),
            counts.map_or(0, |c| c.in_frustum_items),
        );
        let _ = write!(
            out,
            "\t{}\t{}\t{}\t{}",
            counts.map_or(0, |c| c.hiz_culled_items),
            counts.map_or(0, |c| c.late_draws[0] + c.late_draws[1]),
            counts.map_or(0, |c| c.draws[0] + c.draws[1]),
            counts.map_or(0, |c| c.quads),
        );
        let _ = write!(
            out,
            "\t{:.1}\t{:.1}\t{:.1}",
            r.select_parts_us[0], r.select_parts_us[1], r.select_parts_us[2],
        );
        let gpu = run.gpu.get(&sample.render_frame);
        for pass in PASSES {
            match gpu.and_then(|g| g.pass(pass)) {
                Some(ms) => {
                    let _ = write!(out, "\t{ms:.4}");
                }
                None => out.push('\t'),
            }
        }
        out.push('\n');
    }
    out
}

/// The report of `run`: `header` (schema, tool, adapter, machine, config, …) followed by the
/// measured sections.
#[must_use]
pub fn route_report(run: &RouteRun, header: Json) -> Json {
    header
        .with(
            "settle",
            Json::object()
                .with("frames", run.settle.frames)
                .with("seconds", run.settle.seconds)
                .with("resident", run.settle.resident),
        )
        .with("wall_seconds", run.wall_s)
        .with("frames", frames_json(run))
        .with("gpu_ms", gpu_json(run))
        .with("cpu", cpu_json(run))
        .with("stream", stream_json(run))
        .with("uploads", uploads_json(run))
        .with("pool", pool_json(run))
        .with("hiz", hiz_json(run))
        .with("vram", vram_json(run))
        .with("generation", generation_json(&run.generation))
        .with("timeline", timeline_json(run))
        .with("segments", segments_json(run))
}

/// Paths and kinds every report of a streaming route benchmark has (schema 2).
pub const ROUTE_LAYOUT: &[(&str, &str)] = &[
    ("schema", "number"),
    ("tool", "string"),
    ("scene", "string"),
    ("mode", "string"),
    ("route", "string"),
    ("build", "string"),
    ("adapter.name", "string"),
    ("adapter.backend", "string"),
    ("machine.threads", "number"),
    ("machine.workers", "number"),
    ("machine.bulk_limit", "number"),
    ("quality_tier", "string"),
    ("draw_path", "string"),
    ("hiz_enabled", "bool"),
    ("resolution", "array"),
    ("config.tau_px", "number"),
    ("config.max_resident", "number"),
    ("config.max_in_frustum", "number"),
    ("config.warm_up_frames", "number"),
    ("config.frame_hz", "number"),
    ("config.disk_cache", "string"),
    ("method", "string"),
    ("settle.frames", "number"),
    ("frames.count", "number"),
    ("frames.frame_ms.mean", "number"),
    ("frames.frame_ms.p50", "number"),
    ("frames.frame_ms.p95", "number"),
    ("frames.frame_ms.p99", "number"),
    ("frames.frame_ms.min", "number"),
    ("frames.frame_ms.max", "number"),
    ("frames.cpu_frame_ms.p99", "number"),
    ("frames.gpu_total_ms.p99", "number"),
    ("frames.over_16_6", "number"),
    ("frames.over_20", "number"),
    ("frames.missing_gpu_timings", "number"),
    ("frames.bounded_frames", "number"),
    ("frames.unknown_frames", "number"),
    ("frames.late_share", "number"),
    ("frames.late_ms_max", "number"),
    ("gpu_ms", "object"),
    ("gpu_ms.visibility.p99", "number"),
    ("gpu_ms.gbuffer_both.p99", "number"),
    ("cpu.select_us.p99", "number"),
    ("cpu.apply_us.p99", "number"),
    ("cpu.walls_us.p99", "number"),
    ("cpu.publish_us.p99", "number"),
    ("cpu.flush_uploads_us.p99", "number"),
    ("cpu.write_items.bytes.max", "number"),
    ("cpu.selection_us.p99", "number"),
    ("cpu.items_and_uploads_us.p99", "number"),
    ("stream.resident.max", "number"),
    ("stream.resident.mean", "number"),
    ("stream.in_frustum.max", "number"),
    ("stream.in_frustum.mean", "number"),
    ("stream.drawn_by_level.mean", "array"),
    ("stream.drawn_by_level.max", "array"),
    ("stream.chunks_per_s.mean", "number"),
    ("stream.completed", "number"),
    ("stream.non_empty", "number"),
    ("stream.cancelled", "number"),
    ("stream.stale", "number"),
    ("stream.failed", "number"),
    ("stream.mem_hits", "number"),
    ("stream.disk_hits", "number"),
    ("stream.lag.share_p99", "number"),
    ("stream.lag.share_max", "number"),
    ("stream.lag.e_eye_max", "number"),
    ("stream.lag.refine_ms_p99", "number"),
    ("stream.lag.refine_ms_max", "number"),
    ("stream.fast_fades", "number"),
    ("stream.instant_switches", "number"),
    ("stream.bias.mean", "number"),
    ("stream.bias.share_at_most_1_2", "number"),
    ("stream.budget_limited_frames", "number"),
    ("stream.open_families_max", "number"),
    ("stream.refusals.sink_total", "number"),
    ("uploads.mb_per_s", "number"),
    ("uploads.kb_per_frame.max", "number"),
    ("uploads.pending_bytes_max", "number"),
    ("pool.quads_max", "number"),
    ("pool.largest_free_min", "number"),
    ("pool.refusals", "number"),
    ("pool.wall_share", "number"),
    ("hiz.phase1_items.mean", "number"),
    ("hiz.phase2_items.mean", "number"),
    ("hiz.culled_share", "number"),
    ("vram.total", "number"),
    ("vram.pool", "number"),
    ("generation.fill_ms.mean", "number"),
    ("generation.family_ms_per_child.mean", "number"),
    ("generation.mesh_ms.mean", "number"),
    ("generation.classify_ms.mean", "number"),
    ("timeline", "array"),
    ("segments", "array"),
];

/// Checks that `report` has every path of `layout` with its kind (`number`, `string`, `bool`,
/// `array`, `object`), and that the schema is [`crate::bench::REPORT_SCHEMA`].
///
/// # Errors
/// One line per missing or mistyped field.
pub fn check_layout(report: &Json, layout: &[(&str, &str)]) -> Result<(), String> {
    let mut problems = Vec::new();
    for &(path, kind) in layout {
        match report.at(path) {
            None => problems.push(format!("`{path}` is missing")),
            Some(value) if value.kind() != kind => {
                problems.push(format!("`{path}` is {} instead of {kind}", value.kind()))
            }
            Some(_) => {}
        }
    }
    if let Some(schema) = report.get("schema").and_then(Json::as_i64)
        && schema != i64::from(crate::bench::REPORT_SCHEMA)
    {
        problems.push(format!(
            "schema {schema} instead of {}",
            crate::bench::REPORT_SCHEMA
        ));
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run of 150 synthetic frames: the GPU timings of every 10th frame are missing (their
    /// latency bound, 3 ms, is the CPU time), the queue runs dry in the last 30 frames.
    pub(crate) fn synthetic_run() -> RouteRun {
        let mut run = RouteRun {
            segments: vec![
                RouteSegment {
                    name: "first",
                    start: 0.0,
                    end: 1.0,
                },
                RouteSegment {
                    name: "second",
                    start: 1.0,
                    end: 10.0,
                },
            ],
            receipts: 2,
            ..RouteRun::default()
        };
        for n in 0..150_u32 {
            let frame = u64::from(n) + 100;
            let stream = FrameReport {
                resident: 1000 + n,
                in_frustum: 300 + n % 7,
                queued: if n >= 120 { 0 } else { 5 },
                lag_share: if n == 77 { 0.02 } else { 0.001 },
                lag_max: 1.1,
                bias: if n < 10 { 1.3 } else { 1.0 },
                select_us: 100.0 + f64::from(n),
                ..FrameReport::default()
            };
            run.samples.push(FrameSample {
                t: f64::from(n) / 60.0,
                altitude: 50.0,
                height: 50.0,
                speed: 321.0,
                render_frame: frame,
                cpu_ms: 3.0,
                stream,
                chunks_per_s: 1600.0 + f64::from(n),
                uploaded_bytes: 36_000,
                pool_quads: 16_000_000,
                pool_free_quads: 14_000_000 - u64::from(n) * 1_000,
                pool_largest_free_quads: 13_000_000,
                ..FrameSample::default()
            });
            if n.is_multiple_of(10) {
                run.latency.insert(frame, 3.0);
            } else {
                let total_ms = if n == 55 { 21.0 } else { 9.0 };
                run.gpu.insert(
                    frame,
                    GpuFrame {
                        total_ms,
                        passes: vec![("cull".to_owned(), 0.05), ("gbuffer".to_owned(), 1.5)],
                    },
                );
                run.latency.insert(frame, total_ms + 0.4);
            }
        }
        run.drawn_levels = vec![[3; LEVELS]; 4];
        run.memory = vec![MemoryReport {
            pool: 128 << 20,
            total: 300 << 20,
            ..MemoryReport::default()
        }];
        run.generation = GenerationSample {
            fill_ms: vec![1.0, 2.0],
            family_ms_per_child: vec![0.5],
            mesh_ms: vec![0.1],
            classify_ms: vec![0.2],
            uploaded_quads: 1000,
            wall_quads: 150,
        };
        run
    }

    fn header() -> Json {
        Json::object()
            .with("schema", crate::bench::REPORT_SCHEMA)
            .with("tool", "cpe bench")
            .with("scene", "cube")
            .with("mode", "route")
            .with("route", "lowpass")
            .with("build", "release")
            .with(
                "adapter",
                Json::object()
                    .with("name", "test")
                    .with("backend", "vulkan"),
            )
            .with(
                "machine",
                Json::object()
                    .with("threads", 12_u32)
                    .with("workers", 9_u32)
                    .with("bulk_limit", 5_u32),
            )
            .with("quality_tier", "high")
            .with("draw_path", "a")
            .with("hiz_enabled", false)
            .with(
                "resolution",
                vec![Json::from(1920_u32), Json::from(1080_u32)],
            )
            .with(
                "config",
                Json::object()
                    .with("tau_px", 6.0)
                    .with("max_resident", 5500_u32)
                    .with("max_in_frustum", 1400_u32)
                    .with("warm_up_frames", 60_u32)
                    .with("frame_hz", 60_u32)
                    .with("disk_cache", "fresh"),
            )
            .with("method", "test")
    }

    #[test]
    fn schema_2_fields_are_present_and_typed() {
        let run = synthetic_run();
        let report = route_report(&run, header());
        check_layout(&report, ROUTE_LAYOUT).expect("the report has the layout of schema 2");
        // The written text reads back to the same layout.
        let back = Json::parse(&report.render()).expect("valid JSON");
        check_layout(&back, ROUTE_LAYOUT).expect("the text has the layout too");
        // Values: frame_ms takes the GPU time where it is larger.
        assert_eq!(report.at("frames.count").and_then(Json::as_i64), Some(150));
        assert_eq!(report.at("frames.over_20").and_then(Json::as_i64), Some(1));
        assert_eq!(
            report.at("frames.over_16_6").and_then(Json::as_i64),
            Some(1)
        );
        assert_eq!(
            report
                .at("frames.missing_gpu_timings")
                .and_then(Json::as_i64),
            Some(15)
        );
        assert_eq!(
            report.at("frames.frame_ms.max").and_then(Json::as_f64),
            Some(21.0)
        );
        assert_eq!(
            report.at("frames.frame_ms.min").and_then(Json::as_f64),
            Some(3.0)
        );
        assert_eq!(
            report.at("stream.resident.max").and_then(Json::as_f64),
            Some(1149.0)
        );
        assert_eq!(
            report.at("stream.lag.share_max").and_then(Json::as_f64),
            Some(0.02)
        );
        // Two full windows of 60 frames, both saturated (the dry frames are in the third,
        // incomplete window).
        assert_eq!(
            report
                .at("stream.chunks_per_s.saturated_windows")
                .and_then(Json::as_i64),
            Some(2)
        );
        assert_eq!(
            report
                .at("stream.chunks_per_s.saturated_min")
                .and_then(Json::as_f64),
            Some(1659.0)
        );
        assert!(
            (report
                .at("stream.bias.share_at_most_1_2")
                .and_then(Json::as_f64)
                .unwrap()
                - 140.0 / 150.0)
                .abs()
                < 1e-12
        );
        assert_eq!(
            report.at("pool.wall_share").and_then(Json::as_f64),
            Some(0.15)
        );
        // The pool's use: capacity minus free, largest in the last frame.
        assert_eq!(
            report.at("pool.capacity_quads").and_then(Json::as_i64),
            Some(16_000_000)
        );
        assert_eq!(
            report.at("pool.quads_max").and_then(Json::as_i64),
            Some(2_149_000)
        );
        assert_eq!(
            report.at("pool.use_max_share").and_then(Json::as_f64),
            Some(2_149_000.0 / 16_000_000.0)
        );
        assert_eq!(report.at("gpu_ms.hiz"), Some(&Json::Null));
        assert_eq!(
            report
                .at("timeline")
                .and_then(Json::as_array)
                .map(<[Json]>::len),
            Some(5)
        );
        let segments = report
            .at("segments")
            .and_then(Json::as_array)
            .expect("segments");
        assert_eq!(segments[0].get("frames").and_then(Json::as_i64), Some(60));
        assert_eq!(segments[1].get("frames").and_then(Json::as_i64), Some(90));
        // A missing or mistyped field is named.
        let broken = Json::parse(&report.render().replace("\"over_20\"", "\"over_twenty\""))
            .expect("valid JSON");
        let error = check_layout(&broken, ROUTE_LAYOUT).expect_err("a field is missing");
        assert!(error.contains("`frames.over_20` is missing"), "{error}");
        let mistyped = header().with("frames", "none");
        let error = check_layout(&mistyped, ROUTE_LAYOUT).expect_err("mistyped");
        assert!(error.contains("`frames.count` is missing"), "{error}");
        let typed = Json::parse(
            &report
                .render()
                .replace("\"tool\": \"cpe bench\"", "\"tool\": 7"),
        )
        .expect("valid JSON");
        let error = check_layout(&typed, ROUTE_LAYOUT).expect_err("mistyped");
        assert!(
            error.contains("`tool` is number instead of string"),
            "{error}"
        );
        let old = Json::parse(
            &report
                .render()
                .replacen("\"schema\": 2", "\"schema\": 1", 1),
        )
        .expect("valid JSON");
        let error = check_layout(&old, ROUTE_LAYOUT).expect_err("an old schema");
        assert!(error.contains("schema 1 instead of 2"), "{error}");
        // The every-10th frames went without timestamps, each with its latency bound.
        assert_eq!(
            report.at("frames.bounded_frames").and_then(Json::as_i64),
            Some(15)
        );
        assert_eq!(
            report.at("frames.unknown_frames").and_then(Json::as_i64),
            Some(0)
        );
        assert_eq!(
            report.at("frames.late_share").and_then(Json::as_f64),
            Some(0.0)
        );
    }

    #[test]
    fn a_frame_whose_timestamps_were_lost_keeps_its_gpu_time() {
        // Frame 43 took 22 ms on the GPU, but its timestamps were overtaken by those of frame
        // 44 before the renderer collected them: only its latency bound says so. Frame 71 has
        // neither (its frame time is unknown).
        let mut run = synthetic_run();
        let spike = run.samples[43].render_frame;
        run.gpu.remove(&spike);
        run.latency.insert(spike, 22.0);
        let unknown = run.samples[71].render_frame;
        run.gpu.remove(&unknown);
        run.latency.remove(&unknown);
        // Two frames started late, one by more than a frame period.
        run.samples[90].late_ms = 4.0;
        run.samples[91].late_ms = 18.0;
        let frame_ms = run.frame_ms();
        assert_eq!(frame_ms[43], 22.0, "the bound, not the CPU time of 3 ms");
        assert_eq!(frame_ms[71], f64::INFINITY, "unknown: no limit holds");
        assert_eq!(frame_ms[44], 9.0, "timestamps win over the bound");
        let report = route_report(&run, header());
        // 55 (21 ms), 43 (22 ms bound) and 71 (unknown) are above 20 ms.
        assert_eq!(report.at("frames.over_20").and_then(Json::as_i64), Some(3));
        assert_eq!(
            report
                .at("frames.missing_gpu_timings")
                .and_then(Json::as_i64),
            Some(17)
        );
        assert_eq!(
            report.at("frames.bounded_frames").and_then(Json::as_i64),
            Some(16)
        );
        assert_eq!(
            report.at("frames.unknown_frames").and_then(Json::as_i64),
            Some(1)
        );
        assert_eq!(
            report.at("frames.late_frames").and_then(Json::as_i64),
            Some(2)
        );
        assert_eq!(
            report.at("frames.late_share").and_then(Json::as_f64),
            Some(2.0 / 150.0)
        );
        assert_eq!(
            report.at("frames.late_ms_max").and_then(Json::as_f64),
            Some(18.0)
        );
        // The visibility P99 over all 150 frames counts the 17 untimed ones as the slowest:
        // rank 149 lies among them, so it is unknown.
        assert_eq!(
            report.at("gpu_ms.visibility.p99_all"),
            Some(&Json::Null),
            "{}",
            report
                .at("gpu_ms.visibility")
                .map(Json::render)
                .unwrap_or_default()
        );
    }

    #[test]
    fn the_p99_counts_missing_frames_as_the_slowest() {
        let arrived: Vec<f64> = (1..=198).map(f64::from).collect();
        // 200 frames, 2 missing: rank 198 is the slowest arrived value.
        assert_eq!(p99_counting_missing_as_slowest(&arrived, 200), Some(198.0));
        // Without missing frames it is the nearest-rank P99.
        assert_eq!(
            p99_counting_missing_as_slowest(&arrived, 198),
            Some(crate::stats::percentile(&arrived, 99.0))
        );
        // Three missing frames of 200 reach rank 198.
        assert_eq!(p99_counting_missing_as_slowest(&arrived[..197], 200), None);
        assert_eq!(p99_counting_missing_as_slowest(&[], 0), None);
        assert_eq!(p99_counting_missing_as_slowest(&[1.0, 2.0], 1), None);
    }
}
