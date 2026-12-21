//! The glue between cp-stream and cp-render (docs/STREAMING.md §8.2): cp-stream never names
//! cp-render types, so cp-app implements its injected backend and sink here.
//!
//! - [`PreparedBackend`] (`MeshBackend<Mesh = PreparedChunk>`, worker side) uploads the ranges of
//!   §5.3 ([`upload_ranges`]): every regular range of every layer, the wall ranges of the opaque
//!   and fluid layers, never cutout walls; the checks of cp-render run on the worker
//!   (`PreparedChunk::from_vec`).
//! - [`SceneSink`] (`RenderSink<PreparedChunk>`, frame thread) borrows the renderer's
//!   `VoxelScene` for one update and keeps the `SinkChunk → ChunkId` map in a [`SinkState`]
//!   that lives across frames. An insert queues the mesh on the streaming lane with its walls,
//!   fade and up mode, all stored on the pending chunk and baked in when its upload completes;
//!   groups go to `VoxelScene::apply_group`.
//! - The conversions [`wall_mask`], [`fade`] and [`up_mode`] (§6.8: `Face(owner)` when the
//!   chunk box widened by one cell lies in one owner cone, else `PerCell`).
//! - [`BiasGovernor`] feeds cp-stream's governor (§3.7) with the GPU time of each newly timed
//!   frame.

use std::path::PathBuf;
use std::sync::{PoisonError, RwLock};

use cp_content::Registry;
use cp_core::coords::{ChunkKey, LodKey};
use cp_core::face::Face;
use cp_core::ids::{BlockStateId, GridId};
use cp_core::math::DVec3;
use cp_core::quad::PackedQuad;
use cp_mesh::{ChunkMesh, Layer, RANGES_PER_LAYER, WALL_RANGE_OFFSET};
use cp_render::frame_graph::FrameTimings;
use cp_render::voxel::{
    ChunkDisplay, ChunkId, Fade, GroupInsert, LayerCounts, ObjectId, PreparedChunk, QUAD_BYTES,
    UpMode, UploadGroup, VoxelError, VoxelScene, WallMask,
};
use cp_stream::{
    Display, FadeCmd, FadeRamp, FadeRole, Governor, MeshBackend, Refusal, RefusalReason,
    RefusedGroup, RenderSink, SinkCapacity, SinkChunk, SinkGroup, StreamTables, WallBits,
};

/// Frame-time target of the LOD-bias governor at 60 Hz, ms (STREAMING.md §3.7).
pub const GOVERNOR_TARGET_MS: f64 = 16.6;

/// The environment variable that overrides the directory of the disk mesh cache (§7.9).
pub const CACHE_DIR_ENV: &str = "CP_CACHE_DIR";

/// Worker side of the streamer: turns a built [`ChunkMesh`] into a checked [`PreparedChunk`] of
/// the render object that draws its grid.
///
/// Every grid the streamer serves must be [`registered`](Self::register) with its object before
/// its first chunk is built; a mesh of an unknown grid fails to prepare (the build counts as
/// failed and is retried by cp-stream).
#[derive(Debug, Default)]
pub struct PreparedBackend {
    objects: RwLock<Vec<(GridId, ObjectId)>>,
}

impl PreparedBackend {
    /// A backend without grids.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Draws the chunks of `grid` with `object` from now on (replaces an earlier object).
    pub fn register(&self, grid: GridId, object: ObjectId) {
        let mut objects = self.objects.write().unwrap_or_else(PoisonError::into_inner);
        objects.retain(|(known, _)| *known != grid);
        objects.push((grid, object));
    }

    /// Forgets `grid`.
    pub fn unregister(&self, grid: GridId) {
        self.objects
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(known, _)| *known != grid);
    }

    /// The object that draws `grid`, if it is registered.
    #[must_use]
    pub fn object_of(&self, grid: GridId) -> Option<ObjectId> {
        self.objects
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(known, _)| *known == grid)
            .map(|(_, object)| *object)
    }
}

impl MeshBackend for PreparedBackend {
    type Mesh = PreparedChunk;

    fn prepare(&self, key: ChunkKey, mesh: &ChunkMesh) -> Result<PreparedChunk, String> {
        let object = self
            .object_of(key.grid)
            .ok_or_else(|| format!("no render object is registered for grid {:?}", key.grid))?;
        let (quads, layers) = upload_ranges(mesh);
        PreparedChunk::from_vec(quads, layers, key.lod.origin_voxel(), key.lod.level, object)
            .map_err(|error| format!("chunk {:?}: {error}", key.lod))
    }

    fn bytes(mesh: &PreparedChunk) -> u64 {
        mesh.quads().len() as u64 * QUAD_BYTES
    }
}

/// The quads and range counts of `mesh` that a streamed chunk uploads (STREAMING.md §5.3), in
/// the layout of cp-render (layers in storage order, twelve slots each): the six regular ranges
/// of every layer and the six wall ranges of the opaque and fluid layers. Cutout wall ranges
/// are left out (their counts are 0): a leaf sheet on a chunk border inside a crown reads as an
/// artefact. Which walls are drawn is then the chunk's wall mask alone, so a mask change never
/// needs a new upload.
#[must_use]
pub fn upload_ranges(mesh: &ChunkMesh) -> (Vec<PackedQuad>, [LayerCounts; 3]) {
    let uploaded = Layer::ALL
        .iter()
        .map(|&layer| {
            let ranges = mesh.layer(layer);
            if layer == Layer::Cutout {
                ranges.regular_len()
            } else {
                ranges.len()
            }
        })
        .sum();
    let mut quads = Vec::with_capacity(uploaded);
    let mut layers = [LayerCounts::EMPTY; 3];
    for layer in Layer::ALL {
        let ranges = mesh.layer(layer);
        let mut slots = [0_u32; RANGES_PER_LAYER];
        for (slot, count) in slots.iter_mut().enumerate() {
            if layer == Layer::Cutout && slot >= WALL_RANGE_OFFSET {
                continue;
            }
            let range = ranges.slot(slot);
            // A range holds at most a chunk's worth of quads.
            *count = range.len() as u32;
            quads.extend_from_slice(&mesh.quads[range]);
        }
        layers[layer.index()] = LayerCounts::from_slots(slots);
    }
    (quads, layers)
}

