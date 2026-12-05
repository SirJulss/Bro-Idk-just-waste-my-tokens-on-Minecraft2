//! Settings of a [`crate::Streamer`] (STREAMING.md §2.3, §3.3, §7.12).

use std::path::PathBuf;
use std::sync::Arc;

use cp_core::block::{BlockFlags, BlockRender};

use crate::streamer::StreamError;

/// Every tunable of the render residency. [`StreamConfig::default`] holds the binding defaults of
/// STREAMING.md §2.3; units are given per field.
#[derive(Clone, Debug, PartialEq)]
pub struct StreamConfig {
    /// Target projected cell size τ in px of the reference viewport (6.0 on every tier).
    pub tau_px: f64,
    /// Height of the reference viewport in px (1080): focal lengths use `min(H, this)`.
    pub reference_height_px: u32,
    /// Smallest distance of the level-0/1 split in m at any bias (240.0, §7.2).
    pub level1_floor_m: f64,
    /// Hysteresis between split and merge (0.15): merge iff `e < 1 / (1 + hysteresis)`.
    pub hysteresis: f64,
    /// Look-ahead along the view velocity in s (0.5).
    pub lookahead_s: f64,
    /// Longest look-ahead in m (2,000.0).
    pub lookahead_max_m: f64,
    /// Gain of nodes in the cube-edge silhouette band (1.5; 1.0 disables).
    pub silhouette_gain: f64,
    /// Apply this grid's core occluder to Frustum views too (UNIVERSUM.md H-D1).
    pub frustum_core_occlusion: bool,
    /// Radius (m) within which an undisplayed Omni observer contributes detail (E4 L13).
    /// Other views still select their entire cut. None gives ordinary unbounded Omni views.
    pub omni_detail_radius_m: Option<f64>,
    /// Gain of skyline nodes (1.5; 1.0 disables).
    pub skyline_gain: f64,
    /// Eye altitude above the reference surface in m below which skylines are tracked (5,000.0).
    pub skyline_max_altitude_m: f64,
    /// Duration of a normal fade in ms of the frame clock (250).
    pub fade_ms: u16,
    /// Duration of a fast fade (lagging or forced) in ms (66).
    pub fast_fade_ms: u16,
    /// Hard cap of chunks held by the sink, summed over all grids (5,500).
    pub max_resident: u32,
    /// Hard cap of drawn chunks meeting the Primary frustum, summed over all grids (1,400).
    pub max_in_frustum: u32,
    /// Fill of both caps up to which new splits are admitted (0.8).
    pub select_fill: f64,
    /// Most families whose ramp runs at the same time (128).
    pub max_open_families: u32,
    /// Most ramps started per frame (32).
    pub max_new_transitions: u32,
    /// Most nodes the incremental walk touches per frame (6,000).
    pub max_visits: u32,
    /// Most build results drained per frame (128).
    pub max_results: u32,
    /// Longest result drain per frame in ms of wall time (0.25), Realtime mode only.
    pub max_result_ms: f64,
    /// Most sink calls per frame (512); one group counts its members.
    pub max_sink_ops: u32,
    /// Most bytes of newly inserted meshes per frame ([`crate::MeshBackend::bytes`], 4 MiB).
    pub upload_bytes_per_frame: u64,
    /// Budget of the memory mesh cache in bytes (256 MiB).
    pub mem_cache_bytes: usize,
    /// Entries of the class cache (2^20).
    pub class_cache_entries: usize,
    /// The disk mesh cache, or `None` for none.
    pub disk: Option<DiskCacheConfig>,
    /// Length of one pump job's slice in ms (2.0).
    pub pump_slice_ms: f64,
    /// Frames after which an unused node is freed (600).
    pub node_ttl_frames: u32,
    /// Scheduling mode (§7.12).
    pub mode: StreamMode,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            tau_px: 6.0,
            reference_height_px: 1080,
            level1_floor_m: 240.0,
            hysteresis: 0.15,
            lookahead_s: 0.5,
            lookahead_max_m: 2_000.0,
            silhouette_gain: 1.5,
            frustum_core_occlusion: false,
            omni_detail_radius_m: None,
            skyline_gain: 1.5,
            skyline_max_altitude_m: 5_000.0,
            fade_ms: 250,
            fast_fade_ms: 66,
            max_resident: 5_500,
            max_in_frustum: 1_400,
            select_fill: 0.8,
            max_open_families: 128,
            max_new_transitions: 32,
            max_visits: 6_000,
            max_results: 128,
            max_result_ms: 0.25,
            max_sink_ops: 512,
            upload_bytes_per_frame: 4 << 20,
            mem_cache_bytes: 256 << 20,
            class_cache_entries: 1 << 20,
            disk: None,
            pump_slice_ms: 2.0,
            node_ttl_frames: 600,
            mode: StreamMode::Realtime,
        }
    }
}

