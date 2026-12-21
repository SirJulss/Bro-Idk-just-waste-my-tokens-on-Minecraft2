//! The CPU side of the voxel scene: objects, chunks, their draw items, the pool allocator and
//! the upload queue. Pure bookkeeping without a device, so that every rule is tested without a
//! GPU; [`VoxelScene`](super::VoxelScene) applies the results to the buffers.

use std::collections::VecDeque;
use std::ops::Range;

use cp_core::coords::{CHUNK_SIZE, MAX_LOD_LEVEL, VOXEL_LIMIT};
use cp_core::frames::RelativeTransform;
use cp_core::math::IVec3;
use cp_core::quad::PackedQuad;

use super::camera::GridPose;
use super::layout::{
    CellBounds, DRAW_CLASSES, FACE_STORAGE_ORDER, Fade, GpuDrawItem, MAX_ITEM_DRAWS,
    MAX_REGULAR_RANGE_QUADS, MAX_WALL_RANGE_QUADS, MESH_LAYERS, MeshLayer, POOL_UNIT_QUADS,
    QUAD_BYTES, RANGES_PER_LAYER, UpMode, WallMask,
};
use super::pool::{PoolRange, RangeAllocator, units_for};
use super::scene::{
    ChunkDisplay, ChunkId, ChunkUpload, Lane, LayerCounts, ObjectDesc, ObjectId, PreparedChunk,
    RefusedChunk, RefusedGroup, SceneLimits, SceneStats, UploadGroup, UploadReport, VoxelError,
};

/// Dirty item runs closer than this many clean items are written as one range: a few clean
/// items rewritten with their unchanged contents cost less than another `write_buffer` call
/// (docs/STREAMING.md §6.5).
pub(crate) const ITEM_WRITE_GAP: usize = 16;

/// One non-empty layer of an uploaded mesh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LayerMesh {
    half: bool,
    /// First quad of the layer relative to the chunk's first quad.
    offset: u32,
    counts: LayerCounts,
    /// Cells of the regular quads.
    bounds: Option<CellBounds>,
    /// Cells of the wall quads.
    wall_bounds: Option<CellBounds>,
}

/// The mesh of a chunk that the GPU holds and draws.
#[derive(Clone, Debug)]
struct ResidentMesh {
    #[cfg(feature = "ray-query")]
    rays: Option<Box<super::scene::rays::RaySource>>,
    range: Option<PoolRange>,
    layers: [Option<LayerMesh>; MESH_LAYERS],
    items: [Option<u32>; MESH_LAYERS],
}

impl ResidentMesh {
    #[cfg(feature = "ray-query")]
    fn ray_walls(&mut self, walls: WallMask) {
        if let Some(source) = &mut self.rays {
            source.set_walls(
                walls,
                self.layers
                    .map(|l| l.map_or(LayerCounts::EMPTY, |l| l.counts)),
            );
        }
    }

    /// Draw items the mesh holds: its non-empty layers.
    fn item_count(&self) -> u32 {
        self.items.iter().flatten().count() as u32
    }
}

/// A queued upload's entry in its chunk.
#[derive(Clone, Copy, Debug)]
struct PendingRef {
    serial: u64,
    range: Option<PoolRange>,
    /// Item slots reserved for the upload: what it adds to the table when it completes (its
    /// layers minus the items of the resident mesh it replaces, at least 0).
    items: u32,
    bytes: u64,
}

#[derive(Clone, Debug)]
struct Chunk {
    object: u32,
    origin: IVec3,
    level: u8,
    walls: WallMask,
    fade: Fade,
    up: UpMode,
    /// The LodLag heat byte of the debug view.
    debug: u8,
    /// Frame clock (ms) when the resident mesh completed.
    resident_since_ms: u32,
    resident: Option<ResidentMesh>,
    pending: Option<PendingRef>,
    /// The display that a pending group sets in the next flush, with every direct display
    /// change made since the group was applied written into it as well: the flush then leaves
    /// the chunk as the calls left it in their order (docs/STREAMING.md §6.5). `None` while no
    /// pending group names the chunk.
    staged: Option<ChunkDisplay>,
}

impl Chunk {
    fn new(object: u32, origin: IVec3, level: u8) -> Self {
        Self {
            object,
            origin,
            level,
            walls: WallMask::NONE,
            fade: Fade::FULL,
            up: UpMode::Legacy,
            debug: 0,
            resident_since_ms: 0,
            resident: None,
            pending: None,
            staged: None,
        }
    }

    /// Walls, fade and debug byte as they are drawn.
    fn display(&self) -> ChunkDisplay {
        ChunkDisplay {
            walls: self.walls,
            fade: self.fade,
            debug: self.debug,
        }
    }

    fn set_display(&mut self, display: ChunkDisplay) {
        self.walls = display.walls;
        self.fade = display.fade;
        self.debug = display.debug;
    }
}

#[derive(Clone, Debug, Default)]
struct ChunkSlot {
    generation: u32,
    chunk: Option<Chunk>,
}

#[derive(Debug)]
struct PendingUpload {
    chunk: ChunkId,
    serial: u64,
    range: Option<PoolRange>,
    quads: Vec<PackedQuad>,
    layers: [Option<LayerMesh>; MESH_LAYERS],
}

/// A group of [`VoxelScene::apply_group`](super::VoxelScene::apply_group) waiting for the next
/// flush, which completes it whole.
#[derive(Debug)]
struct PendingGroup {
    uploads: Vec<PendingUpload>,
    removes: Vec<ChunkId>,
    /// The chunks whose display the group changes, in the group's order; the displays wait on
    /// the chunks (`Chunk::staged`), where later direct changes amend them.
    displays: Vec<ChunkId>,
}

/// A grid of the scene.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ObjectEntry {
    land_radius: u32,
    land_levels: u32,
    pub(crate) desc: ObjectDesc,
    /// The pose of the last rendered frame.
    pub(crate) prev_pose: GridPose,
    /// The lattice centre `o` (level-0 voxels, every axis); 0 by default.
    pub(crate) lattice_centre: i32,
    pub(crate) flags: u32,
    /// Bounds of items that move to the cutout class while this object fades.
    opaque_draw_bound: u64,
    chunks: u32,
}

impl ObjectEntry {
    fn joint_radius(&self, level: u8) -> u32 {
        // The datum is integral, so L0 already lies on it. Keep ordinary face culling.
        if level == 0 || self.land_levels & (1 << level) == 0 {
            0
        } else {
            self.land_radius
        }
    }
}

/// Quads to copy into the pool: `quads` from pool index `first_quad`.
#[derive(Debug)]
pub(crate) struct QuadWrite {
    #[cfg(feature = "ray-query")]
    chunk: ChunkId,
    #[cfg(feature = "ray-query")]
    serial: u64,
    pub(crate) first_quad: u32,
    pub(crate) quads: Vec<PackedQuad>,
}

/// The layout of a checked mesh: place, counts and cell bounds of each non-empty layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PreparedMesh {
    layers: [Option<LayerMesh>; MESH_LAYERS],
    /// Non-empty layers: the draw items the mesh needs.
    layer_count: u32,
}

/// Checks a chunk mesh against every rule that does not depend on a scene (level, origin,
/// range counts, quad words and faces) and lays out its layers. Runs on any thread.
pub(crate) fn prepare_mesh(
    quads: &[PackedQuad],
    layers: &[LayerCounts; MESH_LAYERS],
    origin: IVec3,
    level: u8,
) -> Result<PreparedMesh, VoxelError> {
    if level > MAX_LOD_LEVEL {
        return Err(VoxelError::InvalidLevel { level });
    }
    let extent = CHUNK_SIZE << level;
    let origin = origin.to_array();
    if origin.iter().any(|&v| v.rem_euclid(extent) != 0) {
        return Err(VoxelError::MisalignedOrigin { origin, level });
    }
    let limit = i64::from(VOXEL_LIMIT);
    if origin
        .iter()
        .any(|&v| i64::from(v) < -limit || i64::from(v) + i64::from(extent) > limit)
    {
        return Err(VoxelError::OriginOutOfRange { origin, level });
    }
    let mut counted = 0_u64;
    let mut layer_count = 0;
    for (layer, counts) in layers.iter().enumerate() {
        for (slot, &count) in counts.slots().iter().enumerate() {
            let limit = if slot < 6 {
                MAX_REGULAR_RANGE_QUADS
            } else {
                MAX_WALL_RANGE_QUADS
            };
            if count > limit {
                return Err(VoxelError::RangeTooLarge {
                    // Below 3 and 12.
                    layer: layer as u8,
                    slot: slot as u8,
                    count,
                    limit,
                });
            }
            counted += u64::from(count);
        }
        if counts.total() > 0 {
            layer_count += 1;
        }
    }
    if counted != quads.len() as u64 {
        return Err(VoxelError::QuadCountMismatch {
            counted,
            given: quads.len() as u64,
        });
    }
    let mut laid_out = [None; MESH_LAYERS];
    let mut index = 0_usize;
    for (layer, counts) in layers.iter().enumerate() {
        let offset = index as u32;
        let mut bounds = [None::<CellBounds>; 2];
        let mut half = false;
        for (slot, &count) in counts.slots().iter().enumerate() {
            let expected = FACE_STORAGE_ORDER[slot % 6];
            for &quad in &quads[index..index + count as usize] {
                // The counts are checked, so every index fits u32.
                let at = index as u32;
                quad.validate_at_level(level)
                    .map_err(|error| VoxelError::InvalidQuad { index: at, error })?;
                half |= quad.is_half();
                if quad.face() != expected {
                    return Err(VoxelError::QuadOnWrongFace {
                        index: at,
                        face: quad.face(),
                        expected,
                    });
                }
                let cells = CellBounds::of_quad(quad);
                let group = &mut bounds[usize::from(slot >= 6)];
                *group = Some(group.map_or(cells, |b| b.union(cells)));
                index += 1;
            }
        }
        if counts.total() > 0 {
            laid_out[layer] = Some(LayerMesh {
                half,
                offset,
                counts: *counts,
                bounds: bounds[0],
                wall_bounds: bounds[1],
            });
        }
    }
    Ok(PreparedMesh {
        layers: laid_out,
        layer_count,
    })
}

impl PreparedMesh {
    /// Draw items the mesh needs: its non-empty layers.
    pub(crate) fn layer_count(&self) -> u32 {
        self.layer_count
    }
}

/// The bookkeeping of a voxel scene.
#[derive(Debug)]
pub(crate) struct SceneState {
    pub(super) fringe: Option<super::fringe::Sources>,
    limits: SceneLimits,
    allocator: RangeAllocator,
    objects: Vec<Option<ObjectEntry>>,
    live_objects: u32,
    chunks: Vec<ChunkSlot>,
    free_chunks: Vec<u32>,
    live_chunks: u32,
    resident_chunks: u32,
    items: Vec<GpuDrawItem>,
    /// Per item: chunk slot and layer.
    owners: Vec<(u32, u8)>,
    /// Items changed since the last [`Self::take_dirty_items`], one bit per item index.
    dirty: Vec<u64>,
    /// Per draw class, the sum of [`item_draw_bound`] over its items: the most draws the class
    /// can have in any frame.
    draw_bounds: [u64; DRAW_CLASSES as usize],
    /// Single uploads of the streaming lane, oldest first.
    pending: VecDeque<PendingUpload>,
    /// Single uploads of the interactive lane, oldest first; served before the streaming lane.
    interactive: VecDeque<PendingUpload>,
    /// Groups, oldest first; the next flush completes every one of them.
    groups: VecDeque<PendingGroup>,
    pending_chunks: u32,
    pending_bytes: u64,
    /// Item slots reserved by queued uploads. `items.len() + pending_items` never exceeds
    /// `max_draw_items`, so every queued upload finds its slots when it completes.
    pending_items: u32,
    next_serial: u64,
    /// The frame clock (ms) that completed uploads record as their resident-since time.
    clock_ms: u32,
}