/// The renderer's wall mask of cp-stream's wall bits: both use the storage-slot order
/// `+X, +Y, +Z, −X, −Y, −Z` (STREAMING.md §3.4), so the bits map 1:1.
#[must_use]
pub fn wall_mask(bits: WallBits) -> WallMask {
    WallMask::from_bits(bits.0)
}

/// The renderer's fade of a fade command (STREAMING.md §6.3): `Full` and `Hidden` are the
/// static child levels 16 and 0, a ramp keeps its role, direction, start level, start clock and
/// duration.
#[must_use]
pub fn fade(command: FadeCmd) -> Fade {
    match command {
        FadeCmd::Full => Fade::FULL,
        FadeCmd::Hidden => Fade::HIDDEN,
        FadeCmd::Ramp {
            role,
            ramp,
            start_level,
            start_ms,
            duration_ms,
        } => Fade::ramp(
            match role {
                FadeRole::Child => cp_render::voxel::FadeRole::Child,
                FadeRole::Parent => cp_render::voxel::FadeRole::Parent,
            },
            match ramp {
                FadeRamp::Up => cp_render::voxel::FadeRamp::Up,
                FadeRamp::Down => cp_render::voxel::FadeRamp::Down,
            },
            start_level,
            start_ms,
            duration_ms,
        ),
    }
}

/// The renderer's display of a chunk: walls, fade and the LodLag heat byte.
#[must_use]
pub fn chunk_display(display: Display) -> ChunkDisplay {
    ChunkDisplay {
        walls: wall_mask(display.walls),
        fade: fade(display.fade),
        debug: display.debug,
    }
}

/// The up mode of a chunk of a cube body whose lattice centre is `centre` (the body's
/// `grid_offset`; STREAMING.md §6.8): [`UpMode::Face`] of the owner face when all eight corners
/// of the chunk box widened by one cell of its level have that owner (owner regions are convex
/// cones, so the whole widened box has it), otherwise [`UpMode::PerCell`]. Owners are the
/// dominant axis of `lattice − centre`, ties to the smaller axis, a zero component positive
/// (contract §2.3).
#[must_use]
pub fn up_mode(key: LodKey, centre: i32) -> UpMode {
    let cell = f64::from(key.cell_size());
    let min = key.origin_voxel().as_dvec3() - DVec3::splat(cell + f64::from(centre));
    let max = min + DVec3::splat(f64::from(key.chunk_extent()) + 2.0 * cell);
    let mut owner: Option<Face> = None;
    for corner in 0..8 {
        let point = DVec3::new(
            if corner & 1 == 0 { min.x } else { max.x },
            if corner & 2 == 0 { min.y } else { max.y },
            if corner & 4 == 0 { min.z } else { max.z },
        );
        let face = Face::from_dominant_axis(point);
        match owner {
            None => owner = Some(face),
            Some(first) if first != face => return UpMode::PerCell,
            Some(_) => {}
        }
    }
    owner.map_or(UpMode::PerCell, UpMode::Face)
}

/// cp-stream's content tables of `registry` (contract §4.4) with its persistent state keys and
/// content hash (the disk-cache key of §5.6).
#[must_use]
pub fn stream_tables(registry: &Registry) -> StreamTables {
    let tables = registry.tables();
    let state_keys: Vec<Box<str>> = (0..registry.state_count())
        .map(|index| {
            // State ids are below `BlockStateId::UNCHANGED`, so they fit a u32.
            Box::from(registry.state_key(BlockStateId(index as u32)))
        })
        .collect();
    StreamTables {
        flags: tables.flags.clone(),
        render: tables.render.clone(),
        cull_group: tables.cull_group.clone(),
        state_keys: state_keys.into(),
        content_hash: registry.content_hash(),
    }
}

/// The default directory of the disk mesh cache (STREAMING.md §7.9): `CP_CACHE_DIR`, else
/// `%LOCALAPPDATA%\Cubeplanet\cache\meshes` on Windows and `$XDG_CACHE_HOME/cubeplanet/meshes`
/// (or `~/.cache/cubeplanet/meshes`) elsewhere; never inside the repository. `None` when none of
/// these variables is set.
#[must_use]
pub fn default_cache_dir() -> Option<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    if let Some(dir) = var(CACHE_DIR_ENV) {
        return Some(dir);
    }
    if cfg!(windows) {
        var("LOCALAPPDATA").map(|dir| dir.join("Cubeplanet").join("cache").join("meshes"))
    } else {
        var("XDG_CACHE_HOME")
            .map(|dir| dir.join("cubeplanet").join("meshes"))
            .or_else(|| var("HOME").map(|dir| dir.join(".cache").join("cubeplanet").join("meshes")))
    }
}

