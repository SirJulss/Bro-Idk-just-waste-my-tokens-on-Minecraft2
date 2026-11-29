//! The injected backend and sink (STREAMING.md §3.4) and the display a sink shows per chunk:
//! wall masks and the GPU-timed integer fades of §6.3.
//!
//! cp-stream never names cp-render types (contract §3.1); cp-app implements [`MeshBackend`] with
//! `PreparedChunk::from_vec` and [`RenderSink`] with `VoxelScene`.

use cp_core::coords::ChunkKey;
use cp_core::face::Face;
use cp_mesh::{ChunkMesh, FACE_STORAGE_ORDER, storage_slot};

use crate::ids::SinkChunk;

/// Worker side: turns a built [`ChunkMesh`] into what the sink uploads. cp-app implements it with
/// `PreparedChunk::from_vec`.
pub trait MeshBackend: Send + Sync + 'static {
    /// The prepared mesh. Cloned when a cached mesh is re-inserted (a few KB of memcpy).
    type Mesh: Clone + Send + 'static;
    /// Prepares `mesh` of chunk `key`. `mesh` holds every wall range of every layer; the backend
    /// uploads exactly the ranges of §5.3: the six regular ranges of every layer and the six wall
    /// ranges of the opaque and fluid layers, never cutout walls.
    ///
    /// # Errors
    /// A message when the mesh cannot be prepared; the build counts as failed.
    fn prepare(&self, key: ChunkKey, mesh: &ChunkMesh) -> Result<Self::Mesh, String>;
    /// Bytes the prepared mesh uploads (the per-frame upload budget counts these).
    fn bytes(mesh: &Self::Mesh) -> u64;
}

/// Frame-thread side: the scene that holds and draws the streamed chunks. cp-app implements it
/// with `VoxelScene`. Every call happens inside [`crate::Streamer::update`] (or `remove_grid` and
/// `shutdown`); the sink applies them at its next flush.
pub trait RenderSink<M> {
    /// Inserts a chunk with its display. The upload may complete later; [`is_resident`] tells
    /// when it did.
    ///
    /// # Errors
    /// A [`Refusal`] handing the mesh back when the pool or the item table is full.
    ///
    /// [`is_resident`]: RenderSink::is_resident
    fn insert(&mut self, key: ChunkKey, mesh: M, display: Display)
    -> Result<SinkChunk, Refusal<M>>;
    /// Replaces the mesh of a held chunk; the display stays.
    ///
    /// # Errors
    /// A [`Refusal`] handing the mesh back when the new mesh does not fit.
    fn replace(&mut self, id: SinkChunk, mesh: M) -> Result<(), Refusal<M>>;
    /// Removes a held chunk.
    fn remove(&mut self, id: SinkChunk);
    /// Changes the display of a held chunk.
    fn set_display(&mut self, id: SinkChunk, display: Display);
    /// Applies a group atomically: every member is reserved or none; the group's uploads complete
    /// in one flush, and its removes and display changes take effect in that same flush. Returns
    /// the ids of the inserts in order.
    ///
    /// # Errors
    /// A [`RefusedGroup`] handing the whole group back unchanged.
    fn apply_group(&mut self, group: SinkGroup<M>) -> Result<Vec<SinkChunk>, RefusedGroup<M>>;
    /// True once the chunk's upload has completed (it is drawn as its display says).
    fn is_resident(&self, id: SinkChunk) -> bool;
    /// The free capacity now.
    fn capacity(&self) -> SinkCapacity;
}

/// What a sink shows of one chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Display {
    /// The wall ranges to draw (STREAMING.md §5.3).
    pub walls: WallBits,
    /// The fade.
    pub fade: FadeCmd,
    /// The LodLag heat byte (§6.10), `min(255, 64 · e_eye)`; 0 unless that debug view is on.
    pub debug: u8,
}

impl Display {
    /// Hidden, no walls: an inserted chunk that keeps no threshold.
    pub const HIDDEN: Self = Self {
        walls: WallBits::NONE,
        fade: FadeCmd::Hidden,
        debug: 0,
    };

    /// Fully drawn with the walls `walls`.
    #[must_use]
    pub const fn full(walls: WallBits) -> Self {
        Self {
            walls,
            fade: FadeCmd::Full,
            debug: 0,
        }
    }
}

/// Wall faces of a chunk: bit k = face [`FACE_STORAGE_ORDER`]`[k]` = +X, +Y, +Z, −X, −Y, −Z
/// (the storage-slot order of cp-mesh's ranges, NOT [`Face::index`] order). Maps 1:1 onto the
/// renderer's `WallMask::from_bits`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WallBits(pub u8);

impl WallBits {
    /// No wall.
    pub const NONE: Self = Self(0);
    /// All six walls.
    pub const ALL: Self = Self(0x3f);

    /// The bit of `face`.
    #[inline]
    #[must_use]
    pub const fn of(face: Face) -> Self {
        Self(1 << storage_slot(face))
    }