/// The most draws `item` can produce from any camera position: runs of visible slots are
/// separated by non-empty invisible ones, so `n` non-empty slots give at most `⌈n / 2⌉` runs.
pub(crate) fn item_draw_bound(item: &GpuDrawItem) -> u32 {
    let nonempty = (0..RANGES_PER_LAYER)
        .filter(|&slot| item.slot_count(slot) > 0)
        .count() as u32;
    nonempty.div_ceil(2).min(MAX_ITEM_DRAWS)
}

impl SceneState {
    /// An empty scene; `limits` must have been checked (pool size a multiple of the unit).
    pub(crate) fn new(limits: SceneLimits) -> Self {
        let units =
            u32::try_from(limits.pool_quads / u64::from(POOL_UNIT_QUADS)).unwrap_or(u32::MAX);
        Self {
            fringe: None,
            limits,
            allocator: RangeAllocator::new(units),
            objects: Vec::new(),
            live_objects: 0,
            chunks: Vec::new(),
            free_chunks: Vec::new(),
            live_chunks: 0,
            resident_chunks: 0,
            items: Vec::new(),
            owners: Vec::new(),
            dirty: vec![0; (limits.max_draw_items as usize).div_ceil(64)],
            draw_bounds: [0; DRAW_CLASSES as usize],
            pending: VecDeque::new(),
            interactive: VecDeque::new(),
            groups: VecDeque::new(),
            pending_chunks: 0,
            pending_bytes: 0,
            pending_items: 0,
            next_serial: 0,
            clock_ms: 0,
        }
    }

    pub(crate) fn limits(&self) -> &SceneLimits {
        &self.limits
    }

    /// Sets the frame clock (ms) that uploads completing from now on record.
    pub(crate) fn set_clock_ms(&mut self, clock_ms: u32) {
        self.clock_ms = clock_ms;
    }

    /// Per draw class, the most draws the current items can produce: the `max_count` of the
    /// count draws of path A, which costs GPU time per slot on some drivers.
    pub(crate) fn draw_bounds(&self) -> [u64; DRAW_CLASSES as usize] {
        self.draw_bounds
    }

    fn count_item(&mut self, item: &GpuDrawItem, add: bool) {
        let draws = u64::from(item_draw_bound(item));
        let mut class = item.draw_class();
        if class == 0 {
            let object = self.objects[item.object as usize]
                .as_mut()
                .expect("resident grid");
            if add {
                object.opaque_draw_bound += draws;
            } else {
                object.opaque_draw_bound -= draws;
            }
            class = u32::from(super::layout::object_fade_level(object.flags) < 16);
        }
        let bound = &mut self.draw_bounds[class as usize];
        if add {
            *bound += draws;
        } else {
            *bound -= draws;
        }
    }

    // --- objects -------------------------------------------------------------------------

    pub(crate) fn add_object(&mut self, desc: ObjectDesc) -> Result<ObjectId, VoxelError> {
        let limit = i64::from(VOXEL_LIMIT);
        let (min, max) = (desc.bounds.min, desc.bounds.max);
        let inside = |v: i32| (-limit..=limit).contains(&i64::from(v));
        if desc.bounds.is_empty() || !min.to_array().into_iter().chain(max.to_array()).all(inside) {
            return Err(VoxelError::InvalidBounds {
                min: min.to_array(),
                max: max.to_array(),
            });
        }
        let slot = match self.objects.iter().position(Option::is_none) {
            Some(slot) => slot,
            None if self.objects.len() < self.limits.max_objects as usize => {
                self.objects.push(None);
                self.objects.len() - 1
            }
            None => {
                return Err(VoxelError::TooManyObjects {
                    limit: self.limits.max_objects,
                });
            }
        };
        self.objects[slot] = Some(ObjectEntry {
            land_radius: 0,
            land_levels: 0,
            desc,
            prev_pose: desc.pose,
            lattice_centre: 0,
            flags: 0,
            opaque_draw_bound: 0,
            chunks: 0,
        });
        self.live_objects += 1;
        // Below max_objects, which is a u32.
        Ok(ObjectId(slot as u32))
    }

    pub(super) fn object_mut(&mut self, id: ObjectId) -> Result<&mut ObjectEntry, VoxelError> {
        self.objects
            .get_mut(id.0 as usize)
            .and_then(Option::as_mut)
            .ok_or(VoxelError::UnknownObject { object: id.0 })
    }

    pub(crate) fn object(&self, id: ObjectId) -> Result<&ObjectEntry, VoxelError> {
        self.objects
            .get(id.0 as usize)
            .and_then(Option::as_ref)
            .ok_or(VoxelError::UnknownObject { object: id.0 })
    }

    pub(crate) fn set_object_pose(
        &mut self,
        id: ObjectId,
        pose: GridPose,
    ) -> Result<(), VoxelError> {
        self.object_mut(id)?.desc.pose = pose;
        Ok(())
    }

    pub(crate) fn set_object_light(&mut self, id: ObjectId, slot: u8) -> Result<(), VoxelError> {
        let object = self.object_mut(id)?;
        if slot > 15 {
            return Err(VoxelError::InvalidObjectField {
                field: "light slot",
                value: slot,
            });
        }
        object.flags = (object.flags & !15) | u32::from(slot);
        Ok(())
    }

    pub(crate) fn set_object_fade(&mut self, id: ObjectId, level: u8) -> Result<(), VoxelError> {
        let object = self.object_mut(id)?;
        if level > 16 {
            return Err(VoxelError::InvalidObjectField {
                field: "fade level",
                value: level,
            });
        }
        let old_class = usize::from(super::layout::object_fade_level(object.flags) < 16);
        let new_class = usize::from(level < 16);
        object.flags = (object.flags & !(31 << 8)) | (u32::from(16 - level) << 8);
        if old_class != new_class {
            let bound = object.opaque_draw_bound;
            self.draw_bounds[old_class] -= bound;
            self.draw_bounds[new_class] += bound;
        }
        Ok(())
    }

    pub(crate) fn set_object_lattice_centre(
        &mut self,
        id: ObjectId,
        centre: i32,
    ) -> Result<(), VoxelError> {
        self.object_mut(id)?.lattice_centre = centre;
        Ok(())
    }

    pub(crate) fn set_object_land_joint(
        &mut self,
        id: ObjectId,
        radius_m: u32,
        levels: std::ops::RangeInclusive<u8>,
    ) -> Result<(), VoxelError> {
        let object = self.object_mut(id)?;
        if radius_m >= (CHUNK_SIZE as u32) << MAX_LOD_LEVEL {
            return Err(VoxelError::InvalidLandRadius { radius_m });
        }
        let mask = levels
            .take_while(|&level| level <= MAX_LOD_LEVEL)
            .fold(0, |mask, level| mask | (1 << level));
        if object.chunks != 0 && (object.land_radius != radius_m || object.land_levels != mask) {
            return Err(VoxelError::ObjectInUse {
                object: id.0,
                chunks: object.chunks,
            });
        }
        object.land_radius = radius_m;
        object.land_levels = mask;
        // The painted forest fade applies to land at every level, including
        // L0 where the draw item's joint radius is always zero.
        object.flags = (object.flags & !(1 << 6)) | (u32::from(radius_m != 0) << 6);
        Ok(())
    }

    pub(crate) fn remove_object(&mut self, id: ObjectId) -> Result<(), VoxelError> {
        let chunks = self.object(id)?.chunks;
        if chunks > 0 {
            return Err(VoxelError::ObjectInUse {
                object: id.0,
                chunks,
            });
        }
        self.objects[id.0 as usize] = None;
        self.live_objects -= 1;
        Ok(())
    }

    /// Object slots up to the last live one, `None` for free slots.
    pub(crate) fn object_slots(&self) -> &[Option<ObjectEntry>] {
        let len = self
            .objects
            .iter()
            .rposition(Option::is_some)
            .map_or(0, |last| last + 1);
        &self.objects[..len]
    }

    /// Maps the last rendered poses from old F to new F before this frame's poses arrive.
    pub(super) fn rebase_previous_poses(&mut self, change: &RelativeTransform) {
        for entry in self.objects.iter_mut().flatten() {
            entry.prev_pose = entry.prev_pose.rebased(change);
        }
    }

    /// Makes the current poses the previous ones (after a frame was rendered).
    pub(crate) fn commit_poses(&mut self) {
        for entry in self.objects.iter_mut().flatten() {
            entry.prev_pose = entry.desc.pose;
        }
    }

    // --- chunks --------------------------------------------------------------------------

    fn chunk(&self, id: ChunkId) -> Result<&Chunk, VoxelError> {
        self.chunks
            .get(id.index as usize)
            .filter(|slot| slot.generation == id.generation)
            .and_then(|slot| slot.chunk.as_ref())
            .ok_or(VoxelError::UnknownChunk {
                index: id.index,
                generation: id.generation,
            })
    }

    fn chunk_mut(&mut self, id: ChunkId) -> Result<&mut Chunk, VoxelError> {
        self.chunks
            .get_mut(id.index as usize)
            .filter(|slot| slot.generation == id.generation)
            .and_then(|slot| slot.chunk.as_mut())
            .ok_or(VoxelError::UnknownChunk {
                index: id.index,
                generation: id.generation,
            })
    }

    /// Reserves `items` draw item slots and pool space for `quads` quads; nothing changes on an
    /// error.
    fn reserve(&mut self, quads: u64, items: u32) -> Result<Option<PoolRange>, VoxelError> {
        let used = self.items.len() as u64 + u64::from(self.pending_items);
        if used + u64::from(items) > u64::from(self.limits.max_draw_items) {
            return Err(VoxelError::TooManyDrawItems {
                limit: self.limits.max_draw_items,
            });
        }
        if quads == 0 {
            return Ok(None);
        }
        let range = u32::try_from(units_for(quads))
            .ok()
            .and_then(|units| self.allocator.allocate(units));
        match range {
            Some(range) => Ok(Some(range)),
            None => Err(VoxelError::PoolFull {
                quads,
                free_quads: u64::from(self.allocator.free_units()) * u64::from(POOL_UNIT_QUADS),
                largest_quads: u64::from(self.allocator.largest_free())
                    * u64::from(POOL_UNIT_QUADS),
            }),
        }
    }

    /// Finish `prepare_mesh` when the live grid is known. Its per-layer bits also cover walls.
    /// The legacy sea move assumes whole cells, even on a grid with a joint at other levels.
    fn check_mesh_joint(&self, chunk: &PreparedChunk) -> Result<(), VoxelError> {
        let object = self.object(chunk.object)?;
        if object.joint_radius(chunk.level) == 0
            && chunk.mesh.layers.iter().flatten().any(|layer| layer.half)
        {
            return Err(VoxelError::MissingLandJoint {
                object: chunk.object.0,
                level: chunk.level,
            });
        }
        Ok(())
    }

    pub(crate) fn insert_chunk(&mut self, upload: &ChunkUpload<'_>) -> Result<ChunkId, VoxelError> {
        self.object(upload.object)?;
        let chunk = upload.prepare()?;
        self.insert_prepared(chunk).map_err(|refused| refused.error)
    }

    pub(crate) fn insert_prepared(
        &mut self,
        chunk: PreparedChunk,
    ) -> Result<ChunkId, RefusedChunk> {
        self.insert_prepared_in(chunk, Lane::Streaming)
    }

    pub(crate) fn insert_prepared_in(
        &mut self,
        chunk: PreparedChunk,
        lane: Lane,
    ) -> Result<ChunkId, RefusedChunk> {
        if let Err(error) = self.check_mesh_joint(&chunk) {
            return Err(RefusedChunk { error, chunk });
        }
        let items = chunk.mesh.layer_count();
        let range = match self.reserve(chunk.quads.len() as u64, items) {
            Ok(range) => range,
            Err(error) => return Err(RefusedChunk { error, chunk }),
        };
        let id = self.new_chunk(Chunk::new(chunk.object.0, chunk.origin, chunk.level));
        self.queue(id, chunk, range, items, lane);
        Ok(id)
    }

