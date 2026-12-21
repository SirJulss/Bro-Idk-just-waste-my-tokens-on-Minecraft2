//! The internal seam between selection (WP-D: everything the frame thread decides) and production
//! (WP-E, `src/produce/`: queue, pumps, jobs and caches), STREAMING.md §3.8.
//!
//! The frame thread ([`crate::Streamer::update`]) is the only caller. Per frame it calls, in this
//! order: [`Produce::invalidate`] for the dirty keys of the frame's receipts,
//! [`Produce::request_group`] for a new edit group, [`Produce::poll`] (step 2 of §7.1),
//! [`Produce::cached`] / [`Produce::keep`] / [`Produce::defer_drop`] while it applies the
//! frame, and [`Produce::set_wanted`] (step 9) with the whole wanted set.
//!
//! # Contract with the production side (WP-E)
//! - **Construction.** [`crate::Streamer::new`] calls
//!   `crate::produce::Producer::<B>::new(&config, jobs, backend, tables)`, which WP-E provides
//!   with the signature
//!   `fn new(config: &StreamConfig, jobs: JobSpawner, backend: Arc<B>, tables: StreamTables)
//!   -> Result<Producer<B>, StreamError>` for every `B: MeshBackend`, and
//!   `impl<B: MeshBackend> Produce<B::Mesh> for Producer<B>`.
//! - **Epochs.** `epoch` is the [`crate::StreamFrame::frame`] of the update that calls
//!   `set_wanted`; it increases by one per frame in Deterministic mode.
//! - **Identity of a request.** `(grid, kind)`. A request of the same identity whose `revisions`
//!   differ is a different request (the old one is stale). The band and key of a still-wanted
//!   request may change from frame to frame (priorities live on the frame thread, §7.7).
//! - **Cancellation.** A request missing from the latest wanted set is unwanted: a pending one
//!   never runs, a running one has its flag set (except in Deterministic mode, where nothing is
//!   cancelled and unwanted results are delivered anyway). Edit groups are never cancelled.
//! - **Results.** One [`BuildResult`] per finished request. A Family result has one item per
//!   child the job looked at, in child order; children it skipped because their quick class is
//!   Empty or their quick subtree is empty may be left out. A Single result has one item. Every
//!   item carries the revision the request named for that key.
//! - **Modes.** Realtime and Settle: `poll` never blocks. Inline: every wanted request runs
//!   inside `set_wanted` or `poll` on the calling thread, and `poll` returns them. Deterministic
//!   `{ latency_frames: n }`: the update of frame `f` calls `poll` after `set_wanted` of epoch
//!   `f − 1`; that `poll` blocks until every request first published at an epoch
//!   `<= f − n` has finished, and returns exactly those results (and those of edit groups
//!   requested at frames `<= f − n`), ordered by `(publish_frame, GridId, LodKey)` of the
//!   request (the parent key for families). The frame thread then passes `max = usize::MAX`.
//! - **Caches.** `cached` returns a clone and keeps the entry; `keep` inserts or refreshes an
//!   entry (LRU by bytes); `invalidate` drops every revision of the key from the memory and
//!   class caches; `forget_grid` drops a removed grid's entries, requests and results.
//! - **Results in Realtime and Settle mode** come in the order they finished, except that edit
//!   group results go first (I11: a group must not wait behind streaming results).
//! - **Deterministic mode:** a job's result is in the channel before its state says it finished,
//!   so a blocking poll that sees a due job finished also receives its result.
//!
//! # Additions to the frozen §3.8 text
//! Recorded as deviations: [`Produce::set_mode`] (the mode changes at run time, for example from
//! Settle to Realtime after start-up), [`Produce::forget_grid`] (a removed grid's cache entries
//! and requests must not reach a grid added later under the same id), [`BuildRequest::cache_salt`]
//! (the disk key of §5.6 needs the grid salt, which nothing else hands to the production side),
//! and the field lists of [`ProduceStats`], [`BuildMs`] and [`BuildSource`], which §3.8 names
//! without fields. The seam is `pub` (hidden from the docs) instead of `pub(crate)`, so that the
//! integration tests of `tests/stream/` can drive [`crate::Streamer`] with a mock producer
//! ([`crate::Streamer::with_producer`]).
//!
//! An edit group may grow while it waits: walls-only helpers it needs are requested with a
//! second [`Produce::request_group`] call under the same group id, whose result carries the same
//! `group` (the frame thread matches items by key and revision).