/// Why the scene refused: the pool, the item table, or anything else.
fn refusal_reason(error: &VoxelError) -> RefusalReason {
    match error {
        VoxelError::PoolFull { .. } => RefusalReason::PoolFull,
        VoxelError::TooManyDrawItems { .. } => RefusalReason::ItemsFull,
        other => RefusalReason::Other(other.to_string()),
    }
}

/// The sink's handle of a scene chunk: the slot's generation in the high and its index in the
/// low 32 bits, unique while the chunk lives (cp-render never reuses an id).
fn sink_chunk(id: ChunkId) -> SinkChunk {
    SinkChunk(u64::from(id.generation()) << 32 | u64::from(id.index()))
}

/// What a [`SceneSink`] keeps between frames: the scene chunk of every held sink chunk, the
/// lattice centres of the grids (for the up modes) and counters.
#[derive(Debug, Default)]
pub struct SinkState {
    /// The chunk of each scene slot (`ChunkId::index`) that the streamer holds.
    slots: Vec<Option<ChunkId>>,
    /// Lattice centre per grid; grids without one draw in [`UpMode::Legacy`].
    centres: Vec<(GridId, i32)>,
    /// Chunks held now.
    held: u32,
    /// Refusals handed back since the start.
    refusals: u64,
}

impl SinkState {
    /// A state without chunks and grids.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Gives `grid` the lattice centre `centre` (a body's `grid_offset`): its chunks get the up
    /// modes of [`up_mode`].
    pub fn register_grid(&mut self, grid: GridId, centre: i32) {
        self.centres.retain(|(known, _)| *known != grid);
        self.centres.push((grid, centre));
    }

    /// Registers the bodies of a scene before their first build. Workers put the mapped
    /// object into each prepared mesh; inserts, replacements and groups retain it in the sink.
    pub fn register_objects(
        &mut self,
        backend: &PreparedBackend,
        grids: impl IntoIterator<Item = (GridId, ObjectId, i32)>,
    ) {
        for (grid, object, centre) in grids {
            self.register_grid(grid, centre);
            backend.register(grid, object);
        }
    }

    /// Chunks the streamer holds in the scene now.
    #[must_use]
    pub fn held(&self) -> u32 {
        self.held
    }

    /// Inserts, replaces and groups the scene refused so far.
    #[must_use]
    pub fn refusals(&self) -> u64 {
        self.refusals
    }

    /// The scene chunk of `id`, if it is held.
    #[must_use]
    pub fn chunk(&self, id: SinkChunk) -> Option<ChunkId> {
        let index = usize::try_from(id.0 & 0xFFFF_FFFF).ok()?;
        let generation = (id.0 >> 32) as u32;
        self.slots
            .get(index)
            .copied()
            .flatten()
            .filter(|chunk| chunk.generation() == generation)
    }

    /// The up mode of a chunk of `key`'s grid.
    fn up(&self, key: ChunkKey) -> UpMode {
        self.centres
            .iter()
            .find(|(grid, _)| *grid == key.grid)
            .map_or(UpMode::Legacy, |&(_, centre)| up_mode(key.lod, centre))
    }

    fn track(&mut self, id: ChunkId) -> SinkChunk {
        let index = id.index() as usize;
        if self.slots.len() <= index {
            self.slots.resize(index + 1, None);
        }
        if self.slots[index].replace(id).is_none() {
            self.held += 1;
        }
        sink_chunk(id)
    }

    fn forget(&mut self, id: SinkChunk) -> Option<ChunkId> {
        let chunk = self.chunk(id)?;
        self.slots[chunk.index() as usize] = None;
        self.held -= 1;
        Some(chunk)
    }
}

/// The renderer's scene as cp-stream's sink for one [`cp_stream::Streamer::update`].
#[derive(Debug)]
pub struct SceneSink<'a> {
    /// The scene of the renderer.
    pub scene: &'a mut VoxelScene,
    /// The map and counters that outlive the frame.
    pub state: &'a mut SinkState,
}

impl<'a> SceneSink<'a> {
    /// The sink over `scene` with `state`.
    pub fn new(scene: &'a mut VoxelScene, state: &'a mut SinkState) -> Self {
        Self { scene, state }
    }

    fn unknown(id: SinkChunk) -> RefusalReason {
        RefusalReason::Other(format!("the sink holds no chunk {id:?}"))
    }
}