    /// Takes a free chunk slot for `chunk` and counts it.
    fn new_chunk(&mut self, chunk: Chunk) -> ChunkId {
        let index = match self.free_chunks.pop() {
            Some(index) => index,
            None => {
                self.chunks.push(ChunkSlot::default());
                // Chunks are bounded by the pool and the item table, far below 2^32.
                (self.chunks.len() - 1) as u32
            }
        };
        let id = ChunkId {
            index,
            generation: self.chunks[index as usize].generation,
        };
        let object = chunk.object as usize;
        self.chunks[index as usize].chunk = Some(chunk);
        self.live_chunks += 1;
        if let Some(Some(object)) = self.objects.get_mut(object) {
            object.chunks += 1;
        }
        id
    }

    /// Applies `group` atomically (docs/STREAMING.md §6.5): either every insert and replace
    /// gets its pool range and item slots, or nothing changes and the group comes back. The
    /// group's uploads complete in the next flush whatever the budget, and its removes and
    /// display changes take effect in that same flush. A display change waits on its chunk
    /// (`Chunk::staged`), so that a direct change of the same chunk made before that flush
    /// still wins over it: the scene keeps the order of the calls.
    pub(crate) fn apply_group(&mut self, group: UploadGroup) -> Result<Vec<ChunkId>, RefusedGroup> {
        if let Err(error) = self.check_group(&group) {
            return Err(RefusedGroup {
                error,
                group: Box::new(group),
            });
        }
        // Reserve every range first; give them back on the first failure.
        let mut items = 0_u64;
        for insert in &group.inserts {
            items += u64::from(insert.chunk.mesh.layer_count());
        }
        for (id, chunk) in &group.replaces {
            let resident = self.chunk(*id).map_or(0, |chunk| {
                chunk.resident.as_ref().map_or(0, ResidentMesh::item_count)
            });
            items += u64::from(chunk.mesh.layer_count().saturating_sub(resident));
        }
        let used = self.items.len() as u64 + u64::from(self.pending_items);
        if used + items > u64::from(self.limits.max_draw_items) {
            let error = VoxelError::TooManyDrawItems {
                limit: self.limits.max_draw_items,
            };
            return Err(RefusedGroup {
                error,
                group: Box::new(group),
            });
        }
        let quads = group
            .inserts
            .iter()
            .map(|insert| insert.chunk.quads.len())
            .chain(group.replaces.iter().map(|(_, chunk)| chunk.quads.len()));
        let mut ranges = Vec::with_capacity(group.inserts.len() + group.replaces.len());
        for quads in quads {
            match self.reserve(quads as u64, 0) {
                Ok(range) => ranges.push(range),
                Err(error) => {
                    for range in ranges.into_iter().flatten() {
                        self.allocator.free(range);
                    }
                    return Err(RefusedGroup {
                        error,
                        group: Box::new(group),
                    });
                }
            }
        }
        // Everything fits: from here on nothing fails.
        let UploadGroup {
            inserts,
            replaces,
            removes,
            displays,
        } = group;
        let mut ranges = ranges.into_iter();
        let mut uploads = Vec::with_capacity(inserts.len() + replaces.len());
        let mut ids = Vec::with_capacity(inserts.len());
        for insert in inserts {
            let mut chunk = Chunk::new(
                insert.chunk.object.0,
                insert.chunk.origin,
                insert.chunk.level,
            );
            chunk.walls = insert.display.walls;
            chunk.fade = insert.display.fade;
            chunk.debug = insert.display.debug;
            chunk.up = insert.up;
            let id = self.new_chunk(chunk);
            let range = ranges.next().flatten();
            let items = insert.chunk.mesh.layer_count();
            uploads.push(self.pend(id, insert.chunk, range, items));
            ids.push(id);
        }
        for (id, prepared) in replaces {
            // The superseded upload gives its reservation back.
            self.cancel_pending(id);
            let resident = self.chunk(id).map_or(0, |chunk| {
                chunk.resident.as_ref().map_or(0, ResidentMesh::item_count)
            });
            let items = prepared.mesh.layer_count().saturating_sub(resident);
            let range = ranges.next().flatten();
            uploads.push(self.pend(id, prepared, range, items));
        }
        // The displays wait on their chunks, which `check_group` found and nothing above
        // removed; a chunk named twice keeps the later display, as if both were applied in
        // order.
        let mut staged = Vec::with_capacity(displays.len());
        for (id, display) in displays {
            if let Ok(chunk) = self.chunk_mut(id) {
                chunk.staged = Some(display);
                staged.push(id);
            }
        }
        self.groups.push_back(PendingGroup {
            uploads,
            removes,
            displays: staged,
        });
        Ok(ids)
    }