    /// True when the wall of `face` is set.
    #[inline]
    #[must_use]
    pub const fn contains(self, face: Face) -> bool {
        self.0 & (1 << storage_slot(face)) != 0
    }

    /// This mask with the wall of `face` set.
    #[inline]
    #[must_use]
    pub const fn with(self, face: Face) -> Self {
        Self(self.0 | (1 << storage_slot(face)))
    }

    /// True when no wall is set.
    #[inline]
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 & 0x3f == 0
    }

    /// The faces whose walls are set, in storage order.
    pub fn faces(self) -> impl Iterator<Item = Face> {
        FACE_STORAGE_ORDER
            .into_iter()
            .filter(move |&face| self.contains(face))
    }
}

/// Role of a family member in a ramp: children keep the thresholds below the level, parents the
/// ones at or above it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FadeRole {
    /// Keeps thresholds `b < level`.
    Child,
    /// Keeps thresholds `b >= level`.
    Parent,
}

/// Direction of a ramp: the level runs up to 16 (children appear) or down to 0 (the parent
/// appears).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FadeRamp {
    /// Level rises to 16.
    Up,
    /// Level falls to 0.
    Down,
}

/// Number of dither thresholds; levels run from 0 to this.
pub const FADE_LEVELS: u8 = 16;

/// The fade of a chunk (STREAMING.md §6.3): GPU-timed integer ramps on the 16 dither thresholds.
///
/// The level at frame clock `T` is `start_level` plus or minus `⌊16 · min(T − start, d) / d⌋`
/// steps (wrapping `u32` arithmetic; an elapsed time of 2^31 ms or more counts as 0; a duration
/// of 0 is 16 steps), clamped to `0..=16`. A child keeps the thresholds `b < level`, a parent
/// the thresholds `b >= level`. Parent and children of a family carry identical ramp parameters
/// and opposite roles, so every threshold belongs to exactly one of them in every frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FadeCmd {
    /// Child, static level 16: keeps every threshold.
    Full,
    /// Child, static level 0: keeps no threshold; the sink culls it.
    Hidden,
    /// A running ramp.
    Ramp {
        /// Child or parent.
        role: FadeRole,
        /// Direction.
        ramp: FadeRamp,
        /// Level at `start_ms`, `0..=16`.
        start_level: u8,
        /// Frame clock at the start, ms (wrapping).
        start_ms: u32,
        /// Duration of a full 16-step ramp in ms; 0 jumps at once.
        duration_ms: u16,
    },
}

/// The level of a ramp at frame clock `clock_ms` (the formula of STREAMING.md §6.3, identical to
/// the renderer's `Fade::level_at`).
#[must_use]
pub fn ramp_level(
    ramp: FadeRamp,
    start_level: u8,
    start_ms: u32,
    duration_ms: u16,
    clock_ms: u32,
) -> u8 {
    let start_level = start_level.min(FADE_LEVELS);
    let elapsed = clock_ms.wrapping_sub(start_ms);
    let elapsed = if elapsed >= 1 << 31 { 0 } else { elapsed };
    let steps = if duration_ms == 0 {
        u32::from(FADE_LEVELS)
    } else {
        let duration = u32::from(duration_ms);
        (u32::from(FADE_LEVELS) * elapsed.min(duration) / duration).min(u32::from(FADE_LEVELS))
    };
    // `steps <= 16` here.
    let steps = steps as u8;
    match ramp {
        FadeRamp::Up => (start_level + steps).min(FADE_LEVELS),
        FadeRamp::Down => start_level - start_level.min(steps),
    }
}

impl FadeCmd {
    /// The role: Full and Hidden are children.
    #[must_use]
    pub const fn role(self) -> FadeRole {
        match self {
            Self::Full | Self::Hidden => FadeRole::Child,
            Self::Ramp { role, .. } => role,
        }
    }

    /// The level at frame clock `clock_ms`.
    #[must_use]
    pub fn level_at(self, clock_ms: u32) -> u8 {
        match self {
            Self::Full => FADE_LEVELS,
            Self::Hidden => 0,
            Self::Ramp {
                ramp,
                start_level,
                start_ms,
                duration_ms,
                ..
            } => ramp_level(ramp, start_level, start_ms, duration_ms, clock_ms),
        }
    }

    /// True when the chunk keeps dither threshold `threshold` (`0..16`) at `clock_ms`.
    #[must_use]
    pub fn keeps(self, threshold: u8, clock_ms: u32) -> bool {
        let level = self.level_at(clock_ms);
        match self.role() {
            FadeRole::Child => threshold < level,
            FadeRole::Parent => threshold >= level,
        }
    }

    /// True when the chunk keeps at least one threshold at `clock_ms`.
    #[must_use]
    pub fn keeps_any(self, clock_ms: u32) -> bool {
        let level = self.level_at(clock_ms);
        match self.role() {
            FadeRole::Child => level > 0,
            FadeRole::Parent => level < FADE_LEVELS,
        }
    }
}