impl RenderSink<PreparedChunk> for SceneSink<'_> {
    fn insert(
        &mut self,
        key: ChunkKey,
        mesh: PreparedChunk,
        display: Display,
    ) -> Result<SinkChunk, Refusal<PreparedChunk>> {
        match self.scene.insert_prepared(mesh) {
            Ok(id) => {
                // Both are stored on the pending chunk and baked into its items when its upload
                // completes; the id was just returned, so they cannot fail.
                let shown = self.scene.set_display(id, chunk_display(display));
                let up = self.scene.set_up_mode(id, self.state.up(key));
                debug_assert!(shown.is_ok() && up.is_ok());
                Ok(self.state.track(id))
            }
            Err(refused) => {
                self.state.refusals += 1;
                Err(Refusal {
                    reason: refusal_reason(&refused.error),
                    mesh: refused.chunk,
                })
            }
        }
    }

    fn replace(
        &mut self,
        id: SinkChunk,
        mesh: PreparedChunk,
    ) -> Result<(), Refusal<PreparedChunk>> {
        let Some(chunk) = self.state.chunk(id) else {
            self.state.refusals += 1;
            return Err(Refusal {
                mesh,
                reason: Self::unknown(id),
            });
        };
        self.scene.replace_prepared(chunk, mesh).map_err(|refused| {
            self.state.refusals += 1;
            Refusal {
                reason: refusal_reason(&refused.error),
                mesh: refused.chunk,
            }
        })
    }

    fn remove(&mut self, id: SinkChunk) {
        match self.state.forget(id) {
            Some(chunk) => {
                if let Err(error) = self.scene.remove_chunk(chunk) {
                    log::warn!("stream sink: cannot remove {id:?}: {error}");
                }
            }
            None => log::warn!("stream sink: remove of {id:?}, which it does not hold"),
        }
    }

    fn set_display(&mut self, id: SinkChunk, display: Display) {
        match self.state.chunk(id) {
            Some(chunk) => {
                if let Err(error) = self.scene.set_display(chunk, chunk_display(display)) {
                    log::warn!("stream sink: cannot show {id:?}: {error}");
                }
            }
            None => log::warn!("stream sink: display of {id:?}, which it does not hold"),
        }
    }

    fn apply_group(
        &mut self,
        group: SinkGroup<PreparedChunk>,
    ) -> Result<Vec<SinkChunk>, RefusedGroup<PreparedChunk>> {
        // Every handle must be held, or the group comes back unchanged.
        let unknown = group
            .replaces
            .iter()
            .map(|(id, _)| *id)
            .chain(group.removes.iter().copied())
            .chain(group.displays.iter().map(|(id, _)| *id))
            .find(|&id| self.state.chunk(id).is_none());
        if let Some(id) = unknown {
            self.state.refusals += 1;
            return Err(RefusedGroup {
                reason: Self::unknown(id),
                group,
            });
        }
        let held = |id: SinkChunk| self.state.chunk(id).expect("checked above");
        let SinkGroup {
            inserts,
            replaces,
            removes,
            displays,
        } = group;
        let mut placed = Vec::with_capacity(inserts.len());
        let mut upload = UploadGroup {
            inserts: Vec::with_capacity(inserts.len()),
            replaces: Vec::with_capacity(replaces.len()),
            removes: removes.iter().map(|&id| held(id)).collect(),
            displays: displays
                .iter()
                .map(|&(id, display)| (held(id), chunk_display(display)))
                .collect(),
        };
        for (key, mesh, display) in inserts {
            upload.inserts.push(GroupInsert {
                chunk: mesh,
                display: chunk_display(display),
                up: self.state.up(key),
            });
            placed.push((key, display));
        }
        let mut replaced = Vec::with_capacity(replaces.len());
        for (id, mesh) in replaces {
            upload.replaces.push((held(id), mesh));
            replaced.push(id);
        }
        match self.scene.apply_group(upload) {
            Ok(ids) => {
                for &id in &removes {
                    self.state.forget(id);
                }
                Ok(ids.into_iter().map(|id| self.state.track(id)).collect())
            }
            Err(refused) => {
                self.state.refusals += 1;
                let reason = refusal_reason(&refused.error);
                let back = *refused.group;
                let inserts = back
                    .inserts
                    .into_iter()
                    .zip(placed)
                    .map(|(insert, (key, display))| (key, insert.chunk, display))
                    .collect();
                let replaces = replaced
                    .into_iter()
                    .zip(back.replaces)
                    .map(|(id, (_, mesh))| (id, mesh))
                    .collect();
                Err(RefusedGroup {
                    group: SinkGroup {
                        inserts,
                        replaces,
                        removes,
                        displays,
                    },
                    reason,
                })
            }
        }
    }

    /// True once the chunk's latest mesh is in the pool: after a `replace` the old mesh stays
    /// drawn until the new one is uploaded, and until then the chunk does not count as
    /// resident (cp-stream reveals a family only when its members' current meshes are drawn).
    fn is_resident(&self, id: SinkChunk) -> bool {
        self.state.chunk(id).is_some_and(|chunk| {
            self.scene.is_resident(chunk).unwrap_or(false)
                && !self.scene.has_pending_upload(chunk).unwrap_or(true)
        })
    }

    fn capacity(&self) -> SinkCapacity {
        let stats = self.scene.stats();
        let limit = self.scene.limits().max_draw_items;
        SinkCapacity {
            pool_free_quads: stats.pool_free_quads,
            pool_largest_free_quads: stats.pool_largest_free_quads,
            items_free: limit.saturating_sub(stats.draw_items.saturating_add(stats.pending_items)),
            pending_bytes: stats.pending_bytes,
        }
    }
}

/// cp-stream's LOD-bias governor (STREAMING.md §3.7) fed once per newly timed frame: the GPU
/// time of the latest frame whose timestamps arrived ([`FrameTimings::gpu_total_ms`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiasGovernor {
    governor: Governor,
    last_frame: Option<u64>,
}

impl Default for BiasGovernor {
    fn default() -> Self {
        Self::new(GOVERNOR_TARGET_MS)
    }
}

impl BiasGovernor {
    /// A governor for the frame-time target `target_ms` (ms), at bias 1.0.
    #[must_use]
    pub fn new(target_ms: f64) -> Self {
        Self {
            governor: Governor::new(target_ms),
            last_frame: None,
        }
    }

    /// Takes the renderer's latest timings (`VoxelRenderer::latest_timings`) and returns the
    /// bias for the Primary view; a frame is observed once, however often it is offered.
    pub fn observe(&mut self, latest: Option<&FrameTimings>) -> f64 {
        self.observe_frame(latest.map(|timings| (timings.frame, timings.gpu_total_ms())))
    }