impl StreamConfig {
    /// Checks the ranges every computation relies on.
    ///
    /// # Errors
    /// [`StreamError::InvalidConfig`] naming the first field out of range.
    pub fn validate(&self) -> Result<(), StreamError> {
        let positive = |value: f64| value.is_finite() && value > 0.0;
        let check = |ok: bool, field: &str| {
            if ok {
                Ok(())
            } else {
                Err(StreamError::InvalidConfig(format!(
                    "StreamConfig::{field} is out of range"
                )))
            }
        };
        check(positive(self.tau_px), "tau_px")?;
        check(
            self.omni_detail_radius_m.is_none_or(positive),
            "omni_detail_radius_m",
        )?;
        check(self.reference_height_px > 0, "reference_height_px")?;
        check(
            self.level1_floor_m.is_finite() && self.level1_floor_m >= 0.0,
            "level1_floor_m",
        )?;
        check(
            self.hysteresis.is_finite() && self.hysteresis >= 0.0,
            "hysteresis",
        )?;
        check(
            self.lookahead_s.is_finite() && self.lookahead_s >= 0.0,
            "lookahead_s",
        )?;
        check(
            self.lookahead_max_m.is_finite() && self.lookahead_max_m >= 0.0,
            "lookahead_max_m",
        )?;
        check(
            self.silhouette_gain.is_finite() && self.silhouette_gain >= 1.0,
            "silhouette_gain",
        )?;
        check(
            self.skyline_gain.is_finite() && self.skyline_gain >= 1.0,
            "skyline_gain",
        )?;
        check(
            self.skyline_max_altitude_m.is_finite(),
            "skyline_max_altitude_m",
        )?;
        check(self.fast_fade_ms <= self.fade_ms, "fast_fade_ms")?;
        check(self.max_resident > 0, "max_resident")?;
        check(self.max_in_frustum > 0, "max_in_frustum")?;
        check(
            self.select_fill.is_finite() && self.select_fill > 0.0 && self.select_fill <= 1.0,
            "select_fill",
        )?;
        check(self.max_open_families > 0, "max_open_families")?;
        check(self.max_new_transitions > 0, "max_new_transitions")?;
        check(self.max_visits >= 64, "max_visits")?;
        check(self.max_results > 0, "max_results")?;
        check(positive(self.max_result_ms), "max_result_ms")?;
        // A family start of nine members and its neighbours must fit into one frame.
        check(self.max_sink_ops >= 64, "max_sink_ops")?;
        check(self.upload_bytes_per_frame > 0, "upload_bytes_per_frame")?;
        check(positive(self.pump_slice_ms), "pump_slice_ms")?;
        check(self.node_ttl_frames > 0, "node_ttl_frames")?;
        if let StreamMode::Deterministic { latency_frames } = self.mode {
            check(latency_frames > 0, "mode.latency_frames")?;
        }
        Ok(())
    }

    /// The merge factor `1 + hysteresis` (1.15): children merge when `e < 1 / merge_factor`.
    #[must_use]
    pub fn merge_factor(&self) -> f64 {
        1.0 + self.hysteresis
    }
}

/// The disk mesh cache (STREAMING.md §5.6, §7.9): a cp-save pack store for meshes of levels
/// `>= min_level`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskCacheConfig {
    /// Directory of the pack files; never inside the repository.
    pub dir: PathBuf,
    /// Byte budget of all packs (1 GiB).
    pub budget_bytes: u64,
    /// Bytes after which a pack is sealed (64 MiB).
    pub pack_bytes: u64,
    /// Coarsest level that is always rebuilt plus one (3: levels 0–2 never use the disk).
    pub min_level: u8,
}

impl DiskCacheConfig {
    /// The defaults of STREAMING.md §2.3 in `dir`: 1 GiB in packs of 64 MiB, levels >= 3.
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            budget_bytes: 1 << 30,
            pack_bytes: 64 << 20,
            min_level: 3,
        }
    }
}

/// Scheduling mode (STREAMING.md §7.12).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StreamMode {
    /// `cpe run` and real-time benches: never blocks; fades of 250 ms (66 ms when lagging).
    Realtime,
    /// Start-up, teleports and fixed-camera shots: jobs run Interactive, transitions are instant;
    /// [`crate::Streamer::is_settled`] reports when the wanted cut is drawn.
    Settle,
    /// Route shots, probes and determinism gates: the results of requests published at frame n
    /// are applied exactly at frame `n + latency_frames`; view biases are fixed by the caller
    /// (1.0 for E3), and the caller passes `clock_ms = ⌊frame · 1000 / 60⌋`.
    Deterministic {
        /// Fixed result latency in frames (4), at least 1.
        latency_frames: u32,
    },
    /// Unit tests: every job runs inside [`crate::Streamer::update`].
    Inline,
}

impl StreamMode {
    /// Deterministic mode with the default latency of 4 frames.
    pub const DETERMINISTIC: Self = Self::Deterministic { latency_frames: 4 };

    /// True for the modes whose decisions must not depend on wall-clock time.
    #[must_use]
    pub const fn is_reproducible(self) -> bool {
        matches!(self, Self::Deterministic { .. } | Self::Inline)
    }

    /// True when transitions switch without a fade.
    #[must_use]
    pub const fn is_instant(self) -> bool {
        matches!(self, Self::Settle)
    }
}

/// The content tables the production side meshes with (contract §4.4: the registry's
/// `BlockTables` as plain slices) and the content hash that enters the disk-cache key (§5.6).
#[derive(Clone, Debug)]
pub struct StreamTables {
    /// Flags per block state.
    pub flags: Arc<[BlockFlags]>,
    /// Render description per block state.
    pub render: Arc<[BlockRender]>,
    /// Cull group per block state (0 = none).
    pub cull_group: Arc<[u16]>,
    /// Persistent key per block state (the apron stamp of §5.6 hashes keys, never ids).
    pub state_keys: Arc<[Box<str>]>,
    /// `Registry::content_hash` of the content the tables come from.
    pub content_hash: u64,
}

impl StreamTables {
    /// Number of block states.
    #[must_use]
    pub fn len(&self) -> usize {
        self.flags.len()
    }

    /// True for tables without states.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.flags.is_empty()
    }
}