    /// Checks that every chunk a group names exists, that inserts name live objects, that
    /// replacements keep their placement and that no chunk is replaced twice.
    fn check_group(&self, group: &UploadGroup) -> Result<(), VoxelError> {
        for insert in &group.inserts {
            self.check_mesh_joint(&insert.chunk)?;
        }
        let mut replaced = Vec::with_capacity(group.replaces.len());
        for (id, chunk) in &group.replaces {
            self.replaced_items(*id, chunk.object, chunk.origin, chunk.level)?;
            self.check_mesh_joint(chunk)?;
            replaced.push(*id);
        }
        replaced.sort_unstable();
        if replaced.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(VoxelError::InvalidGroup {
                reason: "a group replaces a chunk twice",
            });
        }
        for id in group
            .removes
            .iter()
            .chain(group.displays.iter().map(|(id, _)| id))
        {
            self.chunk(*id)?;
        }
        Ok(())
    }

    /// The draw items of the chunk's resident mesh, once the chunk exists and a replacement
    /// keeps its object, origin and level.
    fn replaced_items(
        &self,
        id: ChunkId,
        object: ObjectId,
        origin: IVec3,
        level: u8,
    ) -> Result<u32, VoxelError> {
        let chunk = self.chunk(id)?;
        if object.0 != chunk.object || origin != chunk.origin || level != chunk.level {
            return Err(VoxelError::ReplaceChangesPlacement {
                index: id.index,
                generation: id.generation,
            });
        }
        Ok(chunk.resident.as_ref().map_or(0, ResidentMesh::item_count))
    }

    pub(crate) fn replace_chunk(
        &mut self,
        id: ChunkId,
        upload: &ChunkUpload<'_>,
    ) -> Result<(), VoxelError> {
        self.replaced_items(id, upload.object, upload.origin, upload.level)?;
        let chunk = upload.prepare()?;
        self.replace_prepared(id, chunk)
            .map_err(|refused| refused.error)
    }

    pub(crate) fn replace_prepared(
        &mut self,
        id: ChunkId,
        chunk: PreparedChunk,
    ) -> Result<(), RefusedChunk> {
        let resident = match self.replaced_items(id, chunk.object, chunk.origin, chunk.level) {
            Ok(items) => items,
            Err(error) => return Err(RefusedChunk { error, chunk }),
        };
        if let Err(error) = self.check_mesh_joint(&chunk) {
            return Err(RefusedChunk { error, chunk });
        }
        // The superseded upload gives its reservation back before the new one is made.
        self.cancel_pending(id);
        // The upload replaces the resident items when it completes, so only what it adds
        // needs a slot; the old and the new pool ranges coexist until then.
        let items = chunk.mesh.layer_count().saturating_sub(resident);
        let range = match self.reserve(chunk.quads.len() as u64, items) {
            Ok(range) => range,
            Err(error) => return Err(RefusedChunk { error, chunk }),
        };
        self.queue(id, chunk, range, items, Lane::Streaming);
        Ok(())
    }

    pub(crate) fn remove_chunk(&mut self, id: ChunkId) -> Result<(), VoxelError> {
        self.chunk(id)?;
        self.cancel_pending(id);
        let slot = &mut self.chunks[id.index as usize];
        let chunk = slot.chunk.take().expect("checked above");
        slot.generation = slot.generation.wrapping_add(1);
        self.free_chunks.push(id.index);
        self.live_chunks -= 1;
        if let Some(sources) = &mut self.fringe {
            sources.remove(chunk.object, chunk.origin, id);
        }
        if let Some(mesh) = chunk.resident {
            self.drop_mesh(&mesh);
            self.resident_chunks -= 1;
        }
        if let Some(Some(object)) = self.objects.get_mut(chunk.object as usize) {
            object.chunks -= 1;
        }
        Ok(())
    }

    pub(crate) fn set_wall_mask(&mut self, id: ChunkId, walls: WallMask) -> Result<(), VoxelError> {
        self.change_display(id, |display| display.walls = walls)
    }

    pub(crate) fn set_fade(&mut self, id: ChunkId, fade: Fade) -> Result<(), VoxelError> {
        self.change_display(id, |display| display.fade = fade)
    }

    pub(crate) fn set_display(
        &mut self,
        id: ChunkId,
        display: ChunkDisplay,
    ) -> Result<(), VoxelError> {
        self.change_display(id, |current| *current = display)
    }

    pub(crate) fn set_debug_byte(&mut self, id: ChunkId, debug: u8) -> Result<(), VoxelError> {
        self.change_display(id, |display| display.debug = debug)
    }

    /// Applies a direct display change (`change` on walls, fade and debug byte) to chunk `id`
    /// at once, and to the display a pending group sets for it in the next flush, if any: the
    /// group's display came first, so the flush must keep what this later call changed and
    /// only that (docs/STREAMING.md §6.5).
    fn change_display(
        &mut self,
        id: ChunkId,
        change: impl Fn(&mut ChunkDisplay),
    ) -> Result<(), VoxelError> {
        let chunk = self.chunk_mut(id)?;
        let mut display = chunk.display();
        change(&mut display);
        chunk.set_display(display);
        if let Some(staged) = &mut chunk.staged {
            change(staged);
        }
        self.rebuild_items(id);
        Ok(())
    }

    pub(crate) fn set_up_mode(&mut self, id: ChunkId, up: UpMode) -> Result<(), VoxelError> {
        let chunk = self.chunk_mut(id)?;
        chunk.up = up;
        let (grid, origin) = (chunk.object, chunk.origin);
        if let Some(sources) = &mut self.fringe {
            sources.set_up(grid, origin, id, up);
        }
        self.rebuild_items(id);
        Ok(())
    }

    pub(crate) fn is_resident(&self, id: ChunkId) -> Result<bool, VoxelError> {
        Ok(self.chunk(id)?.resident.is_some())
    }

    pub(crate) fn has_pending_upload(&self, id: ChunkId) -> Result<bool, VoxelError> {
        Ok(self.chunk(id)?.pending.is_some())
    }

    /// Queues a mesh whose pool range and `items` item slots are reserved in `lane`; an empty
    /// mesh becomes resident at once. The quads move into the queue without a copy.
    fn queue(
        &mut self,
        id: ChunkId,
        chunk: PreparedChunk,
        range: Option<PoolRange>,
        items: u32,
        lane: Lane,
    ) {
        if chunk.quads.is_empty() {
            let serial = self.next_serial;
            self.next_serial += 1;
            self.complete(PendingUpload {
                chunk: id,
                serial,
                range,
                quads: chunk.quads,
                layers: chunk.mesh.layers,
            });
            return;
        }
        let upload = self.pend(id, chunk, range, items);
        match lane {
            Lane::Interactive => self.interactive.push_back(upload),
            Lane::Streaming => self.pending.push_back(upload),
        }
    }

    /// Records a reserved upload in its chunk and the pending counts, and returns it for a
    /// queue or a group.
    fn pend(
        &mut self,
        id: ChunkId,
        chunk: PreparedChunk,
        range: Option<PoolRange>,
        items: u32,
    ) -> PendingUpload {
        let serial = self.next_serial;
        self.next_serial += 1;
        let bytes = chunk.quads.len() as u64 * QUAD_BYTES;
        if let Ok(entry) = self.chunk_mut(id) {
            entry.pending = Some(PendingRef {
                serial,
                range,
                items,
                bytes,
            });
        }
        self.pending_chunks += 1;
        self.pending_bytes += bytes;
        self.pending_items += items;
        PendingUpload {
            chunk: id,
            serial,
            range,
            quads: chunk.quads,
            layers: chunk.mesh.layers,
        }
    }

    /// Whether `upload` is still the queued mesh of its chunk (not superseded or removed).
    fn is_current(&self, upload: &PendingUpload) -> bool {
        self.chunk(upload.chunk)
            .ok()
            .and_then(|chunk| chunk.pending)
            .is_some_and(|pending| pending.serial == upload.serial)
    }

    /// Completes `upload` if it is current: takes it out of the pending counts, makes it
    /// resident and pushes its pool write. Returns its bytes, or `None` when it was stale.
    fn finish(&mut self, upload: PendingUpload, writes: &mut Vec<QuadWrite>) -> Option<u64> {
        if !self.is_current(&upload) {
            return None;
        }
        let chunk = self.chunk_mut(upload.chunk).expect("checked above");
        let pending = chunk.pending.take().expect("checked above");
        self.pending_chunks -= 1;
        self.pending_bytes -= pending.bytes;
        self.pending_items -= pending.items;
        let bytes = upload.quads.len() as u64 * QUAD_BYTES;
        if let Some(write) = self.complete(upload) {
            writes.push(write);
        }
        Some(bytes)
    }

    /// Drops the queued upload of `id`, if any: its pool range is freed at once, its entry in
    /// the queue is skipped when it comes up.
    fn cancel_pending(&mut self, id: ChunkId) {
        let Ok(chunk) = self.chunk_mut(id) else {
            return;
        };
        let Some(pending) = chunk.pending.take() else {
            return;
        };
        if let Some(range) = pending.range {
            self.allocator.free(range);
        }
        self.pending_chunks -= 1;
        self.pending_bytes -= pending.bytes;
        self.pending_items -= pending.items;
    }

    /// Completes queued uploads and pushes their pool writes to `writes` (docs/STREAMING.md
    /// §6.5): first every group, whole, whatever the budget (their removes and display changes
    /// apply after their uploads, in this call; a display carries the direct changes made
    /// since its group was applied); then single uploads of the interactive lane, then of the
    /// streaming lane, oldest first, while `budget_bytes` allows. At least one group or upload
    /// completes per call when any waits.
    pub(crate) fn take_uploads(
        &mut self,
        budget_bytes: u64,
        writes: &mut Vec<QuadWrite>,
    ) -> UploadReport {
        let mut report = UploadReport::default();
        let mut units = 0_u32;
        while let Some(group) = self.groups.pop_front() {
            let PendingGroup {
                uploads,
                removes,
                displays,
            } = group;
            for upload in uploads {
                if let Some(bytes) = self.finish(upload, writes) {
                    report.chunks += 1;
                    report.bytes += bytes;
                }
            }
            for id in removes {
                // A chunk removed since the group was applied is gone already.
                let _ = self.remove_chunk(id);
            }
            for id in displays {
                // The staged display is the last one a group named for the chunk, with the
                // direct changes made since on top. A removed chunk took it along; a chunk
                // named again (twice in a group, or by several groups of this flush) applies
                // it at its first name, before anything of the flush is drawn.
                let staged = self
                    .chunk_mut(id)
                    .ok()
                    .and_then(|chunk| chunk.staged.take());
                if let Some(display) = staged {
                    self.chunk_mut(id)
                        .expect("checked above")
                        .set_display(display);
                    self.rebuild_items(id);
                }
            }
            report.groups += 1;
            units += 1;
        }
        for interactive in [true, false] {
            loop {
                let queue = if interactive {
                    &self.interactive
                } else {
                    &self.pending
                };
                let Some(front) = queue.front() else {
                    break;
                };
                if !self.is_current(front) {
                    let queue = if interactive {
                        &mut self.interactive
                    } else {
                        &mut self.pending
                    };
                    queue.pop_front();
                    continue;
                }
                let bytes = front.quads.len() as u64 * QUAD_BYTES;
                if units > 0 && report.bytes + bytes > budget_bytes {
                    // The interactive lane comes first: the streaming lane waits as well.
                    report.pending_chunks = self.pending_chunks;
                    report.pending_bytes = self.pending_bytes;
                    return report;
                }
                let queue = if interactive {
                    &mut self.interactive
                } else {
                    &mut self.pending
                };
                let Some(upload) = queue.pop_front() else {
                    break;
                };
                if let Some(bytes) = self.finish(upload, writes) {
                    report.chunks += 1;
                    report.bytes += bytes;
                    units += 1;
                }
            }
        }
        report.pending_chunks = self.pending_chunks;
        report.pending_bytes = self.pending_bytes;
        report
    }

    /// Makes an upload the chunk's resident mesh, replacing the old one.
    fn complete(&mut self, upload: PendingUpload) -> Option<QuadWrite> {
        let clock_ms = self.clock_ms;
        let Ok(chunk) = self.chunk_mut(upload.chunk) else {
            if let Some(range) = upload.range {
                self.allocator.free(range);
            }
            return None;
        };
        let old = chunk.resident.take();
        chunk.resident_since_ms = clock_ms;
        if let Some(old) = &old {
            self.drop_mesh(old);
        } else {
            self.resident_chunks += 1;
        }
        let chunk = self.chunk(upload.chunk).expect("checked above").clone();
        let first_quad = upload.range.map_or(0, PoolRange::first_quad);
        let mut items = [None; MESH_LAYERS];
        for (layer, mesh) in upload.layers.iter().enumerate() {
            if let Some(mesh) = mesh {
                let item = self.build_item(&chunk, MeshLayer::ALL[layer], mesh, first_quad);
                // Below max_draw_items, a u32.
                items[layer] = Some(self.items.len() as u32);
                self.mark_dirty(self.items.len());
                self.count_item(&item, true);
                self.items.push(item);
                self.owners.push((upload.chunk.index, layer as u8));
            }
        }
        if let Some(sources) = self.fringe.as_mut().filter(|_| chunk.level == 0) {
            // Opaque, regular quads are first. Publish only at residency so
            // edits replace both geometry and fringes in the same frame.
            let count = upload.layers[0].map_or(0, |l| l.counts.regular.iter().sum::<u32>());
            sources.publish(
                chunk.object,
                chunk.origin,
                upload.chunk,
                upload.serial,
                chunk.up,
                &upload.quads[..count as usize],
            );
        }
        let resident = ResidentMesh {
            #[cfg(feature = "ray-query")]
            rays: None,
            range: upload.range,
            layers: upload.layers,
            items,
        };
        self.chunk_mut(upload.chunk)
            .expect("checked above")
            .resident = Some(resident);
        (!upload.quads.is_empty()).then_some(QuadWrite {
            #[cfg(feature = "ray-query")]
            chunk: upload.chunk,
            #[cfg(feature = "ray-query")]
            serial: upload.serial,
            first_quad,
            quads: upload.quads,
        })
    }

    /// Only after the pool write. Later groups in the same flush may already
    /// have removed or superseded the mesh that created this write.
    #[cfg(feature = "ray-query")]
    pub(super) fn retain_ray_upload(&mut self, write: QuadWrite) {
        let Ok(chunk) = self.chunk_mut(write.chunk) else {
            return;
        };
        let Some(mesh) = &mut chunk.resident else {
            return;
        };
        if mesh.range.map(PoolRange::first_quad) != Some(write.first_quad) {
            return;
        }
        mesh.rays = Some(Box::new(super::scene::rays::RaySource::new(
            write.quads,
            write.serial,
        )));
        mesh.ray_walls(chunk.walls);
    }

    /// Keep a single representative of each fading family. Threshold eight
    /// is shared with shadow culling, including the independent grid fade.
    #[cfg(feature = "ray-query")]
    pub(super) fn ray_meshes(&self, clock_ms: u32) -> Vec<crate::ray_query::ResidentMesh<'_>> {
        let mut active = Vec::new();
        for (index, slot) in self.chunks.iter().enumerate() {
            let Some(chunk) = &slot.chunk else { continue };
            let Some(source) = chunk.resident.as_ref().and_then(|mesh| mesh.rays.as_ref()) else {
                continue;
            };
            let (quads, revision) = source.active();
            if quads.is_empty() || !chunk.fade.keeps(8, clock_ms) {
                continue;
            }
            let Some(object) = &self.objects[chunk.object as usize] else {
                continue;
            };
            if super::layout::object_fade_level(object.flags) <= 8 {
                continue;
            }
            active.push(crate::ray_query::ResidentMesh {
                chunk: ChunkId {
                    index: index as u32,
                    generation: slot.generation,
                },
                revision,
                pose: object.desc.pose,
                origin: chunk.origin,
                level: chunk.level,
                quads,
                corners: if object.joint_radius(chunk.level) != 0 {
                    super::CoarseCorners::land(
                        object.lattice_centre,
                        object.flags,
                        object.land_radius,
                    )
                } else {
                    super::CoarseCorners::new(
                        chunk.level,
                        object.lattice_centre,
                        object.flags,
                        chunk.up,
                        source.fluid(),
                    )
                },
            });
        }
        active
    }

    /// Removes the items of `mesh` and frees its pool range.
    fn drop_mesh(&mut self, mesh: &ResidentMesh) {
        let mut indices: Vec<u32> = mesh.items.iter().flatten().copied().collect();
        // Highest first: the item moved into a hole is then never one still to be removed.
        indices.sort_unstable_by(|a, b| b.cmp(a));
        for index in indices {
            self.remove_item(index as usize);
        }
        if let Some(range) = mesh.range {
            self.allocator.free(range);
        }
    }

    /// Swap-removes item `index`; the moved item's owner learns its new index.
    fn remove_item(&mut self, index: usize) {
        let removed = self.items[index];
        self.count_item(&removed, false);
        let last = self.items.len() - 1;
        if index != last {
            self.items[index] = self.items[last];
            self.owners[index] = self.owners[last];
            let (chunk, layer) = self.owners[index];
            if let Some(mesh) = self.chunks[chunk as usize]
                .chunk
                .as_mut()
                .and_then(|chunk| chunk.resident.as_mut())
            {
                // Below max_draw_items.
                mesh.items[usize::from(layer)] = Some(index as u32);
            }
            self.mark_dirty(index);
        }
        self.items.pop();
        self.owners.pop();
    }

    /// Rebuilds the items of a resident chunk after its walls or fade changed.
    fn rebuild_items(&mut self, id: ChunkId) {
        #[cfg(feature = "ray-query")]
        if let Ok(chunk) = self.chunk_mut(id)
            && let Some(mesh) = &mut chunk.resident
        {
            mesh.ray_walls(chunk.walls);
        }
        let Ok(chunk) = self.chunk(id) else {
            return;
        };
        let Some(mesh) = &chunk.resident else {
            return;
        };
        let first_quad = mesh.range.map_or(0, PoolRange::first_quad);
        let mut rebuilt = Vec::new();
        for layer in 0..MESH_LAYERS {
            if let (Some(index), Some(layer_mesh)) = (mesh.items[layer], mesh.layers[layer]) {
                let item = self.build_item(chunk, MeshLayer::ALL[layer], &layer_mesh, first_quad);
                rebuilt.push((index as usize, item));
            }
        }
        for (index, item) in rebuilt {
            // A fade moves an item between the draw classes.
            let old = self.items[index];
            self.count_item(&old, false);
            self.count_item(&item, true);
            self.items[index] = item;
            self.mark_dirty(index);
        }
    }

    fn mark_dirty(&mut self, index: usize) {
        self.dirty[index / 64] |= 1 << (index % 64);
    }

    /// The ranges of item indices changed since the last call, below the current item count,
    /// in ascending order; runs separated by at most [`ITEM_WRITE_GAP`] clean items are merged
    /// into one range (whose clean items are rewritten with the contents they have). Clears
    /// the record.
    pub(crate) fn take_dirty_items(&mut self) -> Vec<Range<usize>> {
        let mut runs: Vec<Range<usize>> = Vec::new();
        let len = self.items.len();
        for (word_index, word) in self.dirty.iter_mut().enumerate() {
            let mut bits = std::mem::take(word);
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let index = word_index * 64 + bit;
                if index >= len {
                    continue;
                }
                match runs.last_mut() {
                    Some(run) if index <= run.end + ITEM_WRITE_GAP => run.end = index + 1,
                    _ => runs.push(index..index + 1),
                }
            }
        }
        runs
    }

    pub(crate) fn items(&self) -> &[GpuDrawItem] {
        &self.items
    }

    /// The chunk that draw item `index` belongs to, `None` past the last item (tests).
    #[cfg(test)]
    pub(crate) fn item_chunk(&self, index: usize) -> Option<ChunkId> {
        let &(slot, _) = self.owners.get(index)?;
        Some(ChunkId {
            index: slot,
            generation: self.chunks.get(slot as usize)?.generation,
        })
    }

    pub(crate) fn stats(&self) -> SceneStats {
        let unit = u64::from(POOL_UNIT_QUADS);
        SceneStats {
            objects: self.live_objects,
            chunks: self.live_chunks,
            resident_chunks: self.resident_chunks,
            draw_items: self.items.len() as u32,
            pool_quads: u64::from(self.allocator.capacity()) * unit,
            pool_free_quads: u64::from(self.allocator.free_units()) * unit,
            pool_largest_free_quads: u64::from(self.allocator.largest_free()) * unit,
            pending_chunks: self.pending_chunks,
            pending_bytes: self.pending_bytes,
            pending_groups: self.groups.len() as u32,
            pending_items: self.pending_items,
        }
    }

    /// The draw item of one layer of a resident chunk.
    fn build_item(
        &self,
        chunk: &Chunk,
        layer: MeshLayer,
        mesh: &LayerMesh,
        first_quad: u32,
    ) -> GpuDrawItem {
        let radius = self
            .object(ObjectId(chunk.object))
            .expect("resident grid")
            .joint_radius(chunk.level);
        let cells = match (mesh.bounds, mesh.wall_bounds) {
            (Some(regular), Some(walls)) if !chunk.walls.is_empty() => regular.union(walls),
            (Some(regular), _) => regular,
            (None, Some(walls)) => walls,
            (None, None) => CellBounds::CHUNK,
        };
        let [fade, ramp_start] = chunk.fade.pack();
        let mut item = GpuDrawItem {
            origin: chunk.origin.to_array(),
            lod_flags: GpuDrawItem::pack_lod_flags_up(chunk.level, layer, chunk.walls, chunk.up)
                | (u32::from(mesh.half) << 7),
            cell_bounds: cells.pack(),
            quad_base: first_quad + mesh.offset,
            counts: [0, 1, 2, 3, 4, 5]
                .map(|slot| mesh.counts.regular[slot] | mesh.counts.walls[slot] << 16),
            object: chunk.object,
            fade: fade | u32::from(chunk.debug) << 8,
            reserved: [ramp_start, chunk.resident_since_ms],
        };
        item.set_land_radius(radius);
        item
    }
}