use std::sync::Arc;

use cp_core::coords::{ChunkKey, LodKey};
use cp_core::ids::GridId;
use cp_voxel::{NodeClass, VoxelSnapshot};

use crate::config::StreamMode;

/// The production side as the frame thread sees it. See the [module documentation](self) for
/// the protocol.
pub trait Produce<M: Clone + Send + 'static>: Send {
    /// Replaces the wanted set with `wanted` (every request the frame thread wants built now, in
    /// no particular order) and publishes the most urgent ones to the workers. The producer may
    /// take the requests out of the vector; the caller clears it before reuse.
    fn set_wanted(&mut self, epoch: u64, wanted: &mut Vec<BuildRequest>);
    /// Queues an edit group (Interactive, never cancelled): every member is a Single request; the
    /// results carry `group: Some(group)`.
    fn request_group(&mut self, group: u64, members: Vec<BuildRequest>);
    /// Moves at most `max` finished results into `out`. Never blocks except in Deterministic
    /// mode (see the module documentation).
    fn poll(&mut self, out: &mut Vec<BuildResult<M>>, max: usize);
    /// A clone of the memory-cache entry of `key` at `revision`, if any.
    fn cached(&mut self, key: ChunkKey, revision: u64) -> Option<CachedMesh<M>>;
    /// Puts a mesh into the memory cache (a mesh that left the sink, or a stale result).
    fn keep(&mut self, key: ChunkKey, entry: CachedMesh<M>);
    /// Drops every cached revision of `key` (an edit changed it).
    fn invalidate(&mut self, key: ChunkKey);
    /// The grid was removed (`Streamer::remove_grid`): drops every memory- and class-cache
    /// entry of `grid`, cancels its requests and edit groups, and never delivers a result of
    /// them. Revisions are session-local counters of a world, so a grid added later under the
    /// same id (another world, revisions from 0 again) must not see any of it. The disk cache
    /// keeps its records: their keys name the generator and the overrides (§5.6).
    fn forget_grid(&mut self, grid: GridId);
    /// Drops `item` on the housekeeping thread (no drop above 64 KiB on the frame thread).
    fn defer_drop(&mut self, item: Box<dyn Send>);
    /// The mode changed (Settle runs jobs Interactive; Deterministic fixes the latency).
    fn set_mode(&mut self, mode: StreamMode);
    /// Counters of the production side.
    fn stats(&self) -> ProduceStats;
    /// Cancels everything and joins the housekeeping thread; called once.
    fn shutdown(&mut self);
}

/// What one request builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BuildKind {
    /// The eight children of `parent` (level >= 1) from one family sample (§5.2).
    Family {
        /// The parent; the items are its children.
        parent: LodKey,
    },
    /// One chunk from its own padded sample.
    Single {
        /// The chunk.
        key: LodKey,
    },
}

impl BuildKind {
    /// The key the request is named by: the parent of a family, the chunk of a single.
    #[must_use]
    pub const fn key(self) -> LodKey {
        match self {
            Self::Family { parent } => parent,
            Self::Single { key } => key,
        }
    }
}