    /// [`Self::observe`] for the GPU time `gpu_ms` (ms) of the timed frame `frame`.
    pub fn observe_frame(&mut self, timed: Option<(u64, f64)>) -> f64 {
        match timed {
            Some((frame, gpu_ms)) if self.last_frame != Some(frame) => {
                self.last_frame = Some(frame);
                self.governor.observe(gpu_ms)
            }
            _ => self.governor.bias(),
        }
    }

    /// The current bias, `[1.0, 1.5]`.
    #[must_use]
    pub fn bias(&self) -> f64 {
        self.governor.bias()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content_check::{Pack, source_systems};
    use cp_core::block::{BlockFlags, BlockRender, RenderClass};
    use cp_core::face::Orientation;
    use cp_core::ids::{BodyId, MaterialId};
    use cp_core::math::IVec3;
    use cp_mesh::{FACE_STORAGE_ORDER, MeshInput, MeshTables, Mesher, PADDED_VOLUME, padded_index};
    use cp_stream::ramp_level;

    #[test]
    fn wall_bits_map_onto_wall_masks_face_by_face() {
        for face in Face::ALL {
            let mask = wall_mask(WallBits::of(face));
            assert!(mask.contains(face), "{face:?}");
            for other in Face::ALL.into_iter().filter(|&other| other != face) {
                assert!(!mask.contains(other), "{face:?} must not draw {other:?}");
            }
            assert_eq!(mask, WallMask::NONE.with(face));
        }
        for bits in 0..64_u8 {
            let mask = wall_mask(WallBits(bits));
            for face in FACE_STORAGE_ORDER {
                assert_eq!(mask.contains(face), WallBits(bits).contains(face));
            }
        }
        assert_eq!(wall_mask(WallBits::ALL), WallMask::ALL);
        assert_eq!(wall_mask(WallBits::NONE), WallMask::NONE);
    }

    /// Ramp parameters that cover the corners of the formula: start levels beyond 16, duration 0
    /// and 1, the clock before the start and wrapping around.
    fn ramp_cases() -> Vec<(u8, u32, u16)> {
        let mut cases = Vec::new();
        for start_level in 0..=18 {
            for start_ms in [0, 7, 1000, u32::MAX - 3, (1 << 31) - 2] {
                for duration_ms in [0, 1, 15, 16, 17, 66, 250, 4000, u16::MAX] {
                    cases.push((start_level, start_ms, duration_ms));
                }
            }
        }
        cases
    }

    fn clocks(start_ms: u32) -> impl Iterator<Item = u32> {
        (0..300_u32)
            .map(move |t| start_ms.wrapping_add(t))
            .chain(
                [0, 1, 250, 251, 65_536, 1 << 31, (1 << 31) + 5, u32::MAX]
                    .map(move |t: u32| start_ms.wrapping_add(t)),
            )
            .chain([1, 2, 1000].map(move |t: u32| start_ms.wrapping_sub(t)))
    }

    #[test]
    fn the_ramp_formula_of_cp_stream_equals_fade_level_at() {
        let mut compared = 0_u64;
        for (start_level, start_ms, duration_ms) in ramp_cases() {
            for (ramp, render) in [
                (FadeRamp::Up, cp_render::voxel::FadeRamp::Up),
                (FadeRamp::Down, cp_render::voxel::FadeRamp::Down),
            ] {
                let fade = Fade::ramp(
                    cp_render::voxel::FadeRole::Child,
                    render,
                    start_level,
                    start_ms,
                    duration_ms,
                );
                for clock in clocks(start_ms) {
                    assert_eq!(
                        ramp_level(ramp, start_level, start_ms, duration_ms, clock),
                        fade.level_at(clock),
                        "{ramp:?} from {start_level} at {start_ms} over {duration_ms} ms, clock \
                         {clock}"
                    );
                    compared += 1;
                }
            }
        }
        assert!(compared > 500_000, "{compared}");
    }

    #[test]
    fn fade_commands_map_onto_fades_that_keep_the_same_thresholds() {
        let mut commands = vec![FadeCmd::Full, FadeCmd::Hidden];
        for (start_level, start_ms, duration_ms) in ramp_cases() {
            for role in [FadeRole::Child, FadeRole::Parent] {
                for ramp in [FadeRamp::Up, FadeRamp::Down] {
                    commands.push(FadeCmd::Ramp {
                        role,
                        ramp,
                        start_level,
                        start_ms,
                        duration_ms,
                    });
                }
            }
        }
        assert_eq!(fade(FadeCmd::Full), Fade::FULL);
        assert_eq!(fade(FadeCmd::Hidden), Fade::HIDDEN);
        for command in commands {
            let mapped = fade(command);
            let start = match command {
                FadeCmd::Ramp { start_ms, .. } => start_ms,
                FadeCmd::Full | FadeCmd::Hidden => 0,
            };
            if let FadeCmd::Ramp {
                role,
                ramp,
                start_ms,
                duration_ms,
                ..
            } = command
            {
                assert_eq!(mapped.start_ms(), start_ms);
                assert_eq!(mapped.duration_ms(), duration_ms);
                assert_eq!(
                    mapped.role() == cp_render::voxel::FadeRole::Parent,
                    role == FadeRole::Parent
                );
                assert_eq!(
                    mapped.ramp_dir() == Some(cp_render::voxel::FadeRamp::Down),
                    ramp == FadeRamp::Down
                );
            }
            for clock in clocks(start).step_by(7) {
                assert_eq!(
                    mapped.level_at(clock),
                    command.level_at(clock),
                    "{command:?}"
                );
                assert_eq!(
                    mapped.keeps_any(clock),
                    command.keeps_any(clock),
                    "{command:?}"
                );
                for threshold in 0..16 {
                    assert_eq!(
                        mapped.keeps(threshold, clock),
                        command.keeps(threshold, clock),
                        "{command:?} threshold {threshold} at {clock}"
                    );
                }
            }
        }
        let display = chunk_display(Display {
            walls: WallBits::of(Face::NegY),
            fade: FadeCmd::Hidden,
            debug: 77,
        });
        assert_eq!(display.walls, WallMask::NONE.with(Face::NegY));
        assert_eq!(display.fade, Fade::HIDDEN);
        assert_eq!(display.debug, 77);
    }

    /// Air, stone (opaque), leaves (cutout, cull group 1) and water (fluid, cull group 2).
    fn layered_tables() -> ([BlockFlags; 4], [BlockRender; 4], [u16; 4]) {
        let face = |material| [MaterialId(material); 6];
        (
            [
                BlockFlags::empty(),
                BlockFlags::SOLID | BlockFlags::OPAQUE,
                BlockFlags::SOLID | BlockFlags::CUTOUT,
                BlockFlags::FLUID,
            ],
            [
                BlockRender::NONE,
                BlockRender::oriented(RenderClass::Cube, face(1), Orientation::IDENTITY),
                BlockRender::oriented(RenderClass::Cutout, face(2), Orientation::IDENTITY),
                BlockRender::oriented(RenderClass::Fluid, face(3), Orientation::IDENTITY),
            ],
            [0, 0, 1, 2],
        )
    }

    /// A level-0 chunk with a layer of stone, a layer of water and a layer of leaves that reach
    /// into the halo on every side, so that every layer has wall quads.
    fn layered_mesh() -> ChunkMesh {
        let (flags, render, cull_group) = layered_tables();
        let mut cells = vec![BlockStateId::AIR; PADDED_VOLUME];
        for z in -1..=32 {
            for x in -1..=32 {
                for y in -1..=32 {
                    let state = match y {
                        -1..=3 => 1,
                        4..=6 => 3,
                        10..=12 => 2,
                        _ => 0,
                    };
                    cells[padded_index(x, y, z)] = BlockStateId(state);
                }
            }
        }
        let input = MeshInput {
            cells: &cells,
            authored: None,
            level: 0,
            tables: MeshTables {
                flags: &flags,
                render: &render,
                cull_group: &cull_group,
            },
        };
        Mesher::new()
            .mesh(&input)
            .expect("the layered chunk meshes")
    }

    #[test]
    fn streamed_uploads_keep_regular_ranges_and_opaque_and_fluid_walls_only() {
        let mesh = layered_mesh();
        for layer in Layer::ALL {
            assert!(mesh.layer(layer).wall_len() > 0, "{layer:?} has walls");
            assert!(mesh.layer(layer).regular_len() > 0, "{layer:?} has faces");
        }
        let (quads, layers) = upload_ranges(&mesh);
        let expected = mesh.regular_len()
            + mesh.layer(Layer::Opaque).wall_len()
            + mesh.layer(Layer::Fluid).wall_len();
        assert_eq!(quads.len(), expected);
        assert_eq!(layers[Layer::Cutout.index()].walls, [0; 6]);
        for layer in Layer::ALL {
            let counts = layers[layer.index()];
            let ranges = mesh.layer(layer);
            for (slot, &count) in counts.slots().iter().enumerate() {
                let kept = layer != Layer::Cutout || slot < WALL_RANGE_OFFSET;
                let want = if kept { ranges.slot(slot).len() } else { 0 };
                assert_eq!(count as usize, want, "{layer:?} slot {slot}");
            }
        }
        // The quads come in the order of the counts, each on its range's face.
        let mut next = 0;
        for counts in layers {
            for (slot, &count) in counts.slots().iter().enumerate() {
                for quad in &quads[next..next + count as usize] {
                    assert_eq!(quad.face(), FACE_STORAGE_ORDER[slot % 6]);
                }
                next += count as usize;
            }
        }
        // cp-render accepts the layout on any thread.
        let backend = PreparedBackend::new();
        let grid = GridId::Body(BodyId(1));
        let key = ChunkKey::new(grid, LodKey::new(0, IVec3::new(3, -2, 5)));
        let error = backend
            .prepare(key, &mesh)
            .expect_err("no object is registered for the grid");
        assert!(error.contains("no render object"), "{error}");
    }

    #[test]
    fn prepared_ranges_match_on_two_hundred_keys_across_grids() {
        use crate::{
            scene::generators::cube_source_with,
            shot::SHOT_FORMAT,
            stage::{Engine, make_renderer, renderer_config},
        };
        use cp_render::{
            gpu::{GpuContext, GpuError, GpuOptions},
            voxel::{GridPose, ObjectDesc},
        };
        use cp_voxel::{VoxelWorld, WorldConfig};

        let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
            Ok(gpu) => gpu,
            Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
                log::warn!("multi-grid test skipped: {error}");
                return;
            }
            Err(e) => panic!("{e}"),
        };
        let engine = Engine::load(Pack::Frozen).unwrap();
        let mut renderer =
            make_renderer(&gpu, &engine.assets, &renderer_config(&gpu, SHOT_FORMAT)).unwrap();
        let path = source_systems(Pack::Frozen);
        let system = cp_universe::load_systems(&path).unwrap().remove(0);
        let heimat = system.body(system.find("cubeplanet:heimat").unwrap());
        let cube = heimat.cube().unwrap();
        let source = cube_source_with(
            heimat,
            engine.assets.registry(),
            &engine.assets.tables().flags,
            None,
            true,
        )
        .unwrap();
        let world = VoxelWorld::new(
            source.base(),
            engine.assets.voxel_tables(),
            WorldConfig::for_root_level(cube.root_level()),
        );
        let snapshot = world.snapshot();
        let desc = ObjectDesc {
            bounds: cp_stream::RootSet::body(cube.root_level()).aabb_voxels(),
            pose: GridPose::IDENTITY,
        };
        let objects = [0, 1].map(|_| renderer.scene_mut().add_object(desc).unwrap());
        let grids = [GridId::Body(BodyId(1)), GridId::Body(BodyId(2))];
        let backend = PreparedBackend::new();
        let mut sink = SinkState::new();
        sink.register_objects(
            &backend,
            (0..2).map(|i| (grids[i], objects[i], cube.grid_offset)),
        );
        let mut keys = std::collections::HashSet::new();
        let mut nonempty = 0;
        let mut mesher = Mesher::new();
        for i in 0..200 {
            let a = (i / 2 % 10 - 5) * 512;
            let b = (i / 20 - 5) * 512;
            let z =
                cube.half_edge() + source.surface_height(Face::PosZ, f64::from(a), f64::from(b));
            let cell = IVec3::new(a, b, z.floor() as i32) + IVec3::splat(cube.grid_offset);
            let lod = LodKey::containing((i / 2 % 4) as u8, cell);
            let body = (i % 2) as usize;
            let key = ChunkKey::new(grids[body], lod);
            assert!(keys.insert(key));
            let padded = snapshot.sample_padded(lod);
            let mesh = mesher
                .mesh(&MeshInput {
                    cells: padded.cells(),
                    authored: padded.authored(),
                    level: lod.level,
                    tables: engine.assets.mesh_tables(),
                })
                .unwrap();
            let mut quads = Vec::new();
            let mut layers = [LayerCounts::EMPTY; 3];
            for layer in Layer::ALL {
                let mut slots = [0; RANGES_PER_LAYER];
                for (slot, count) in slots.iter_mut().enumerate() {
                    if layer != Layer::Cutout || slot < WALL_RANGE_OFFSET {
                        let range = mesh.layer(layer).slot(slot);
                        *count = range.len() as u32;
                        quads.extend_from_slice(&mesh.quads[range]);
                    }
                }
                layers[layer.index()] = LayerCounts::from_slots(slots);
            }
            nonempty += usize::from(!quads.is_empty());
            let reference = PreparedChunk::from_vec(
                quads,
                layers,
                lod.origin_voxel(),
                lod.level,
                objects[body],
            )
            .unwrap();
            let prepared = backend.prepare(key, &mesh).unwrap();
            assert_eq!(prepared, reference, "{key:?}");
            assert_eq!(sink.up(key), up_mode(lod, cube.grid_offset));
            let display = Display {
                walls: WallBits::NONE,
                fade: FadeCmd::Full,
                debug: 0,
            };
            let mut scene = SceneSink::new(renderer.scene_mut(), &mut sink);
            let id = scene.insert(key, prepared, display).unwrap();
            scene.remove(id);
        }
        assert!(nonempty > 100, "{nonempty} nonempty surface samples");
        assert_eq!((sink.held(), sink.refusals()), (0, 0));
    }

    /// Needs a GPU adapter: a chunk whose mesh is replaced counts as resident again only once
    /// its new mesh is uploaded, although the old one stays drawn meanwhile (cp-stream reveals
    /// a family only when its members' current meshes are drawn, `RenderSink::is_resident`).
    #[test]
    fn a_replaced_chunk_is_resident_only_once_its_new_mesh_is_uploaded() {
        use cp_core::math::DQuat;
        use cp_render::gpu::{GpuContext, GpuError, GpuOptions};
        use cp_render::voxel::{GridPose, ObjectDesc};

        use crate::shot::SHOT_FORMAT;
        use crate::stage::{Engine, make_renderer, renderer_config};

        let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
            Ok(gpu) => gpu,
            Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
                log::warn!("the replaced-chunk residency test is skipped: {error}");
                return;
            }
            Err(error) => panic!("GPU context creation failed: {error}"),
        };
        let engine = Engine::load(Pack::Frozen).expect("the engine starts");
        let config = renderer_config(&gpu, SHOT_FORMAT);
        let mut renderer = make_renderer(&gpu, &engine.assets, &config).expect("a renderer");
        let lod = LodKey::new(0, IVec3::new(3, -2, 5));
        let object = renderer
            .scene_mut()
            .add_object(ObjectDesc {
                bounds: lod.aabb_voxels(),
                pose: GridPose {
                    rotation: DQuat::IDENTITY,
                    translation: DVec3::ZERO,
                },
            })
            .expect("an object");
        let grid = GridId::Body(BodyId(1));
        let backend = PreparedBackend::new();
        backend.register(grid, object);
        let key = ChunkKey::new(grid, lod);
        let mesh = backend
            .prepare(key, &layered_mesh())
            .expect("a prepared mesh");
        let display = Display {
            walls: WallBits::NONE,
            fade: FadeCmd::Full,
            debug: 0,
        };
        let mut state = SinkState::new();
        let id = {
            let mut sink = SceneSink::new(renderer.scene_mut(), &mut state);
            let id = sink.insert(key, mesh.clone(), display).expect("inserted");
            assert!(!sink.is_resident(id), "a new chunk waits for its upload");
            id
        };
        renderer.scene_mut().flush_all_uploads(&gpu);
        {
            let mut sink = SceneSink::new(renderer.scene_mut(), &mut state);
            assert!(sink.is_resident(id), "uploaded");
            sink.replace(id, mesh).expect("replaced");
            assert!(
                sink.scene
                    .is_resident(state_chunk(&sink, id))
                    .expect("held"),
                "the old mesh stays drawn"
            );
            assert!(!sink.is_resident(id), "the new mesh waits for its upload");
        }
        renderer.scene_mut().flush_all_uploads(&gpu);
        let mut sink = SceneSink::new(renderer.scene_mut(), &mut state);
        assert!(sink.is_resident(id), "the new mesh is uploaded");
        sink.remove(id);
        assert!(!sink.is_resident(id), "removed");
        renderer
            .scene_mut()
            .remove_object(object)
            .expect("the object is empty");
    }

    /// The scene chunk of a sink handle the sink holds.
    fn state_chunk(sink: &SceneSink<'_>, id: SinkChunk) -> ChunkId {
        sink.state.chunk(id).expect("the sink holds the chunk")
    }

    #[test]
    fn up_modes_follow_the_owner_cones_of_the_lattice_centre() {
        let o = 1365;
        // Deep inside the +Z face's cone, near its surface (lattice z ≈ R + o).
        let surface = LodKey::containing(0, IVec3::new(o + 100, o - 200, o + 20_480));
        assert_eq!(up_mode(surface, o), UpMode::Face(Face::PosZ));
        let below = LodKey::containing(4, IVec3::new(o - 3000, o + 2000, o - 20_480));
        assert_eq!(up_mode(below, o), UpMode::Face(Face::NegZ));
        // On the +Z/+X edge the widened box straddles the diagonal plane.
        let edge = LodKey::containing(0, IVec3::new(o + 20_480, o, o + 20_480));
        assert_eq!(up_mode(edge, o), UpMode::PerCell);
        // A root chunk contains the cube centre.
        assert_eq!(up_mode(LodKey::new(10, IVec3::ZERO), o), UpMode::PerCell);
        // Widened by one cell: around the centre 31, the chunk (0, 0, 2) spans x and y from
        // −31 to 1 and z from 33 to 65, all +Z; widened, its corner (−32, −32, 32) ties, and
        // ties go to X.
        assert_eq!(
            up_mode(LodKey::new(0, IVec3::new(0, 0, 2)), 31),
            UpMode::PerCell
        );
        assert_eq!(
            up_mode(LodKey::new(0, IVec3::new(0, 0, 3)), 31),
            UpMode::Face(Face::PosZ)
        );
        // Every level: the owner of a chunk deep inside a cone is its face.
        for level in 0..=6 {
            for face in Face::ALL {
                let mut point = IVec3::splat(o);
                point[face.axis()] += if face.is_negative() { -20_000 } else { 20_000 };
                let key = LodKey::containing(level, point);
                assert_eq!(
                    up_mode(key, o),
                    UpMode::Face(face),
                    "{face:?} level {level}"
                );
            }
        }
    }

    #[test]
    fn stream_tables_mirror_the_registry() {
        let registry = Registry::builtin_minimal();
        let tables = stream_tables(&registry);
        assert_eq!(tables.len(), registry.state_count());
        assert_eq!(tables.state_keys.len(), registry.state_count());
        for (index, key) in tables.state_keys.iter().enumerate() {
            let id = BlockStateId(index as u32);
            assert_eq!(&**key, registry.state_key(id));
            assert_eq!(registry.state(key), Some(id));
        }
        assert_eq!(&*tables.flags, &*registry.tables().flags);
        assert_eq!(tables.content_hash, registry.content_hash());
    }

    #[test]
    fn the_governor_observes_each_timed_frame_once() {
        let mut governor = BiasGovernor::default();
        assert_eq!(governor.observe(None), 1.0);
        let first = governor.observe_frame(Some((3, 20.0)));
        assert!((first - 1.018).abs() < 1e-12, "{first}");
        // The same frame again changes nothing.
        assert_eq!(governor.observe_frame(Some((3, 20.0))), first);
        assert!(governor.observe_frame(Some((4, 20.0))) > first);
        for frame in 5..400 {
            governor.observe_frame(Some((frame, 20.0)));
        }
        assert_eq!(governor.bias(), 1.5);
        // A fast GPU lowers it again, never below 1.
        for frame in 400..2000 {
            governor.observe_frame(Some((frame, 5.0)));
        }
        assert_eq!(governor.bias(), 1.0);
        // The renderer's timings: a frame without passes took 0 ms.
        let idle = FrameTimings {
            frame: 2000,
            cpu_encode_ms: 0.1,
            passes: Vec::new(),
        };
        assert_eq!(governor.observe(Some(&idle)), 1.0);
    }

    #[test]
    fn the_default_cache_directory_is_never_relative() {
        if let Some(dir) = default_cache_dir() {
            assert!(
                dir.is_absolute() || std::env::var_os(CACHE_DIR_ENV).is_some(),
                "{dir:?}"
            );
            assert!(dir.ends_with("meshes") || std::env::var_os(CACHE_DIR_ENV).is_some());
        }
    }
}