#[cfg(test)]
mod tests {
    use cp_core::face::Face;
    use cp_core::ids::MaterialId;
    use cp_core::math::IAabb;

    use super::*;
    use crate::voxel::layout::{FadeRamp, FadeRole, storage_slot};
    use crate::voxel::scene::GroupInsert;

    fn limits() -> SceneLimits {
        SceneLimits {
            pool_quads: 64 * u64::from(POOL_UNIT_QUADS),
            max_draw_items: 16,
            max_objects: 2,
        }
    }

    fn object(state: &mut SceneState) -> ObjectId {
        state
            .add_object(ObjectDesc {
                bounds: IAabb::new(IVec3::splat(-4096), IVec3::splat(4096)),
                pose: GridPose::IDENTITY,
            })
            .unwrap()
    }

    /// A mesh with `per_slot[layer][slot]` single-cell quads on the slot's face.
    fn mesh(per_slot: &[[u32; 12]; 3]) -> (Vec<PackedQuad>, [LayerCounts; 3]) {
        let mut quads = Vec::new();
        let mut layers = [LayerCounts::EMPTY; 3];
        for (layer, slots) in per_slot.iter().enumerate() {
            for (slot, &count) in slots.iter().enumerate() {
                let face = FACE_STORAGE_ORDER[slot % 6];
                for k in 0..count {
                    let cell = [(k % 32) as u8, (k / 32 % 32) as u8, (slot as u8) * 2];
                    quads.push(PackedQuad::new(cell, 1, 1, face, MaterialId(0), 0, false).unwrap());
                }
            }
            layers[layer] = LayerCounts::from_slots(*slots);
        }
        (quads, layers)
    }