/// One wanted build.
#[derive(Clone, Debug)]
pub struct BuildRequest {
    /// The grid.
    pub grid: GridId,
    /// Reference planes of the body, used for the sea joint of the local cover.
    pub cube: Option<crate::CubeFrame>,
    /// Family or single.
    pub kind: BuildKind,
    /// The snapshot to build from.
    pub snapshot: Arc<VoxelSnapshot>,
    /// `snapshot.revision` of each child in child order (Family) or of the chunk in `[0]`
    /// (Single; the other entries are 0). The items of the result carry these.
    pub revisions: [u64; 8],
    /// Urgency band 0..=3 (§7.7): 0 due now inside a frustum, 1 due with look-ahead inside a
    /// frustum, 2 due elsewhere, 3 merges and prefetch.
    pub band: u8,
    /// Priority key inside the band, `⌊2^24 / (1 + p)⌋`: lower is more urgent.
    pub key: u32,
    /// True when the disk cache may serve or store this build (level >= the disk's
    /// `min_level`, a grid salt, a disk configured). Implies `cache_salt.is_some()`.
    pub disk: bool,
    /// The frame at which this request (this identity and these revisions) was first published.
    pub publish_frame: u64,
    /// The grid's persistent salt (`hash_str(body key)`, §3.3) for the disk key of §5.6; `None`
    /// for grids without one, which never use the disk.
    pub cache_salt: Option<u64>,
}

/// The outcome of building one chunk.
#[derive(Clone, Debug)]
pub enum BuildOutcome<M> {
    /// No mesh is needed: class Empty, or cells that give no uploaded quad.
    Void {
        /// The chunk's class (from its cells, or the quick class).
        class: NodeClass,
        /// True when the whole subtree is known to be air.
        subtree_empty: bool,
    },
    /// A prepared mesh with at least one uploaded quad.
    Mesh {
        /// The chunk's class from its interior cells.
        class: NodeClass,
        /// The prepared mesh.
        mesh: M,
        /// What the frame thread needs to know about it.
        summary: MeshSummary,
    },
    /// Building failed (`MeshError`, a contained panic, a backend error); treated as void and
    /// retried after 1 s, doubling to 30 s.
    Failed(String),
}

/// A finished request.
#[derive(Clone, Debug)]
pub struct BuildResult<M> {
    /// The grid.
    pub grid: GridId,
    /// The edit group the request belonged to, if any.
    pub group: Option<u64>,
    /// `(key, revision, outcome)` per built chunk.
    pub items: Vec<(LodKey, u64, BuildOutcome<M>)>,
    /// Where the time went.
    pub ms: BuildMs,
    /// Where the result came from.
    pub source: BuildSource,
}

/// The frame thread's view of a built mesh.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct MeshSummary {
    /// Uploaded quads (regular ranges of every layer, wall ranges of the opaque and fluid layers).
    pub quads: u32,
    /// Uploaded regular quads; 0 makes a walls-only (dormant) chunk.
    pub regular_quads: u32,
    /// Faces with uploaded wall quads, in [`crate::WallBits`] order.
    pub wall_faces: u8,
    /// Cell bounds `[min, max]` (inclusive, chunk cells) of every uploaded quad, if any.
    pub bounds: Option<[[u8; 3]; 2]>,
    /// Solid face quadrants: bit `4·k + q` is set when every one of the 16 × 16 boundary cells
    /// of quadrant `q` on the face [`cp_mesh::FACE_STORAGE_ORDER`]`[k]` shows a cube of the
    /// opaque layer (a regular or a wall quad of that face covers it). `q = (u ≥ 16) + 2 · (v ≥
    /// 16)` with `u`, `v` the cell coordinates along the axes `(a + 1) mod 3` and `(a + 2) mod
    /// 3` of the face's axis `a`. A neighbour of another level needs no wall towards a solid
    /// quadrant (§5.3; [`crate::walls`]). 0 (nothing known to be solid) is always safe.
    pub solid_faces: u32,
}

/// [`MeshSummary::solid_faces`] of a chunk whose boundary cells are all solid cubes.
pub const SOLID_FACES_ALL: u32 = 0x00ff_ffff;