/// An atomic set of sink changes (edit groups, STREAMING.md §7.8).
#[derive(Debug)]
pub struct SinkGroup<M> {
    /// New chunks with their displays.
    pub inserts: Vec<(ChunkKey, M, Display)>,
    /// New meshes of held chunks (their displays stay unless `displays` changes them).
    pub replaces: Vec<(SinkChunk, M)>,
    /// Chunks to remove.
    pub removes: Vec<SinkChunk>,
    /// Display changes of held chunks.
    pub displays: Vec<(SinkChunk, Display)>,
}

impl<M> Default for SinkGroup<M> {
    fn default() -> Self {
        Self {
            inserts: Vec::new(),
            replaces: Vec::new(),
            removes: Vec::new(),
            displays: Vec::new(),
        }
    }
}

impl<M> SinkGroup<M> {
    /// Number of member operations (what the per-frame sink-op cap counts).
    #[must_use]
    pub fn len(&self) -> usize {
        self.inserts.len() + self.replaces.len() + self.removes.len() + self.displays.len()
    }

    /// True for a group without members.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A refused insert or replace: the mesh comes back.
#[derive(Debug)]
pub struct Refusal<M> {
    /// The mesh that was not taken.
    pub mesh: M,
    /// Why.
    pub reason: RefusalReason,
}

/// A refused group: the whole group comes back unchanged.
#[derive(Debug)]
pub struct RefusedGroup<M> {
    /// The group that was not applied.
    pub group: SinkGroup<M>,
    /// Why.
    pub reason: RefusalReason,
}

/// Why a sink refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefusalReason {
    /// The quad pool has no room.
    PoolFull,
    /// The draw-item table is full.
    ItemsFull,
    /// Anything else.
    Other(String),
}

/// Free capacity of a sink.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SinkCapacity {
    /// Free quads in the pool.
    pub pool_free_quads: u64,
    /// Quads of the largest free block.
    pub pool_largest_free_quads: u64,
    /// Free draw items.
    pub items_free: u32,
    /// Bytes inserted but not yet uploaded.
    pub pending_bytes: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wall_bits_follow_the_storage_order() {
        for (slot, face) in FACE_STORAGE_ORDER.into_iter().enumerate() {
            assert_eq!(WallBits::of(face), WallBits(1 << slot));
            assert!(WallBits::ALL.contains(face));
            assert!(!WallBits::NONE.contains(face));
        }
        let mask = WallBits::NONE.with(Face::NegX).with(Face::PosZ);
        assert_eq!(mask.0, 0b1100);
        assert_eq!(mask.faces().collect::<Vec<_>>(), [Face::PosZ, Face::NegX]);
    }

    #[test]
    fn ramp_levels_follow_the_formula() {
        // Up from 0 over 160 ms: one level per 10 ms.
        for t in 0..400_u32 {
            let level = ramp_level(FadeRamp::Up, 0, 1000, 160, 1000 + t);
            assert_eq!(u32::from(level), (t / 10).min(16), "{t}");
        }
        // Down from 9: nine steps, then 0.
        assert_eq!(ramp_level(FadeRamp::Down, 9, 0, 160, 0), 9);
        assert_eq!(ramp_level(FadeRamp::Down, 9, 0, 160, 45), 5);
        assert_eq!(ramp_level(FadeRamp::Down, 9, 0, 160, 1000), 0);
        // Duration 0 jumps; a clock before the start counts as no time.
        assert_eq!(ramp_level(FadeRamp::Up, 3, 50, 0, 50), 16);
        assert_eq!(ramp_level(FadeRamp::Up, 3, 50, 250, 49), 3);
        // Wrapping clocks.
        assert_eq!(ramp_level(FadeRamp::Up, 0, u32::MAX - 4, 16, 11), 16);
        assert_eq!(ramp_level(FadeRamp::Up, 0, u32::MAX - 4, 160, 5), 1);
    }

    #[test]
    fn parent_and_child_partition_every_threshold() {
        for ramp in [FadeRamp::Up, FadeRamp::Down] {
            for s0 in 0..=16 {
                for t in [0_u32, 1, 15, 16, 17, 100, 249, 250, 251, 10_000] {
                    let child = FadeCmd::Ramp {
                        role: FadeRole::Child,
                        ramp,
                        start_level: s0,
                        start_ms: 7,
                        duration_ms: 250,
                    };
                    let parent = FadeCmd::Ramp {
                        role: FadeRole::Parent,
                        ramp,
                        start_level: s0,
                        start_ms: 7,
                        duration_ms: 250,
                    };
                    for b in 0..16 {
                        assert_ne!(child.keeps(b, 7 + t), parent.keeps(b, 7 + t));
                    }
                }
            }
        }
        assert!(FadeCmd::Full.keeps_any(0) && !FadeCmd::Hidden.keeps_any(0));
        assert!((0..16).all(|b| FadeCmd::Full.keeps(b, 3) && !FadeCmd::Hidden.keeps(b, 3)));
    }
}