    fn upload<'a>(
        object: ObjectId,
        quads: &'a [PackedQuad],
        layers: [LayerCounts; 3],
        origin: IVec3,
    ) -> ChunkUpload<'a> {
        ChunkUpload {
            quads,
            layers,
            origin,
            level: 0,
            object,
        }
    }

    fn one_slot(layer: usize, slot: usize, count: u32) -> [[u32; 12]; 3] {
        let mut per_slot = [[0; 12]; 3];
        per_slot[layer][slot] = count;
        per_slot
    }

    #[test]
    fn land_forest_flag_is_local_to_the_grid_and_independent_of_joint_level() {
        let mut state = SceneState::new(limits());
        let grid = object(&mut state);
        let other = object(&mut state);
        state.set_object_light(grid, 3).unwrap();
        state.set_object_fade(grid, 7).unwrap();
        let before = state.object(grid).unwrap().flags;
        state.set_object_land_joint(grid, 20480, 3..=9).unwrap();
        assert_eq!(state.object(grid).unwrap().joint_radius(0), 0);
        assert_eq!(state.object(grid).unwrap().flags, before | 64);
        assert_eq!(state.object(other).unwrap().flags, 0);
        state.set_object_land_joint(grid, 0, 3..=9).unwrap();
        assert_eq!(state.object(grid).unwrap().flags, before);
    }

    #[test]
    fn fractional_uploads_require_a_joint_at_the_chunk_level() {
        let mut state = SceneState::new(limits());
        let grid = object(&mut state);
        let (whole, layers) = mesh(&one_slot(MeshLayer::Fluid.index(), 6, 1));
        let q = PackedQuad::new_half([2, 1, 3], 2, 1, Face::PosX, MaterialId(7), 0, false).unwrap();
        let fractional = PreparedChunk::from_vec(vec![q], layers, IVec3::ZERO, 4, grid).unwrap();
        let missing = VoxelError::MissingLandJoint {
            object: grid.0,
            level: 4,
        };
        assert_eq!(
            state.insert_prepared(fractional.clone()).unwrap_err().error,
            missing
        );
        // A joint on the same grid at other levels does not protect this mesh.
        state.set_object_land_joint(grid, 20480, 5..=9).unwrap();
        let mut data = upload(grid, &whole, layers, IVec3::ZERO);
        data.level = 4;
        let id = state.insert_chunk(&data).unwrap();
        let before = state.stats();
        let refused = state.replace_prepared(id, fractional.clone()).unwrap_err();
        assert_eq!(refused.error, missing);
        for group in [
            UploadGroup {
                inserts: vec![GroupInsert {
                    chunk: fractional.clone(),
                    display: ChunkDisplay::default(),
                    up: UpMode::PerCell,
                }],
                ..UploadGroup::default()
            },
            UploadGroup {
                replaces: vec![(id, fractional)],
                ..UploadGroup::default()
            },
        ] {
            assert_eq!(state.apply_group(group).unwrap_err().error, missing);
        }
        assert_eq!(state.stats(), before);
        assert!(state.has_pending_upload(id).unwrap());
    }

    #[test]
    fn fractional_uploads_keep_the_grid_datum_and_conservative_bounds() {
        let mut state = SceneState::new(limits());
        let grid = object(&mut state);
        assert!(state.set_object_land_joint(grid, 1 << 25, 3..=9).is_err());
        state.set_object_land_joint(grid, 20480, 3..=9).unwrap();
        let entry = state.object(grid).unwrap();
        assert_eq!(entry.joint_radius(2), 0);
        assert_eq!(entry.joint_radius(3), 20480);
        assert_eq!(entry.joint_radius(9), 20480);
        assert_eq!(entry.joint_radius(10), 0);
        let (_, layers) = mesh(&one_slot(0, 0, 1));
        let q = PackedQuad::new_half([2, 1, 3], 2, 1, Face::PosX, MaterialId(7), 0, false).unwrap();
        let quads = [q];
        let mut data = upload(grid, &quads, layers, IVec3::ZERO);
        for level in [0, 3, 5] {
            data.level = level;
            assert!(matches!(
                state.insert_chunk(&data),
                Err(VoxelError::InvalidQuad { .. })
            ));
        }
        data.level = 4;
        let id = state.insert_chunk(&data).unwrap();
        assert!(state.set_object_land_joint(grid, 0, 3..=9).is_err());
        state.take_uploads(u64::MAX, &mut Vec::new());
        state.set_up_mode(id, UpMode::PerCell).unwrap();
        let item = &state.items()[0];
        assert_eq!(item.land_radius(), 20480);
        assert_ne!(item.lod_flags & 128, 0);
        assert_eq!(item.up_mode(), UpMode::PerCell);
        let bounds = CellBounds::unpack(item.cell_bounds);
        assert_eq!(bounds.min, [1, 0, 1]);
        assert_eq!(bounds.max, [1, 1, 1]);
        let empty = PackedQuad {
            w1: q.w1 | (1 << 31),
            ..q
        };
        assert!(prepare_mesh(&[empty], &layers, IVec3::ZERO, 4).is_err());
    }

    #[test]
    fn uploads_become_resident_within_the_budget_and_in_order() {
        let mut state = SceneState::new(limits());
        let grid = object(&mut state);
        let (quads, layers) = mesh(&one_slot(0, 1, 300));
        let a = state
            .insert_chunk(&upload(grid, &quads, layers, IVec3::ZERO))
            .unwrap();
        let b = state
            .insert_chunk(&upload(grid, &quads, layers, IVec3::new(32, 0, 0)))
            .unwrap();
        assert!(!state.is_resident(a).unwrap());
        assert_eq!(state.stats().pending_chunks, 2);
        assert_eq!(state.stats().pending_bytes, 2 * 300 * 8);
        // 300 quads need two units of 256.
        assert_eq!(state.stats().pool_free_quads, 60 * 256);
        let mut writes = Vec::new();
        // A budget smaller than one chunk still uploads one chunk per call.
        let report = state.take_uploads(100, &mut writes);
        assert_eq!(
            (report.chunks, report.bytes, report.pending_chunks),
            (1, 2400, 1)
        );
        assert!(state.is_resident(a).unwrap() && !state.is_resident(b).unwrap());
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].first_quad, 0);
        assert_eq!(writes[0].quads, quads);
        assert_eq!(state.items().len(), 1);
        let report = state.take_uploads(u64::MAX, &mut writes);
        assert_eq!((report.chunks, report.pending_chunks), (1, 0));
        assert_eq!(writes[1].first_quad, 512);
        assert_eq!(state.items()[1].quad_base, 512);
        assert_eq!(state.items()[1].origin, [32, 0, 0]);
        assert_eq!(state.items()[1].slot_count(storage_slot(Face::PosY)), 300);
        assert_eq!(state.take_dirty_items(), vec![Range { start: 0, end: 2 }]);
        assert!(state.take_dirty_items().is_empty());
    }

    #[test]
    fn layers_become_items_with_their_offsets_and_bounds() {
        let mut state = SceneState::new(limits());
        let grid = object(&mut state);
        let mut per_slot = [[0; 12]; 3];
        per_slot[0][0] = 3;
        per_slot[0][6] = 2; // walls of +X
        per_slot[2][4] = 5;
        let (quads, layers) = mesh(&per_slot);
        let id = state
            .insert_chunk(&upload(grid, &quads, layers, IVec3::new(0, -32, 64)))
            .unwrap();
        state.take_uploads(u64::MAX, &mut Vec::new());
        let items = state.items();
        assert_eq!(items.len(), 2, "the empty cutout layer has no item");
        assert_eq!(items[0].layer_index(), 0);
        assert_eq!(items[0].quad_base, 0);
        assert_eq!(items[1].layer_index(), 2);
        assert_eq!(items[1].quad_base, 5);
        assert_eq!(items[0].quad_count(), 5);
        // Without walls the bounds cover the regular quads only (cells z = 0 for slot 0).
        let regular = CellBounds::unpack(items[0].cell_bounds);
        assert_eq!(
            regular,
            CellBounds {
                min: [0, 0, 0],
                max: [2, 0, 0]
            }
        );
        state
            .set_wall_mask(id, WallMask::from_faces(&[Face::PosX]))
            .unwrap();
        let with_walls = CellBounds::unpack(state.items()[0].cell_bounds);
        // Wall quads of slot 6 sit at z = 12.
        assert_eq!(
            with_walls,
            CellBounds {
                min: [0, 0, 0],
                max: [2, 0, 12]
            }
        );
        assert!(state.items()[0].walls().contains(Face::PosX));
        state.set_fade(id, Fade::new(0.5, true)).unwrap();
        assert_eq!(state.items()[1].draw_class(), 1);
        assert_eq!(state.take_dirty_items(), vec![Range { start: 0, end: 2 }]);
    }

    #[test]
    fn removal_keeps_the_item_table_dense_and_consistent() {
        let mut state = SceneState::new(limits());
        let grid = object(&mut state);
        let mut ids = Vec::new();
        for k in 0..5 {
            let mut per_slot = [[0; 12]; 3];
            per_slot[0][1] = 1 + k;
            per_slot[1][2] = 2;
            let (quads, layers) = mesh(&per_slot);
            let id = state
                .insert_chunk(&upload(
                    grid,
                    &quads,
                    layers,
                    IVec3::new(32 * k as i32, 0, 0),
                ))
                .unwrap();
            ids.push(id);
        }
        state.take_uploads(u64::MAX, &mut Vec::new());
        assert_eq!(state.items().len(), 10);
        // One non-empty range per item: one draw at most, five per class.
        assert_eq!(state.draw_bounds(), [5, 5]);
        assert_eq!(state.draw_bounds(), recomputed_bounds(&state));
        state.take_dirty_items();
        state.remove_chunk(ids[1]).unwrap();
        state.remove_chunk(ids[4]).unwrap();
        assert_eq!(state.items().len(), 6);
        assert_eq!(state.draw_bounds(), [3, 3]);
        state.set_fade(ids[0], Fade::new(0.25, false)).unwrap();
        assert_eq!(
            state.draw_bounds(),
            [2, 4],
            "the fading opaque item moved to class 1"
        );
        assert_eq!(state.draw_bounds(), recomputed_bounds(&state));
        // Every remaining item belongs to a live chunk and its chunk points back at it.
        let mut origins: Vec<i32> = state.items().iter().map(|item| item.origin[0]).collect();
        origins.sort_unstable();
        assert_eq!(origins, [0, 0, 64, 64, 96, 96]);
        for (index, &(chunk, layer)) in state.owners.iter().enumerate() {
            let mesh = state.chunks[chunk as usize]
                .chunk
                .as_ref()
                .unwrap()
                .resident
                .as_ref()
                .unwrap();
            assert_eq!(mesh.items[usize::from(layer)], Some(index as u32));
        }
        assert!(state.take_dirty_items().iter().all(|run| run.end <= 6));
        // Stale ids are rejected; the slot is reused with a new generation.
        assert!(matches!(
            state.remove_chunk(ids[1]),
            Err(VoxelError::UnknownChunk { .. })
        ));
        let (quads, layers) = mesh(&one_slot(0, 0, 1));
        let again = state
            .insert_chunk(&upload(grid, &quads, layers, IVec3::ZERO))
            .unwrap();
        assert_eq!(again.index(), ids[4].index());
        assert_ne!(again.generation(), ids[4].generation());
        // The pool is fully free again once everything is gone.
        for id in [ids[0], ids[2], ids[3], again] {
            state.remove_chunk(id).unwrap();
        }
        assert_eq!(state.stats().pool_free_quads, state.stats().pool_quads);
        assert_eq!(state.items().len(), 0);
        assert_eq!(state.draw_bounds(), [0, 0]);
        state.remove_object(grid).unwrap();
        assert_eq!(state.stats().objects, 0);
    }

    fn recomputed_bounds(state: &SceneState) -> [u64; 2] {
        let mut bounds = [0; 2];
        for item in state.items() {
            bounds[item.draw_class() as usize] += u64::from(item_draw_bound(item));
        }
        bounds
    }

    #[test]
    fn the_draw_bound_is_the_most_runs_of_any_visibility() {
        use crate::voxel::cull::count_runs;
        for nonempty in 0..1_u32 << 12 {
            let mut item = GpuDrawItem::default();
            for slot in 0..12 {
                if nonempty >> slot & 1 == 1 {
                    item.counts[slot % 6] |= if slot < 6 { 1 } else { 1 << 16 };
                }
            }
            // Every subset of the non-empty slots as the visible ones.
            let mut most = 0;
            let mut visible = nonempty;
            loop {
                most = most.max(count_runs(visible, nonempty));
                if visible == 0 {
                    break;
                }
                visible = (visible - 1) & nonempty;
            }
            assert_eq!(item_draw_bound(&item), most, "{nonempty:012b}");
        }
    }

    #[test]
    fn replacement_keeps_the_old_mesh_until_the_new_one_is_uploaded() {
        let mut state = SceneState::new(limits());
        let grid = object(&mut state);
        let (old_quads, old_layers) = mesh(&one_slot(0, 1, 10));
        let id = state
            .insert_chunk(&upload(grid, &old_quads, old_layers, IVec3::ZERO))
            .unwrap();
        state.take_uploads(u64::MAX, &mut Vec::new());
        let (new_quads, new_layers) = mesh(&one_slot(0, 2, 20));
        state
            .replace_chunk(id, &upload(grid, &new_quads, new_layers, IVec3::ZERO))
            .unwrap();
        assert!(state.has_pending_upload(id).unwrap());
        assert_eq!(state.items()[0].quad_count(), 10, "old mesh still drawn");
        // A second replacement supersedes the first queued one.
        let (newest, newest_layers) = mesh(&one_slot(0, 3, 30));
        state
            .replace_chunk(id, &upload(grid, &newest, newest_layers, IVec3::ZERO))
            .unwrap();
        assert_eq!(state.stats().pending_chunks, 1);
        let mut writes = Vec::new();
        let report = state.take_uploads(u64::MAX, &mut writes);
        assert_eq!(report.chunks, 1);
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].quads, newest);
        assert_eq!(state.items().len(), 1);
        assert_eq!(state.items()[0].quad_count(), 30);
        // Only the newest mesh holds pool space.
        assert_eq!(
            state.stats().pool_free_quads,
            state.stats().pool_quads - 256
        );
        // Moving a chunk is not a replacement.
        assert!(matches!(
            state.replace_chunk(
                id,
                &upload(grid, &newest, newest_layers, IVec3::new(32, 0, 0))
            ),
            Err(VoxelError::ReplaceChangesPlacement { .. })
        ));
        // An empty replacement takes effect at once.
        state
            .replace_chunk(id, &upload(grid, &[], [LayerCounts::EMPTY; 3], IVec3::ZERO))
            .unwrap();
        assert!(state.items().is_empty());
        assert!(state.is_resident(id).unwrap());
        assert_eq!(state.stats().pool_free_quads, state.stats().pool_quads);
    }

    /// A mesh with one single-cell quad in each of the first `layers` layers.
    fn layered(layers: usize) -> (Vec<PackedQuad>, [LayerCounts; 3]) {
        let mut per_slot = [[0; 12]; 3];
        for slots in &mut per_slot[..layers] {
            slots[0] = 1;
        }
        mesh(&per_slot)
    }

    #[test]
    fn replacements_reserve_only_the_items_they_add() {
        // A table of four items, filled by two chunks of two layers.
        let mut state = SceneState::new(SceneLimits {
            max_draw_items: 4,
            ..limits()
        });
        let grid = object(&mut state);
        let (two, two_layers) = layered(2);
        let a = state
            .insert_chunk(&upload(grid, &two, two_layers, IVec3::ZERO))
            .unwrap();
        let b = state
            .insert_chunk(&upload(grid, &two, two_layers, IVec3::new(32, 0, 0)))
            .unwrap();
        state.take_uploads(u64::MAX, &mut Vec::new());
        assert_eq!(state.items().len(), 4);
        // An edit of a full table: the new mesh of `a` has as many layers as the old one.
        state
            .replace_chunk(a, &upload(grid, &two, two_layers, IVec3::ZERO))
            .unwrap();
        // A mesh with a third layer would need a fifth item.
        let (three, three_layers) = layered(3);
        assert_eq!(
            state.replace_chunk(b, &upload(grid, &three, three_layers, IVec3::new(32, 0, 0))),
            Err(VoxelError::TooManyDrawItems { limit: 4 })
        );
        // A mesh with fewer layers fits, but frees its item only once it is resident.
        let (one, one_layer) = layered(1);
        state
            .replace_chunk(b, &upload(grid, &one, one_layer, IVec3::new(32, 0, 0)))
            .unwrap();
        let new_chunk = upload(grid, &one, one_layer, IVec3::new(64, 0, 0));
        assert_eq!(
            state.insert_chunk(&new_chunk),
            Err(VoxelError::TooManyDrawItems { limit: 4 })
        );
        let report = state.take_uploads(u64::MAX, &mut Vec::new());
        assert_eq!((report.chunks, report.pending_chunks), (2, 0));
        assert_eq!(state.items().len(), 3);
        assert_eq!(state.pending_items, 0);
        let c = state.insert_chunk(&new_chunk).unwrap();
        state.take_uploads(u64::MAX, &mut Vec::new());
        assert_eq!(state.items().len(), 4);
        // Superseded and cancelled replacements give their reservations back.
        state
            .replace_chunk(c, &upload(grid, &one, one_layer, IVec3::new(64, 0, 0)))
            .unwrap();
        state
            .replace_chunk(c, &upload(grid, &one, one_layer, IVec3::new(64, 0, 0)))
            .unwrap();
        state.remove_chunk(c).unwrap();
        assert_eq!((state.pending_items, state.items().len()), (0, 3));
        state
            .insert_chunk(&upload(grid, &one, one_layer, IVec3::new(96, 0, 0)))
            .unwrap();
    }

    #[test]
    fn prepared_chunks_are_checked_elsewhere_and_queued_without_a_copy() {
        fn send_and_sync<T: Send + Sync>() {}
        send_and_sync::<PreparedChunk>();
        send_and_sync::<RefusedChunk>();
        let mut state = SceneState::new(SceneLimits {
            max_draw_items: 2,
            ..limits()
        });
        let grid = object(&mut state);
        let (quads, layers) = mesh(&one_slot(0, 1, 40));
        // Checked on a worker thread.
        let prepared = std::thread::spawn(move || {
            PreparedChunk::from_vec(quads, layers, IVec3::new(0, 32, 0), 0, grid)
        })
        .join()
        .unwrap()
        .unwrap();
        assert_eq!(
            (prepared.object(), prepared.origin(), prepared.level()),
            (grid, IVec3::new(0, 32, 0), 0)
        );
        let address = prepared.quads().as_ptr();
        let id = state.insert_prepared(prepared).unwrap();
        let mut writes = Vec::new();
        state.take_uploads(u64::MAX, &mut writes);
        assert!(state.is_resident(id).unwrap());
        assert_eq!(
            writes[0].quads.as_ptr(),
            address,
            "the quads were moved, not copied"
        );
        assert_eq!(state.items()[0].slot_count(1), 40);
        // The same mesh through a borrowed upload gives the same item.
        let (quads, layers) = mesh(&one_slot(0, 1, 40));
        let copied = upload(grid, &quads, layers, IVec3::new(32, 32, 0))
            .prepare()
            .unwrap();
        assert_eq!(copied.quads(), quads.as_slice());
        let other = state.insert_prepared(copied).unwrap();
        state.take_uploads(u64::MAX, &mut Vec::new());
        let [first, second] = [0, 1].map(|index| state.items()[index]);
        assert_eq!(first.counts, second.counts);
        assert_eq!(first.cell_bounds, second.cell_bounds);
        // A refused chunk comes back unchanged, and nothing in the scene changed.
        let (extra, extra_layers) = mesh(&one_slot(0, 2, 3));
        let prepared =
            PreparedChunk::from_vec(extra.clone(), extra_layers, IVec3::ZERO, 0, grid).unwrap();
        let free = state.stats().pool_free_quads;
        let refused = state.insert_prepared(prepared.clone()).unwrap_err();
        assert_eq!(refused.error, VoxelError::TooManyDrawItems { limit: 2 });
        assert_eq!(refused.chunk, prepared);
        assert_eq!(state.stats().pool_free_quads, free);
        assert_eq!(state.stats().chunks, 2);
        let moved =
            PreparedChunk::from_vec(extra, extra_layers, IVec3::new(32, 0, 0), 0, grid).unwrap();
        let refused = state.replace_prepared(other, moved).unwrap_err();
        assert!(matches!(
            refused.error,
            VoxelError::ReplaceChangesPlacement { .. }
        ));
        assert_eq!(refused.chunk.origin(), IVec3::new(32, 0, 0));
        // Once there is room, the refused chunk goes in as it is.
        state.remove_chunk(other).unwrap();
        let id = state.insert_prepared(refused.chunk).unwrap();
        assert!(state.has_pending_upload(id).unwrap());
        // The same mesh as a replacement of a resident chunk with as many layers.
        let again = PreparedChunk::from_vec(
            mesh(&one_slot(0, 1, 5)).0,
            mesh(&one_slot(0, 1, 5)).1,
            IVec3::new(0, 32, 0),
            0,
            grid,
        )
        .unwrap();
        state.replace_prepared(state_id(&state, 0), again).unwrap();
        // Errors of the scene-independent checks come from preparing.
        let (bad, bad_layers) = mesh(&one_slot(0, 0, 2));
        assert!(matches!(
            PreparedChunk::from_vec(bad.clone(), bad_layers, IVec3::new(16, 0, 0), 0, grid),
            Err(VoxelError::MisalignedOrigin { .. })
        ));
        assert!(matches!(
            PreparedChunk::from_vec(bad, bad_layers, IVec3::ZERO, 21, grid),
            Err(VoxelError::InvalidLevel { level: 21 })
        ));
        // A refusal displays as its error.
        assert_eq!(
            RefusedChunk {
                error: VoxelError::TooManyDrawItems { limit: 2 },
                chunk: prepared,
            }
            .to_string(),
            "the draw item table is full (2 items)"
        );
    }

    /// The id of the live chunk whose slot is `index`.
    fn state_id(state: &SceneState, index: u32) -> ChunkId {
        ChunkId {
            index,
            generation: state.chunks[index as usize].generation,
        }
    }

    #[test]
    fn bad_uploads_are_errors() {
        let mut state = SceneState::new(limits());
        let grid = object(&mut state);
        let (quads, layers) = mesh(&one_slot(0, 0, 2));
        let check = |state: &mut SceneState, upload: ChunkUpload<'_>| state.insert_chunk(&upload);
        let mut bad = upload(grid, &quads, layers, IVec3::new(16, 0, 0));
        assert!(matches!(
            check(&mut state, bad),
            Err(VoxelError::MisalignedOrigin { .. })
        ));
        bad = upload(grid, &quads, layers, IVec3::new(VOXEL_LIMIT, 0, 0));
        assert!(matches!(
            check(&mut state, bad),
            Err(VoxelError::OriginOutOfRange { .. })
        ));
        bad = upload(grid, &quads[..1], layers, IVec3::ZERO);
        assert!(matches!(
            check(&mut state, bad),
            Err(VoxelError::QuadCountMismatch { .. })
        ));
        bad = upload(grid, &quads, layers, IVec3::ZERO);
        bad.level = 21;
        assert!(matches!(
            check(&mut state, bad),
            Err(VoxelError::InvalidLevel { level: 21 })
        ));
        bad = upload(ObjectId(1), &quads, layers, IVec3::ZERO);
        assert!(matches!(
            check(&mut state, bad),
            Err(VoxelError::UnknownObject { object: 1 })
        ));
        // A quad in the range of another face.
        let mut wrong = layers;
        wrong[0] = LayerCounts::from_slots([0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        bad = upload(grid, &quads, wrong, IVec3::ZERO);
        assert!(matches!(
            check(&mut state, bad),
            Err(VoxelError::QuadOnWrongFace {
                index: 0,
                face: Face::PosX,
                expected: Face::PosY
            })
        ));
        // Corrupt words.
        let corrupt = [PackedQuad { w0: 7 << 25, w1: 0 }, quads[1]];
        bad = upload(grid, &corrupt, layers, IVec3::ZERO);
        assert!(matches!(
            check(&mut state, bad),
            Err(VoxelError::InvalidQuad { index: 0, .. })
        ));
        let mut huge = layers;
        huge[1].walls[0] = MAX_WALL_RANGE_QUADS + 1;
        bad = upload(grid, &quads, huge, IVec3::ZERO);
        assert!(matches!(
            check(&mut state, bad),
            Err(VoxelError::RangeTooLarge {
                layer: 1,
                slot: 6,
                ..
            })
        ));
        // Pool and item limits.
        let mut pool_full = SceneState::new(SceneLimits {
            max_draw_items: 64,
            ..limits()
        });
        let big_grid = object(&mut pool_full);
        let (big, big_layers) = mesh(&one_slot(0, 1, 1024));
        for k in 0..16 {
            let placed = upload(big_grid, &big, big_layers, IVec3::new(32 * k, 0, 0));
            let result = pool_full.insert_chunk(&placed);
            assert!(result.is_ok(), "{k}: {result:?}");
        }
        let full =
            pool_full.insert_chunk(&upload(big_grid, &big, big_layers, IVec3::new(0, 32, 0)));
        assert!(
            matches!(
                full,
                Err(VoxelError::PoolFull {
                    quads: 1024,
                    free_quads: 0,
                    ..
                })
            ),
            "{full:?}"
        );
        assert_eq!(pool_full.stats().chunks, 16);
        assert!(matches!(
            pool_full.remove_object(big_grid),
            Err(VoxelError::ObjectInUse { chunks: 16, .. })
        ));
        let mut items_full = SceneState::new(SceneLimits {
            max_draw_items: 1,
            ..limits()
        });
        let grid = object(&mut items_full);
        let mut two_layers = [[0; 12]; 3];
        two_layers[0][0] = 1;
        two_layers[2][0] = 1;
        let (quads, layers) = mesh(&two_layers);
        assert!(matches!(
            items_full.insert_chunk(&upload(grid, &quads, layers, IVec3::ZERO)),
            Err(VoxelError::TooManyDrawItems { limit: 1 })
        ));
        // Objects.
        assert!(
            state
                .add_object(ObjectDesc {
                    bounds: IAabb::EMPTY,
                    pose: GridPose::IDENTITY
                })
                .is_err()
        );
        object(&mut state);
        assert!(matches!(
            state.add_object(ObjectDesc {
                bounds: IAabb::new(IVec3::ZERO, IVec3::ONE),
                pose: GridPose::IDENTITY,
            }),
            Err(VoxelError::TooManyObjects { limit: 2 })
        ));
    }

    /// A prepared mesh of `count` quads on the +Y range at `origin` (level 0).
    fn prepared(object: ObjectId, count: u32, origin: IVec3) -> PreparedChunk {
        let (quads, layers) = mesh(&one_slot(0, 1, count));
        PreparedChunk::from_vec(quads, layers, origin, 0, object).unwrap()
    }

    fn resident(state: &SceneState, id: ChunkId) -> bool {
        state.is_resident(id).unwrap()
    }

    #[test]
    fn a_group_lands_whole_in_one_flush_whatever_the_budget() {
        let mut state = SceneState::new(SceneLimits {
            max_draw_items: 64,
            ..limits()
        });
        let grid = object(&mut state);
        // Two resident chunks: one the group replaces, one it removes; one whose display it
        // changes.
        let kept = state
            .insert_prepared(prepared(grid, 4, IVec3::new(0, 0, 0)))
            .unwrap();
        let gone = state
            .insert_prepared(prepared(grid, 4, IVec3::new(32, 0, 0)))
            .unwrap();
        let shown = state
            .insert_prepared(prepared(grid, 4, IVec3::new(64, 0, 0)))
            .unwrap();
        state.take_uploads(u64::MAX, &mut Vec::new());
        // A streaming upload queued before the group.
        let streamed = state
            .insert_prepared(prepared(grid, 300, IVec3::new(96, 0, 0)))
            .unwrap();
        let display = ChunkDisplay {
            walls: WallMask::ALL,
            fade: Fade::ramp(FadeRole::Parent, FadeRamp::Up, 0, 1000, 250),
            debug: 7,
        };
        let ids = state
            .apply_group(UploadGroup {
                inserts: vec![
                    GroupInsert {
                        chunk: prepared(grid, 600, IVec3::new(0, 32, 0)),
                        display: ChunkDisplay {
                            walls: WallMask::from_bits(5),
                            fade: Fade::HIDDEN,
                            debug: 9,
                        },
                        up: UpMode::Face(cp_core::face::Face::PosZ),
                    },
                    GroupInsert {
                        chunk: prepared(grid, 0, IVec3::new(32, 32, 0)),
                        display: ChunkDisplay::default(),
                        up: UpMode::PerCell,
                    },
                ],
                replaces: vec![(kept, prepared(grid, 700, IVec3::new(0, 0, 0)))],
                removes: vec![gone],
                displays: vec![(shown, display)],
            })
            .unwrap();
        assert_eq!(ids.len(), 2);
        // Nothing of the group shows before the flush: not even the empty mesh.
        assert!(!resident(&state, ids[0]) && !resident(&state, ids[1]));
        assert!(resident(&state, gone));
        assert_eq!(state.stats().pending_groups, 1);
        assert_eq!(state.items().len(), 3);
        state.set_clock_ms(4321);
        // A budget of one byte: the group still lands whole, first; the streaming upload
        // waits for the next flush.
        let mut writes = Vec::new();
        let report = state.take_uploads(1, &mut writes);
        assert_eq!(report.groups, 1);
        assert_eq!(report.chunks, 3, "two inserts and a replacement");
        assert!(resident(&state, ids[0]) && resident(&state, ids[1]));
        assert!(matches!(
            state.is_resident(gone),
            Err(VoxelError::UnknownChunk { .. })
        ));
        assert!(!resident(&state, streamed));
        assert_eq!(report.pending_chunks, 1);
        assert_eq!(writes.len(), 2, "the empty mesh writes nothing");
        // The display change and the insert displays are in the items.
        let item_of = |state: &SceneState, origin: [i32; 3]| {
            *state
                .items()
                .iter()
                .find(|item| item.origin == origin)
                .unwrap()
        };
        let changed = item_of(&state, [64, 0, 0]);
        assert_eq!(changed.walls(), WallMask::ALL);
        assert_eq!(changed.fade(), display.fade);
        assert_eq!(changed.debug_byte(), 7);
        let inserted = item_of(&state, [0, 32, 0]);
        assert_eq!(inserted.fade(), Fade::HIDDEN);
        assert_eq!(inserted.walls(), WallMask::from_bits(5));
        assert_eq!(inserted.up_mode(), UpMode::Face(cp_core::face::Face::PosZ));
        assert_eq!(inserted.debug_byte(), 9);
        assert_eq!(inserted.resident_since_ms(), 4321);
        assert_eq!(item_of(&state, [0, 0, 0]).quad_count(), 700);
        // The next flush takes the streaming upload.
        let report = state.take_uploads(1, &mut Vec::new());
        assert_eq!((report.chunks, report.groups), (1, 0));
        assert!(resident(&state, streamed));
        assert_eq!(state.stats().pending_items, 0);
    }

    #[test]
    fn display_changes_take_effect_in_call_order_around_a_pending_group() {
        // cp-stream applies an edit group and, later in the same update, sets the displays of
        // chunks the group names (reversals, starts, wall updates); the flush that completes
        // the group must not undo those later calls (docs/STREAMING.md §3.4, §6.5).
        let mut state = SceneState::new(SceneLimits {
            max_draw_items: 64,
            ..limits()
        });
        let grid = object(&mut state);
        let ids: Vec<ChunkId> = (0..7)
            .map(|k| {
                state
                    .insert_prepared(prepared(grid, 4, IVec3::new(32 * k, 0, 0)))
                    .unwrap()
            })
            .collect();
        state.take_uploads(u64::MAX, &mut Vec::new());
        let display = |walls: u8, level: u8, debug: u8| ChunkDisplay {
            walls: WallMask::from_bits(walls),
            fade: Fade::level(FadeRole::Child, level),
            debug,
        };
        let group = |displays: Vec<(ChunkId, ChunkDisplay)>, removes: Vec<ChunkId>| UploadGroup {
            displays,
            removes,
            ..UploadGroup::default()
        };
        // 0: a whole display after the group's. 1: single fields after it; the others keep
        // the group's. 2: a display before the group: the group's comes later and wins.
        // 4: named twice by the group, then a fade. 5: removed by the group after a direct
        // change. 6: not named; a direct change only.
        state.set_display(ids[2], display(7, 9, 1)).unwrap();
        state
            .apply_group(group(
                vec![
                    (ids[0], display(1, 4, 10)),
                    (ids[1], display(3, 5, 11)),
                    (ids[2], display(8, 10, 2)),
                    (ids[3], display(9, 11, 3)),
                    (ids[4], display(11, 1, 5)),
                    (ids[4], display(12, 2, 6)),
                ],
                vec![ids[5]],
            ))
            .unwrap();
        state.set_display(ids[0], display(2, 8, 20)).unwrap();
        state.set_wall_mask(ids[1], WallMask::from_bits(6)).unwrap();
        state.set_debug_byte(ids[1], 33).unwrap();
        // 3: a fade between two groups that name it: the later group wins.
        state
            .set_fade(ids[3], Fade::level(FadeRole::Parent, 12))
            .unwrap();
        state
            .apply_group(group(vec![(ids[3], display(10, 13, 4))], Vec::new()))
            .unwrap();
        state
            .set_fade(ids[4], Fade::level(FadeRole::Child, 14))
            .unwrap();
        state.set_display(ids[5], display(5, 5, 5)).unwrap();
        state.set_display(ids[6], display(4, 6, 8)).unwrap();
        // Direct changes show at once in the items (the flush writes them).
        let item_of = |state: &SceneState, k: i32| {
            *state
                .items()
                .iter()
                .find(|item| item.origin == [32 * k, 0, 0])
                .unwrap()
        };
        assert_eq!(item_of(&state, 0).debug_byte(), 20);
        let report = state.take_uploads(u64::MAX, &mut Vec::new());
        assert_eq!(report.groups, 2);
        let shown = |state: &SceneState, k: i32| {
            let item = item_of(state, k);
            (item.walls(), item.fade(), item.debug_byte())
        };
        let expected = |walls: u8, level: u8, debug: u8| {
            (
                WallMask::from_bits(walls),
                Fade::level(FadeRole::Child, level),
                debug,
            )
        };
        assert_eq!(
            shown(&state, 0),
            expected(2, 8, 20),
            "a later whole display"
        );
        assert_eq!(shown(&state, 1), expected(6, 5, 33), "later single fields");
        assert_eq!(shown(&state, 2), expected(8, 10, 2), "an earlier display");
        assert_eq!(
            shown(&state, 3),
            expected(10, 13, 4),
            "the later of two groups"
        );
        assert_eq!(
            shown(&state, 4),
            expected(12, 14, 6),
            "named twice, then a fade"
        );
        assert!(matches!(
            state.is_resident(ids[5]),
            Err(VoxelError::UnknownChunk { .. })
        ));
        assert_eq!(
            shown(&state, 6),
            expected(4, 6, 8),
            "a chunk no group names"
        );
        // Nothing is left staged: later flushes and changes behave as without groups.
        state.set_debug_byte(ids[0], 1).unwrap();
        state.take_uploads(u64::MAX, &mut Vec::new());
        assert_eq!(shown(&state, 0), expected(2, 8, 1));
        assert!(
            state
                .chunks
                .iter()
                .filter_map(|slot| slot.chunk.as_ref())
                .all(|chunk| chunk.staged.is_none())
        );
        assert_eq!(state.draw_bounds(), recomputed_bounds(&state));
    }

    #[test]
    fn a_refused_group_changes_nothing_and_comes_back() {
        let mut state = SceneState::new(SceneLimits {
            max_draw_items: 3,
            ..limits()
        });
        let grid = object(&mut state);
        let a = state
            .insert_prepared(prepared(grid, 4, IVec3::ZERO))
            .unwrap();
        state.take_uploads(u64::MAX, &mut Vec::new());
        // A queued replacement that a refused group must not drop.
        state
            .replace_prepared(a, prepared(grid, 8, IVec3::ZERO))
            .unwrap();
        let before = state.stats();
        let group = UploadGroup {
            inserts: (0..3)
                .map(|k| GroupInsert {
                    chunk: prepared(grid, 4, IVec3::new(32 * (k + 1), 0, 0)),
                    display: ChunkDisplay::default(),
                    up: UpMode::Legacy,
                })
                .collect(),
            ..UploadGroup::default()
        };
        let refused = state.apply_group(group.clone()).unwrap_err();
        assert_eq!(refused.error, VoxelError::TooManyDrawItems { limit: 3 });
        assert_eq!(*refused.group, group);
        assert_eq!(state.stats(), before);
        assert!(state.has_pending_upload(a).unwrap());
        // The pool: a group whose meshes do not fit together gives every range back.
        let mut small = SceneState::new(SceneLimits {
            pool_quads: 4 * u64::from(POOL_UNIT_QUADS),
            max_draw_items: 64,
            max_objects: 1,
        });
        let grid = object(&mut small);
        let big = UploadGroup {
            inserts: (0..3)
                .map(|k| GroupInsert {
                    chunk: prepared(grid, 500, IVec3::new(32 * k, 0, 0)),
                    display: ChunkDisplay::default(),
                    up: UpMode::Legacy,
                })
                .collect(),
            ..UploadGroup::default()
        };
        let free = small.stats().pool_free_quads;
        let refused = small.apply_group(big).unwrap_err();
        assert!(matches!(refused.error, VoxelError::PoolFull { .. }));
        assert_eq!(small.stats().pool_free_quads, free);
        assert_eq!(small.stats().chunks, 0);
        // Unknown chunks and double replacements are refused before anything is reserved.
        let mut state = SceneState::new(limits());
        let grid = object(&mut state);
        let a = state
            .insert_prepared(prepared(grid, 4, IVec3::ZERO))
            .unwrap();
        let twice = UploadGroup {
            replaces: vec![
                (a, prepared(grid, 4, IVec3::ZERO)),
                (a, prepared(grid, 5, IVec3::ZERO)),
            ],
            ..UploadGroup::default()
        };
        assert!(matches!(
            state.apply_group(twice).unwrap_err().error,
            VoxelError::InvalidGroup { .. }
        ));
        state.remove_chunk(a).unwrap();
        let stale = UploadGroup {
            removes: vec![a],
            ..UploadGroup::default()
        };
        assert!(matches!(
            state.apply_group(stale).unwrap_err().error,
            VoxelError::UnknownChunk { .. }
        ));
    }

    #[test]
    fn the_interactive_lane_is_served_first() {
        let mut state = SceneState::new(SceneLimits {
            max_draw_items: 64,
            ..limits()
        });
        let grid = object(&mut state);
        let streamed: Vec<ChunkId> = (0..3)
            .map(|k| {
                state
                    .insert_prepared(prepared(grid, 10, IVec3::new(32 * k, 0, 0)))
                    .unwrap()
            })
            .collect();
        let edit = state
            .insert_prepared_in(prepared(grid, 10, IVec3::new(0, 32, 0)), Lane::Interactive)
            .unwrap();
        // One mesh per flush: the interactive one first, then the streaming ones in order.
        state.take_uploads(1, &mut Vec::new());
        assert!(resident(&state, edit));
        assert!(streamed.iter().all(|&id| !resident(&state, id)));
        for (k, &id) in streamed.iter().enumerate() {
            state.take_uploads(1, &mut Vec::new());
            assert!(resident(&state, id), "{k}");
        }
        // A superseded interactive upload is skipped, not completed twice.
        let again = state
            .insert_prepared_in(prepared(grid, 10, IVec3::new(32, 32, 0)), Lane::Interactive)
            .unwrap();
        state
            .replace_prepared(again, prepared(grid, 20, IVec3::new(32, 32, 0)))
            .unwrap();
        let report = state.take_uploads(u64::MAX, &mut Vec::new());
        assert_eq!(report.chunks, 1);
        assert_eq!(
            state
                .items()
                .iter()
                .find(|item| item.origin == [32, 32, 0])
                .unwrap()
                .quad_count(),
            20
        );
    }

    #[test]
    fn dirty_runs_close_together_are_written_as_one() {
        let mut state = SceneState::new(SceneLimits {
            pool_quads: 128 * u64::from(POOL_UNIT_QUADS),
            max_draw_items: 256,
            max_objects: 1,
        });
        let grid = object(&mut state);
        let ids: Vec<ChunkId> = (0..100)
            .map(|k| {
                state
                    .insert_prepared(prepared(grid, 1, IVec3::new(32 * k, 0, 0)))
                    .unwrap()
            })
            .collect();
        state.take_uploads(u64::MAX, &mut Vec::new());
        assert_eq!(state.take_dirty_items(), vec![0..100]);
        // Items 3, 10 (gap of 6), 40 (gap of 29), 57 (gap of 16) and 75 (gap of 17).
        for k in [3, 10, 40, 57, 75] {
            state.set_debug_byte(ids[k], 1).unwrap();
        }
        assert_eq!(state.take_dirty_items(), vec![3..11, 40..58, 75..76]);
        // Item indices follow the chunk order here; the merged ranges only add clean items.
        assert!(state.take_dirty_items().is_empty());
        state.set_up_mode(ids[99], UpMode::PerCell).unwrap();
        assert_eq!(state.take_dirty_items(), vec![99..100]);
        assert_eq!(state.items()[99].up_mode(), UpMode::PerCell);
    }

    #[test]
    fn meshes_record_the_clock_when_they_become_resident() {
        let mut state = SceneState::new(limits());
        let grid = object(&mut state);
        state.set_clock_ms(100);
        let a = state
            .insert_prepared(prepared(grid, 1, IVec3::ZERO))
            .unwrap();
        state.set_clock_ms(250);
        state.take_uploads(u64::MAX, &mut Vec::new());
        assert_eq!(state.items()[0].resident_since_ms(), 250);
        // A display change keeps the time; a replacement records its own.
        state.set_clock_ms(900);
        state.set_fade(a, Fade::new(0.5, false)).unwrap();
        assert_eq!(state.items()[0].resident_since_ms(), 250);
        state
            .replace_prepared(a, prepared(grid, 2, IVec3::ZERO))
            .unwrap();
        state.take_uploads(u64::MAX, &mut Vec::new());
        assert_eq!(state.items()[0].resident_since_ms(), 900);
        assert_eq!(state.items()[0].fade(), Fade::new(0.5, false));
        // The lattice centre of an object.
        state.set_object_lattice_centre(grid, 1365).unwrap();
        assert_eq!(state.object(grid).unwrap().lattice_centre, 1365);
        assert!(state.set_object_lattice_centre(ObjectId(7), 1).is_err());
    }
}