impl MeshSummary {
    /// [`Self::solid_faces`] of `mesh`: per face and quadrant, whether the opaque layer's quads
    /// of that face on the chunk boundary (regular ones where the same-level neighbour shows
    /// the face, wall quads where it hides it) cover all 256 boundary cells. The quads of one
    /// face and plane never overlap, so the covered area decides.
    #[must_use]
    pub fn solid_faces_of(mesh: &cp_mesh::ChunkMesh) -> u32 {
        use cp_mesh::{FACE_STORAGE_ORDER, Layer, storage_slot};
        let mut bits = 0_u32;
        for face in FACE_STORAGE_ORDER {
            let axis = face.axis();
            let (u_axis, v_axis) = (face.u_axis(), face.v_axis());
            let boundary = if face.is_negative() { 0 } else { 63 };
            let mut area = [0_u32; 4];
            let walls = mesh.wall_quads(Layer::Opaque, face).iter();
            let regular = mesh
                .regular_quads(Layer::Opaque, face)
                .iter()
                .filter(|quad| quad.cell_half()[axis] == boundary);
            for quad in walls.chain(regular) {
                let cell = quad.cell_half();
                let (u0, v0) = (u32::from(cell[u_axis]), u32::from(cell[v_axis]));
                let (u1, v1) = (
                    u0 + u32::from(quad.width_half()),
                    v0 + u32::from(quad.height_half()),
                );
                // Half cells of `[a, b)` in the quadrant range `[32·h, 32·h + 32)`.
                let part = |a: u32, b: u32, h: u32| {
                    let (lo, hi) = (32 * h, 32 * h + 32);
                    b.min(hi).saturating_sub(a.max(lo))
                };
                for (q, covered) in area.iter_mut().enumerate() {
                    let q = q as u32;
                    *covered += part(u0, u1, q & 1) * part(v0, v1, q >> 1);
                }
            }
            for (q, &covered) in area.iter().enumerate() {
                if covered >= 32 * 32 {
                    bits |= 1 << (4 * storage_slot(face) + q);
                }
            }
        }
        bits
    }
}

/// A memory-cache entry.
#[derive(Clone, Debug)]
pub struct CachedMesh<M> {
    /// The snapshot revision the mesh was built at.
    pub revision: u64,
    /// The chunk's class.
    pub class: NodeClass,
    /// The prepared mesh.
    pub mesh: M,
    /// Its summary.
    pub summary: MeshSummary,
    /// [`crate::MeshBackend::bytes`] of the mesh.
    pub bytes: u64,
}

/// Times of one request in ms of wall time (statistics only; never decides anything).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BuildMs {
    /// From publishing to the start of the job.
    pub queued: f32,
    /// Classification.
    pub classify: f32,
    /// Base fill (padded or family sample).
    pub fill: f32,
    /// Meshing.
    pub mesh: f32,
    /// `MeshBackend::prepare`.
    pub prepare: f32,
    /// From the start of the job to its end.
    pub total: f32,
}

/// Where a result came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BuildSource {
    /// A job sampled and meshed it.
    #[default]
    Job,
    /// The disk mesh cache served every item.
    Disk,
    /// The class or memory cache answered without a job.
    Cache,
}

/// Counters of the production side.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProduceStats {
    /// Requests wanted but not started (published or not).
    pub queued: u32,
    /// Requests taken by a pump and not finished.
    pub running: u32,
    /// Finished results not yet polled.
    pub undrained: u32,
    /// Edit groups not yet fully delivered.
    pub groups: u32,
    /// Chunk builds finished (cumulative).
    pub completed: u64,
    /// Builds with at least one uploaded quad (cumulative).
    pub non_empty: u64,
    /// Builds that found the chunk void (cumulative).
    pub void_job: u64,
    /// Builds that gave a walls-only mesh (cumulative).
    pub dormant: u64,
    /// Requests cancelled before or while running (cumulative).
    pub cancelled: u64,
    /// Builds that failed (cumulative).
    pub failed: u64,
    /// Memory-cache hits (cumulative).
    pub mem_hits: u64,
    /// Disk-cache hits (cumulative).
    pub disk_hits: u64,
    /// Disk-cache misses (cumulative).
    pub disk_misses: u64,
    /// Disk records that failed decoding or validation (cumulative).
    pub disk_corrupt: u64,
    /// Disk writes dropped because the housekeeping queue was full (cumulative).
    pub disk_writes_dropped: u64,
    /// Median job time in ms.
    pub job_ms_p50: f32,
    /// 99th percentile of the job time in ms.
    pub job_ms_p99: f32,
    /// EWMA of the time of one unit of work in ms.
    pub unit_ms: f32,
}
