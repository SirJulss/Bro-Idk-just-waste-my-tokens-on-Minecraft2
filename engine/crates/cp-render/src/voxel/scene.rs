//! The voxel scene on the GPU: the quad pool, the draw item table and the object table
//! (contract §5.3 "Data on the GPU"), and the types its callers use.
//!
//! cp-app (and later cp-stream) turns every chunk mesh of cp-mesh into a [`ChunkUpload`] and
//! hands it to [`VoxelScene::insert_chunk`]. The upload is checked and queued; the renderer
//! copies queued meshes into the pool at the start of each frame within the upload budget, and
//! a chunk is drawn from the frame its mesh arrived in. Replacing a mesh keeps the old one
//! drawn until the new one is in the pool, so no chunk disappears for a frame.
//!
//! The checks cost about 10 ns per quad. Streaming moves them off the frame thread: the meshing
//! worker turns its mesh into a [`PreparedChunk`] (which owns the quads and is `Send`), and the
//! frame thread hands that to [`VoxelScene::insert_prepared`] or
//! [`VoxelScene::replace_prepared`], which only reserve space and queue it, without a copy.

use std::ops::Range;
use std::time::Instant;

use cp_core::face::Face;
use cp_core::frames::RelativeTransform;
use cp_core::math::{DVec3, IAabb, IVec3};
use cp_core::quad::{PackedQuad, QuadError};
use thiserror::Error;

use super::camera::{FrameCamera, GridPose, compose_object};
use super::layout::{
    Fade, GpuDrawItem, GpuObject, MESH_LAYERS, POOL_UNIT_QUADS, QUAD_BYTES, RANGES_PER_LAYER,
    UpMode, WallMask,
};
use super::state::{PreparedMesh, QuadWrite, SceneState, prepare_mesh};
use crate::error::RenderError;
use crate::gpu::GpuContext;
use crate::scope::capture;

#[cfg(feature = "ray-query")]
pub(super) mod rays;

/// The upload queue a mesh waits in (docs/STREAMING.md §6.5). Every flush serves the
/// interactive lane before the streaming lane; groups ([`VoxelScene::apply_group`]) come
/// before both and always complete in the next flush.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Lane {
    /// What the player waits for (edits): uploaded before the streaming lane.
    Interactive,
    /// Streamed meshes: [`VoxelScene::insert_prepared`] and every replacement.
    #[default]
    Streaming,
}

/// How a chunk is drawn: its wall mask, its fade and the debug byte of the LodLag view
/// (docs/STREAMING.md §6.10; 0 unless that view is on).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ChunkDisplay {
    /// Faces whose wall ranges are drawn.
    pub walls: WallMask,
    /// The fade.
    pub fade: Fade,
    /// The LodLag heat byte.
    pub debug: u8,
}

/// A chunk inserted by a group: its prepared mesh, its display and its up mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupInsert {
    /// The mesh.
    pub chunk: PreparedChunk,
    /// Walls, fade and debug byte the chunk starts with.
    pub display: ChunkDisplay,
    /// The chunk's up mode.
    pub up: UpMode,
}

/// Scene changes that become visible together (docs/STREAMING.md §6.5): applied by
/// [`VoxelScene::apply_group`] with every reservation or none, uploaded in one flush whatever
/// the budget, its removes and display changes taking effect in that flush.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UploadGroup {
    /// New chunks.
    pub inserts: Vec<GroupInsert>,
    /// New meshes of existing chunks (same object, origin and level; each chunk at most once).
    pub replaces: Vec<(ChunkId, PreparedChunk)>,
    /// Chunks removed in the flush that completes the group.
    pub removes: Vec<ChunkId>,
    /// Display changes applied in that flush, after the uploads. A chunk named twice takes the
    /// later display. Display changes of the same chunk made directly
    /// ([`VoxelScene::set_display`], [`VoxelScene::set_wall_mask`], [`VoxelScene::set_fade`],
    /// [`VoxelScene::set_debug_byte`]) after [`VoxelScene::apply_group`] and before that flush
    /// come later and win: the flush applies the group's display with them on top.
    pub displays: Vec<(ChunkId, ChunkDisplay)>,
}

/// An [`UploadGroup`] the scene refused, given back unchanged; nothing in the scene changed.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("{error}")]
pub struct RefusedGroup {
    /// Why it was refused.
    pub error: VoxelError,
    /// The group (boxed, so that a refusal stays small).
    pub group: Box<UploadGroup>,
}

/// A grid that is drawn (a body or a construct), by its slot in the object table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectId(pub(crate) u32);

impl ObjectId {
    /// Index in the object table (the `object` field of the draw items).
    #[must_use]
    pub fn index(self) -> u32 {
        self.0
    }
}

/// A chunk of the scene. Ids of removed chunks are never valid again (the slot's generation
/// changes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChunkId {
    pub(crate) index: u32,
    pub(crate) generation: u32,
}

impl ChunkId {
    /// Slot of the chunk.
    #[must_use]
    pub fn index(self) -> u32 {
        self.index
    }

    /// Generation of the slot when the chunk was inserted.
    #[must_use]
    pub fn generation(self) -> u32 {
        self.generation
    }
}

/// A grid to draw: its voxel bounds (half-open, grid-local, inside the voxel limit; they
/// decide the anchor and should contain every chunk of the grid) and its pose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectDesc {
    /// Voxels the grid can contain.
    pub bounds: IAabb,
    /// Where the grid lies in the camera's reference frame.
    pub pose: GridPose,
}

/// Quads per range slot of one mesh layer: the six regular face ranges and the six wall ranges,
/// each in the storage order `+X, +Y, +Z, -X, -Y, -Z` (contract §5.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LayerCounts {
    /// Regular quads per face, storage order.
    pub regular: [u32; 6],
    /// Wall quads per face, storage order.
    pub walls: [u32; 6],
}

impl LayerCounts {
    /// A layer without quads.
    pub const EMPTY: Self = Self {
        regular: [0; 6],
        walls: [0; 6],
    };

    /// The counts of the twelve slots of cp-mesh's `LayerRanges::counts` (regular slots
    /// `0..6`, wall slots `6..12`).
    #[must_use]
    pub fn from_slots(slots: [u32; RANGES_PER_LAYER]) -> Self {
        let mut counts = Self::EMPTY;
        counts.regular.copy_from_slice(&slots[..6]);
        counts.walls.copy_from_slice(&slots[6..]);
        counts
    }

    /// The twelve slots.
    #[must_use]
    pub fn slots(&self) -> [u32; RANGES_PER_LAYER] {
        let mut slots = [0; RANGES_PER_LAYER];
        slots[..6].copy_from_slice(&self.regular);
        slots[6..].copy_from_slice(&self.walls);
        slots
    }

    /// Quads of the layer.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.regular
            .iter()
            .chain(&self.walls)
            .map(|&count| u64::from(count))
            .sum()
    }
}

/// The mesh of one chunk in the layout of cp-mesh (contract §5.2), with its place.
///
/// `quads` holds the layers in storage order (opaque, cutout, fluid) without gaps, each layer
/// its twelve ranges in slot order without gaps, so `layers` alone locates every range. Quads
/// inside a range lie on the range's face. `origin` is the chunk's min corner in level-0
/// voxels of the grid, a multiple of `32 << level` per axis.
#[derive(Clone, Copy, Debug)]
pub struct ChunkUpload<'a> {
    /// Every quad of the chunk.
    pub quads: &'a [PackedQuad],
    /// Range counts per layer, indexed by [`MeshLayer::index`](super::MeshLayer::index).
    pub layers: [LayerCounts; MESH_LAYERS],
    /// Min corner, level-0 voxels.
    pub origin: IVec3,
    /// LOD level, `0..=20`; cells are `2^level` m.
    pub level: u8,
    /// The grid the chunk belongs to.
    pub object: ObjectId,
}

impl ChunkUpload<'_> {
    /// Checks the upload and copies it into a [`PreparedChunk`]; runs on any thread.
    ///
    /// # Errors
    /// Those of [`PreparedChunk::from_vec`].
    pub fn prepare(&self) -> Result<PreparedChunk, VoxelError> {
        let mesh = prepare_mesh(self.quads, &self.layers, self.origin, self.level)?;
        Ok(PreparedChunk {
            quads: self.quads.to_vec(),
            mesh: Box::new(mesh),
            origin: self.origin,
            level: self.level,
            object: self.object,
        })
    }
}

/// A chunk mesh that passed every check that does not depend on the scene (LOD level, origin,
/// range counts, quad words and faces), with its quads owned and its layers located and
/// bounded. It is `Send`: the meshing worker builds it ([`PreparedChunk::from_vec`],
/// [`ChunkUpload::prepare`]) and the frame thread hands it to
/// [`VoxelScene::insert_prepared`] or [`VoxelScene::replace_prepared`], which then only check
/// the object, reserve pool and item space and queue the quads without copying them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedChunk {
    pub(crate) quads: Vec<PackedQuad>,
    /// Boxed so that a [`RefusedChunk`] stays small.
    pub(crate) mesh: Box<PreparedMesh>,
    pub(crate) origin: IVec3,
    pub(crate) level: u8,
    pub(crate) object: ObjectId,
}

impl PreparedChunk {
    /// Checks a chunk mesh given in the layout of [`ChunkUpload`] (layers in storage order,
    /// twelve ranges each, every quad on its range's face; origin a multiple of `32 << level`
    /// level-0 voxels per axis) and keeps `quads` without copying them.
    ///
    /// # Errors
    /// [`VoxelError::InvalidLevel`], [`VoxelError::MisalignedOrigin`],
    /// [`VoxelError::OriginOutOfRange`], [`VoxelError::RangeTooLarge`],
    /// [`VoxelError::QuadCountMismatch`], [`VoxelError::InvalidQuad`],
    /// [`VoxelError::QuadOnWrongFace`].
    pub fn from_vec(
        quads: Vec<PackedQuad>,
        layers: [LayerCounts; MESH_LAYERS],
        origin: IVec3,
        level: u8,
        object: ObjectId,
    ) -> Result<Self, VoxelError> {
        let mesh = prepare_mesh(&quads, &layers, origin, level)?;
        Ok(Self {
            quads,
            mesh: Box::new(mesh),
            origin,
            level,
            object,
        })
    }

    /// The grid the chunk belongs to.
    #[must_use]
    pub fn object(&self) -> ObjectId {
        self.object
    }

    /// Min corner, level-0 voxels.
    #[must_use]
    pub fn origin(&self) -> IVec3 {
        self.origin
    }

    /// LOD level, `0..=20`.
    #[must_use]
    pub fn level(&self) -> u8 {
        self.level
    }

    /// Every quad of the chunk, in upload order.
    #[must_use]
    pub fn quads(&self) -> &[PackedQuad] {
        &self.quads
    }
}

/// A [`PreparedChunk`] the scene refused, given back unchanged so that it can be tried again.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("{error}")]
pub struct RefusedChunk {
    /// Why it was refused.
    pub error: VoxelError,
    /// The chunk.
    pub chunk: PreparedChunk,
}

/// Limits of a scene, fixed at creation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneLimits {
    /// Quads of the pool, a positive multiple of [`POOL_UNIT_QUADS`].
    pub pool_quads: u64,
    /// Draw items (chunk layers) at once.
    pub max_draw_items: u32,
    /// Objects at once.
    pub max_objects: u32,
}

/// What a scene holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SceneStats {
    /// Live objects.
    pub objects: u32,
    /// Live chunks.
    pub chunks: u32,
    /// Chunks whose mesh is in the pool (drawn).
    pub resident_chunks: u32,
    /// Draw items (non-empty layers of resident chunks).
    pub draw_items: u32,
    /// Quads the pool holds.
    pub pool_quads: u64,
    /// Quads not allocated.
    pub pool_free_quads: u64,
    /// Quads of the largest free range.
    pub pool_largest_free_quads: u64,
    /// Meshes waiting for upload.
    pub pending_chunks: u32,
    /// Bytes waiting for upload.
    pub pending_bytes: u64,
    /// Groups waiting for the next flush.
    pub pending_groups: u32,
    /// Draw item slots reserved by the meshes waiting for upload.
    pub pending_items: u32,
}

/// The uploads of one call of [`VoxelScene::flush_uploads`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UploadReport {
    /// Meshes copied into the pool.
    pub chunks: u32,
    /// Bytes of quads copied.
    pub bytes: u64,
    /// Meshes still waiting.
    pub pending_chunks: u32,
    /// Bytes still waiting.
    pub pending_bytes: u64,
    /// Groups completed.
    pub groups: u32,
}

/// What the last flush wrote and how long it took on the CPU (docs/STREAMING.md §6.11).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FlushCost {
    /// CPU time of the flush and the item writes, milliseconds.
    pub upload_ms: f64,
    /// Bytes of draw items written.
    pub item_write_bytes: u64,
    /// `write_buffer` calls for draw items.
    pub item_writes: u32,
}

/// Why a scene operation was refused. Nothing changes when an operation fails, except that a
/// [`VoxelScene::replace_chunk`] or [`VoxelScene::replace_prepared`] refused for lack of space
/// also drops a replacement queued earlier for the chunk.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum VoxelError {
    /// Radius reaches or exceeds the largest octree root extent.
    #[error("invalid land radius {radius_m} m (maximum 33554431 m)")]
    InvalidLandRadius {
        /// Rejected radius in metres.
        radius_m: u32,
    },
    /// A fractional mesh requires a land joint at its level.
    #[error("half-cell quads require a land joint on object {object} at level {level}")]
    MissingLandJoint {
        /// Grid receiving the mesh.
        object: u32,
        /// Mesh level.
        level: u8,
    },
    /// An object flag field was outside its documented range.
    #[error("invalid object {field}: {value}")]
    InvalidObjectField {
        /// Name of the field.
        field: &'static str,
        /// Rejected value.
        value: u8,
    },
    /// The object id does not name a live object.
    #[error("object {object} does not exist")]
    UnknownObject {
        /// The index of the id.
        object: u32,
    },
    /// The chunk id does not name a live chunk.
    #[error("chunk {index} (generation {generation}) does not exist")]
    UnknownChunk {
        /// Slot of the id.
        index: u32,
        /// Generation of the id.
        generation: u32,
    },
    /// An object still has chunks.
    #[error("object {object} still has {chunks} chunks")]
    ObjectInUse {
        /// The object.
        object: u32,
        /// Its chunks.
        chunks: u32,
    },
    /// Object bounds that are empty or leave the voxel limit.
    #[error("object bounds {min:?}..{max:?} are empty or leave the voxel limit")]
    InvalidBounds {
        /// Min corner.
        min: [i32; 3],
        /// Max corner (exclusive).
        max: [i32; 3],
    },
    /// Every object slot is taken.
    #[error("all {limit} object slots are in use")]
    TooManyObjects {
        /// `max_objects`.
        limit: u32,
    },
    /// The draw item table cannot take the layers of the mesh.
    #[error("the draw item table is full ({limit} items)")]
    TooManyDrawItems {
        /// `max_draw_items`.
        limit: u32,
    },
    /// No free pool range is large enough.
    #[error(
        "the quad pool cannot fit {quads} quads ({free_quads} quads free, the largest free range \
         holds {largest_quads})"
    )]
    PoolFull {
        /// Quads of the mesh.
        quads: u64,
        /// Free quads in total.
        free_quads: u64,
        /// Quads of the largest free range.
        largest_quads: u64,
    },
    /// A LOD level above 20.
    #[error("LOD level {level} is above the maximum of 20")]
    InvalidLevel {
        /// The level.
        level: u8,
    },
    /// An origin that is not a multiple of the chunk extent.
    #[error("chunk origin {origin:?} is not a multiple of the level-{level} chunk extent")]
    MisalignedOrigin {
        /// The origin.
        origin: [i32; 3],
        /// The level.
        level: u8,
    },
    /// A chunk that reaches outside the voxel limit.
    #[error("the level-{level} chunk at {origin:?} leaves the voxel limit")]
    OriginOutOfRange {
        /// The origin.
        origin: [i32; 3],
        /// The level.
        level: u8,
    },
    /// More quads in a range than a chunk can have.
    #[error("layer {layer} range slot {slot} has {count} quads, more than the {limit} of a chunk")]
    RangeTooLarge {
        /// Layer index.
        layer: u8,
        /// Range slot `0..12`.
        slot: u8,
        /// Its count.
        count: u32,
        /// The most a chunk can have there.
        limit: u32,
    },
    /// The counts do not add up to the quads given.
    #[error("the range counts add up to {counted} quads, but {given} quads were given")]
    QuadCountMismatch {
        /// Sum of the counts.
        counted: u64,
        /// Length of `quads`.
        given: u64,
    },
    /// A quad whose words are not a valid packed quad.
    #[error("quad {index} is invalid: {error}")]
    InvalidQuad {
        /// Index in `quads`.
        index: u32,
        /// What is wrong.
        error: QuadError,
    },
    /// A quad in the range of another face.
    #[error("quad {index} lies on face {face:?} but is in a range of face {expected:?}")]
    QuadOnWrongFace {
        /// Index in `quads`.
        index: u32,
        /// Its face.
        face: Face,
        /// The range's face.
        expected: Face,
    },
    /// A replacement that would move the chunk to another object, origin or level.
    #[error(
        "chunk {index} (generation {generation}): a replacement mesh must keep the object, origin \
         and level"
    )]
    ReplaceChangesPlacement {
        /// Slot of the chunk.
        index: u32,
        /// Its generation.
        generation: u32,
    },
    /// A renderer configuration the device or the format cannot hold.
    #[error("invalid voxel renderer configuration: {reason}")]
    InvalidConfig {
        /// What is wrong.
        reason: &'static str,
    },
    /// A ground map outside its documented ranges.
    #[error("invalid ground map: {reason}")]
    InvalidGroundMap {
        /// What is wrong.
        reason: &'static str,
    },
    /// An upload group that cannot be applied as given.
    #[error("invalid upload group: {reason}")]
    InvalidGroup {
        /// What is wrong.
        reason: &'static str,
    },
}

/// The scene's buffers on the GPU and its bookkeeping. Owned by the
/// [`VoxelRenderer`](super::VoxelRenderer), which binds the buffers once.
#[derive(Debug)]
pub struct VoxelScene {
    /// Only the opted-in device keeps upload vectors after writing the pool.
    #[cfg(feature = "ray-query")]
    retain_rays: bool,
    /// H-F2 enables the stored light slots when a universe lighting table is bound.
    pub(super) universe_lighting: bool,
    pub(super) fringe: Option<super::fringe::Volume>,
    state: SceneState,
    pool: wgpu::Buffer,
    items: wgpu::Buffer,
    objects: wgpu::Buffer,
    objects_cpu: Vec<GpuObject>,
    upload_budget: u64,
    writes: Vec<QuadWrite>,
    /// What the last flush and item write cost.
    cost: FlushCost,
}

impl VoxelScene {
    /// Creates the buffers for `limits`, which the renderer has checked against the device.
    pub(crate) fn new(
        gpu: &GpuContext,
        limits: SceneLimits,
        upload_budget: u64,
    ) -> Result<Self, RenderError> {
        let (pool, items, objects) = capture(gpu, "voxel scene buffers", |device| {
            let storage = |label: &str, size: u64| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size,
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_DST
                        | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                })
            };
            (
                storage("voxel quad pool", limits.pool_quads * QUAD_BYTES),
                storage(
                    "voxel draw items",
                    u64::from(limits.max_draw_items) * size_of::<GpuDrawItem>() as u64,
                ),
                storage(
                    "voxel objects",
                    u64::from(limits.max_objects) * size_of::<GpuObject>() as u64,
                ),
            )
        })?;
        Ok(Self {
            #[cfg(feature = "ray-query")]
            retain_rays: gpu
                .device
                .features()
                .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY),
            state: SceneState::new(limits),
            fringe: None,
            pool,
            items,
            objects,
            objects_cpu: Vec::new(),
            universe_lighting: false,
            upload_budget,
            writes: Vec::new(),
            cost: FlushCost::default(),
        })
    }

    pub(super) fn init_fringe(&mut self, gpu: &GpuContext) -> Result<(), RenderError> {
        self.fringe = Some(capture(gpu, "terrain surface materials", |device| {
            super::fringe::Volume::new(device)
        })?);
        self.state.fringe = Some(Default::default());
        Ok(())
    }

    pub(super) fn update_fringe(&mut self, gpu: &GpuContext, eye: DVec3, enabled: bool) {
        if let Some(volume) = &mut self.fringe {
            volume.update(&gpu.queue, &self.state, eye, enabled);
        }
    }

    /// Sets the frame clock (ms) that meshes completing from now on record as their
    /// resident-since time (the renderer does this with [`super::VoxelRenderer::set_clock_ms`]).
    pub(crate) fn set_clock_ms(&mut self, clock_ms: u32) {
        self.state.set_clock_ms(clock_ms);
    }

    /// The limits of the scene.
    pub fn limits(&self) -> SceneLimits {
        *self.state.limits()
    }

    /// Adds a grid.
    ///
    /// # Errors
    /// [`VoxelError::InvalidBounds`], [`VoxelError::TooManyObjects`].
    pub fn add_object(&mut self, desc: ObjectDesc) -> Result<ObjectId, VoxelError> {
        self.state.add_object(desc)
    }

    /// Moves a grid (a construct, or every body when the reference frame moves); takes effect
    /// in the next frame, and the frame after it uses this pose for its previous matrix.
    ///
    /// # Errors
    /// [`VoxelError::UnknownObject`].
    pub fn set_object_pose(&mut self, id: ObjectId, pose: GridPose) -> Result<(), VoxelError> {
        self.state.set_object_pose(id, pose)
    }

    /// The description of a grid.
    ///
    /// # Errors
    /// [`VoxelError::UnknownObject`].
    pub fn object(&self, id: ObjectId) -> Result<ObjectDesc, VoxelError> {
        Ok(self.state.object(id)?.desc)
    }

    /// Selects a universe light slot (0–15). Inactive lighting uses slot zero.
    pub fn set_object_light(&mut self, object: ObjectId, slot: u8) -> Result<(), VoxelError> {
        self.state.set_object_light(object, slot)
    }

    /// Keeps the first `level` of the 16 Bayer thresholds, intersected with each item's fade.
    pub fn set_object_fade(&mut self, object: ObjectId, level: u8) -> Result<(), VoxelError> {
        self.state.set_object_fade(object, level)
    }

    /// Marks a grid whose previous pose must contribute to temporal reprojection.
    pub fn set_object_moving(&mut self, object: ObjectId, moving: bool) -> Result<(), VoxelError> {
        let entry = self.state.object_mut(object)?;
        entry.flags = (entry.flags & !(1 << 4)) | (u32::from(moving) << 4);
        Ok(())
    }

    /// Marks a body whose distant water is covered (UNIVERSUM.md L29): the tops of its coarse
    /// water, which the vertex shader lowers to the sea level, stay visible to an eye between the
    /// sea level and their lattice plane. Off by default: the cull goes by the lattice planes, as
    /// in the frozen E3 images.
    pub fn set_object_covered_sea(
        &mut self,
        object: ObjectId,
        covered: bool,
    ) -> Result<(), VoxelError> {
        let entry = self.state.object_mut(object)?;
        entry.flags = (entry.flags & !(1 << 5)) | (u32::from(covered) << 5);
        Ok(())
    }

    /// Aligns the shared land and sea planes to the cube datum on all axes. Zero selects
    /// legacy geometry. Set this before adding chunks, including on a moving body.
    ///
    /// # Errors
    /// Unknown grid, radius outside the octree or changing a grid with resident chunks.
    pub fn set_object_land_radius(
        &mut self,
        object: ObjectId,
        radius_m: u32,
    ) -> Result<(), VoxelError> {
        self.set_object_land_joint(object, radius_m, 0..=cp_core::coords::MAX_LOD_LEVEL)
    }

    /// Aligns the datum only at the given levels. Wet grids use every level up to the
    /// root and dry grids use the range covered by their render source.
    ///
    /// # Errors
    /// As for [`Self::set_object_land_radius`].
    pub fn set_object_land_joint(
        &mut self,
        object: ObjectId,
        radius_m: u32,
        levels: std::ops::RangeInclusive<u8>,
    ) -> Result<(), VoxelError> {
        self.state.set_object_land_joint(object, radius_m, levels)
    }

    /// Selects the grid's set of six face ground maps (0–15). Set zero is the frame default.
    pub fn set_object_ground_maps(&mut self, object: ObjectId, set: u8) -> Result<(), VoxelError> {
        let entry = self.state.object_mut(object)?;
        if set >= 16 {
            return Err(VoxelError::InvalidObjectField {
                field: "ground map set",
                value: set,
            });
        }
        entry.flags = (entry.flags & !(15 << 16)) | (u32::from(set) << 16);
        Ok(())
    }

    /// Draws the planes above the negative faces of a grid's far levels mirrored from the positive
    /// faces (UNIVERSUM.md L29): on the levels 8 to `through` every plane at or below
    /// `-256 * limit_cells` m on an axis moves `(2 * o) mod cell` m towards the lattice centre
    /// `o`. The meshes must come from a source that fills its cells for these planes. `None`
    /// (the default) draws every plane in its place.
    pub fn set_object_far_mirror(
        &mut self,
        object: ObjectId,
        mirror: Option<(u8, u8)>,
    ) -> Result<(), VoxelError> {
        let entry = self.state.object_mut(object)?;
        let (limit_cells, through) = mirror.unwrap_or((0, 0));
        if through > 15 {
            return Err(VoxelError::InvalidObjectField {
                field: "far mirror level",
                value: through,
            });
        }
        entry.flags = (entry.flags & 0x000f_ffff)
            | (u32::from(limit_cells) << 20)
            | (u32::from(through) << 28);
        Ok(())
    }

    /// Sets the lattice centre `o` of a grid (level-0 voxels, the same on every axis; a body's
    /// `grid_offset`, 0 by default): items with a [`UpMode::Face`] or [`UpMode::PerCell`] up
    /// mode take their per-cell and per-texel patterns, their owner faces and their face
    /// ground-map coordinates relative to it (docs/STREAMING.md §6.7, §6.8). Takes effect in
    /// the next frame.
    ///
    /// # Errors
    /// [`VoxelError::UnknownObject`].
    pub fn set_object_lattice_centre(
        &mut self,
        id: ObjectId,
        centre: i32,
    ) -> Result<(), VoxelError> {
        self.state.set_object_lattice_centre(id, centre)
    }

    /// Removes a grid that has no chunks left.
    ///
    /// # Errors
    /// [`VoxelError::UnknownObject`], [`VoxelError::ObjectInUse`].
    pub fn remove_object(&mut self, id: ObjectId) -> Result<(), VoxelError> {
        self.state.remove_object(id)
    }

    /// Checks a chunk mesh, reserves its pool range and item slots (one per non-empty layer)
    /// and queues a copy of its quads. The chunk starts without walls and without fade; it is
    /// drawn once its mesh is uploaded (at once for an empty mesh). The checks run on the
    /// calling thread; [`Self::insert_prepared`] takes meshes checked elsewhere.
    ///
    /// # Errors
    /// The checks of [`VoxelError`]: unknown object, level, origin, counts, quads, and the
    /// limits of the pool and the item table.
    pub fn insert_chunk(&mut self, upload: &ChunkUpload<'_>) -> Result<ChunkId, VoxelError> {
        self.state.insert_chunk(upload)
    }

    /// [`Self::insert_chunk`] for a mesh that was checked when it was prepared: only the object
    /// is checked and space reserved, and the quads move into the queue.
    ///
    /// # Errors
    /// [`RefusedChunk`] with [`VoxelError::UnknownObject`], [`VoxelError::MissingLandJoint`],
    /// [`VoxelError::TooManyDrawItems`] or [`VoxelError::PoolFull`]. The scene is unchanged
    /// and the chunk comes back.
    pub fn insert_prepared(&mut self, chunk: PreparedChunk) -> Result<ChunkId, RefusedChunk> {
        self.state.insert_prepared(chunk)
    }

    /// [`Self::insert_prepared`] into the upload queue of `lane` (`insert_prepared` is the
    /// streaming lane): every flush completes the interactive lane's meshes first.
    ///
    /// # Errors
    /// Those of [`Self::insert_prepared`].
    pub fn insert_prepared_in(
        &mut self,
        chunk: PreparedChunk,
        lane: Lane,
    ) -> Result<ChunkId, RefusedChunk> {
        self.state.insert_prepared_in(chunk, lane)
    }

    /// Applies a group of inserts, replaces, removes and display changes that must become
    /// visible together (docs/STREAMING.md §6.5): every insert and replace gets its pool range
    /// and item slots, or nothing changes. The group's meshes are uploaded in the next flush
    /// whatever the budget, before every single upload, and its removes and display changes
    /// take effect in that same flush, after the uploads. The scene keeps the order of the
    /// calls: a direct display change of a chunk the group names, made after this call and
    /// before the flush, is not overwritten by the group's (see [`UploadGroup::displays`]).
    /// Returns the ids of the inserted chunks, in the order of `group.inserts`.
    ///
    /// # Errors
    /// [`RefusedGroup`] with [`VoxelError::UnknownObject`], [`VoxelError::UnknownChunk`],
    /// [`VoxelError::MissingLandJoint`], [`VoxelError::ReplaceChangesPlacement`],
    /// [`VoxelError::InvalidGroup`] (a chunk replaced twice), [`VoxelError::TooManyDrawItems`]
    /// or [`VoxelError::PoolFull`]. The group comes back unchanged and the scene is unchanged.
    pub fn apply_group(&mut self, group: UploadGroup) -> Result<Vec<ChunkId>, RefusedGroup> {
        self.state.apply_group(group)
    }

    /// Queues a new mesh for a chunk; the old one stays drawn until the new one is uploaded.
    /// The upload must keep the chunk's object, origin and level. Until then both meshes hold
    /// pool space, while the item table only needs room for the layers the new mesh adds.
    ///
    /// # Errors
    /// Those of [`Self::insert_chunk`], [`VoxelError::UnknownChunk`] and
    /// [`VoxelError::ReplaceChangesPlacement`].
    pub fn replace_chunk(
        &mut self,
        id: ChunkId,
        upload: &ChunkUpload<'_>,
    ) -> Result<(), VoxelError> {
        self.state.replace_chunk(id, upload)
    }

    /// [`Self::replace_chunk`] for a mesh that was checked when it was prepared.
    ///
    /// # Errors
    /// [`RefusedChunk`] with [`VoxelError::UnknownChunk`], [`VoxelError::MissingLandJoint`],
    /// [`VoxelError::ReplaceChangesPlacement`], [`VoxelError::TooManyDrawItems`] or
    /// [`VoxelError::PoolFull`]; the chunk comes back. Like a failed [`Self::replace_chunk`],
    /// a refusal for lack of space drops a replacement queued earlier for the chunk.
    pub fn replace_prepared(
        &mut self,
        id: ChunkId,
        chunk: PreparedChunk,
    ) -> Result<(), RefusedChunk> {
        self.state.replace_prepared(id, chunk)
    }

    /// Removes a chunk at once, with any upload still queued for it.
    ///
    /// # Errors
    /// [`VoxelError::UnknownChunk`].
    pub fn remove_chunk(&mut self, id: ChunkId) -> Result<(), VoxelError> {
        self.state.remove_chunk(id)
    }

    /// Sets the faces whose wall ranges are drawn (LOD borders). Stored on the chunk and baked
    /// into its items, also when its mesh is still waiting for upload. Like every display
    /// change it wins over the display of a group applied before it ([`UploadGroup::displays`]).
    ///
    /// # Errors
    /// [`VoxelError::UnknownChunk`].
    pub fn set_wall_mask(&mut self, id: ChunkId, walls: WallMask) -> Result<(), VoxelError> {
        self.state.set_wall_mask(id, walls)
    }

    /// Sets the fade of a chunk; [`Fade::FULL`] ends it. A ramp runs on the GPU with the frame
    /// clock, so a transition costs two calls per chunk (its start and its end).
    ///
    /// # Errors
    /// [`VoxelError::UnknownChunk`].
    pub fn set_fade(&mut self, id: ChunkId, fade: Fade) -> Result<(), VoxelError> {
        self.state.set_fade(id, fade)
    }

    /// Sets walls, fade and debug byte of a chunk at once (one item rebuild). It wins over the
    /// display of a group applied before it, also when that group's flush comes later
    /// ([`UploadGroup::displays`]).
    ///
    /// # Errors
    /// [`VoxelError::UnknownChunk`].
    pub fn set_display(&mut self, id: ChunkId, display: ChunkDisplay) -> Result<(), VoxelError> {
        self.state.set_display(id, display)
    }

    /// Sets the up mode of a chunk (docs/STREAMING.md §6.8); [`UpMode::Legacy`] by default.
    ///
    /// # Errors
    /// [`VoxelError::UnknownChunk`].
    pub fn set_up_mode(&mut self, id: ChunkId, up: UpMode) -> Result<(), VoxelError> {
        self.state.set_up_mode(id, up)
    }

    /// Sets the debug byte of a chunk: the LodLag heat `min(255, 64 · e_eye)` the LodLag view
    /// shows (docs/STREAMING.md §6.10); 0 by default.
    ///
    /// # Errors
    /// [`VoxelError::UnknownChunk`].
    pub fn set_debug_byte(&mut self, id: ChunkId, debug: u8) -> Result<(), VoxelError> {
        self.state.set_debug_byte(id, debug)
    }

    /// Whether the chunk's mesh is in the pool, so that it is drawn.
    ///
    /// # Errors
    /// [`VoxelError::UnknownChunk`].
    pub fn is_resident(&self, id: ChunkId) -> Result<bool, VoxelError> {
        self.state.is_resident(id)
    }

    /// Whether a mesh for the chunk waits in the upload queue (a new chunk that is not drawn
    /// yet, or a replacement while the old mesh is still drawn).
    ///
    /// # Errors
    /// [`VoxelError::UnknownChunk`].
    pub fn has_pending_upload(&self, id: ChunkId) -> Result<bool, VoxelError> {
        self.state.has_pending_upload(id)
    }

    /// What the scene holds.
    pub fn stats(&self) -> SceneStats {
        self.state.stats()
    }

    /// Bytes of quads copied into the pool per frame at most (at least one mesh per frame
    /// always goes).
    pub fn upload_budget(&self) -> u64 {
        self.upload_budget
    }

    /// Sets the per-frame upload budget in bytes.
    pub fn set_upload_budget(&mut self, bytes: u64) {
        self.upload_budget = bytes;
    }

    /// Copies queued meshes into the pool within the upload budget, oldest first, and writes
    /// the changed draw items. The renderer calls it at the start of every frame.
    pub fn flush_uploads(&mut self, gpu: &GpuContext) -> UploadReport {
        self.flush(gpu, self.upload_budget)
    }

    /// Copies every queued mesh into the pool, whatever the budget (loading screens, tests).
    pub fn flush_all_uploads(&mut self, gpu: &GpuContext) -> UploadReport {
        self.flush(gpu, u64::MAX)
    }

    fn flush(&mut self, gpu: &GpuContext, budget: u64) -> UploadReport {
        let started = Instant::now();
        self.writes.clear();
        let report = self.state.take_uploads(budget, &mut self.writes);
        for write in self.writes.drain(..) {
            gpu.queue.write_buffer(
                &self.pool,
                u64::from(write.first_quad) * QUAD_BYTES,
                bytemuck::cast_slice(&write.quads),
            );
            #[cfg(feature = "ray-query")]
            if self.retain_rays {
                self.state.retain_ray_upload(write);
            }
        }
        let (item_writes, item_write_bytes) = self.write_items(gpu);
        self.cost = FlushCost {
            upload_ms: started.elapsed().as_secs_f64() * 1.0e3,
            item_write_bytes,
            item_writes,
        };
        report
    }

    /// What the last flush ([`Self::flush_uploads`], [`Self::flush_all_uploads`]) wrote and
    /// how long it took on the CPU.
    pub fn last_flush_cost(&self) -> FlushCost {
        self.cost
    }

    /// Writes the draw items changed since the last call, nearby runs coalesced into one
    /// write; returns the number of writes and their bytes.
    pub(crate) fn write_items(&mut self, gpu: &GpuContext) -> (u32, u64) {
        let runs: Vec<Range<usize>> = self.state.take_dirty_items();
        let items = self.state.items();
        let mut bytes = 0;
        for run in &runs {
            let slice = &items[run.clone()];
            bytes += std::mem::size_of_val(slice) as u64;
            gpu.queue.write_buffer(
                &self.items,
                (run.start * size_of::<GpuDrawItem>()) as u64,
                bytemuck::cast_slice(slice),
            );
        }
        // Far fewer runs than items, which are bounded by u32.
        (runs.len() as u32, bytes)
    }

    /// Composes and writes the object table for a frame seen by `now`, with `prev` and the
    /// previous poses for the previous matrices.
    pub(crate) fn update_objects(
        &mut self,
        gpu: &GpuContext,
        now: &FrameCamera,
        prev: &FrameCamera,
    ) {
        self.objects_cpu.clear();
        for slot in self.state.object_slots() {
            self.objects_cpu.push(match slot {
                Some(entry) => GpuObject {
                    flags: if self.universe_lighting {
                        entry.flags
                    } else {
                        entry.flags & !15
                    },
                    // The bits of the i32 (docs/STREAMING.md §6.2).
                    reserved: entry.lattice_centre as u32,
                    ..compose_object(
                        &entry.desc.bounds,
                        &entry.desc.pose,
                        &entry.prev_pose,
                        now,
                        prev,
                    )
                },
                None => GpuObject::default(),
            });
        }
        if !self.objects_cpu.is_empty() {
            gpu.queue
                .write_buffer(&self.objects, 0, bytemuck::cast_slice(&self.objects_cpu));
        }
    }

    pub(super) fn rebase_previous_poses(&mut self, change: &RelativeTransform) {
        self.state.rebase_previous_poses(change);
    }

    /// Makes the current object poses the previous ones.
    pub(crate) fn commit_poses(&mut self) {
        self.state.commit_poses();
    }

    pub(crate) fn items_cpu(&self) -> &[GpuDrawItem] {
        self.state.items()
    }

    /// The chunk that draw item `index` belongs to (tests).
    #[cfg(test)]
    pub(crate) fn item_chunk(&self, index: usize) -> Option<ChunkId> {
        self.state.item_chunk(index)
    }

    /// Per draw class, the most draws the items can produce in any frame.
    pub(crate) fn draw_bounds(&self) -> [u64; 2] {
        self.state.draw_bounds()
    }

    pub(crate) fn objects_cpu(&self) -> &[GpuObject] {
        &self.objects_cpu
    }

    /// Every grid's universe light slot, voxel bounds and pose. A grid's chunks lie inside
    /// its bounds, so a body's relief lies inside the bounds of its grid (UNIVERSUM §6.6).
    pub(crate) fn light_grids(&self) -> impl Iterator<Item = (usize, IAabb, GridPose)> + '_ {
        self.state.object_slots().iter().flatten().map(|entry| {
            (
                (entry.flags & 15) as usize,
                entry.desc.bounds,
                entry.desc.pose,
            )
        })
    }

    pub(crate) fn pool_buffer(&self) -> &wgpu::Buffer {
        &self.pool
    }

    pub(crate) fn items_buffer(&self) -> &wgpu::Buffer {
        &self.items
    }

    pub(crate) fn objects_buffer(&self) -> &wgpu::Buffer {
        &self.objects
    }
}

/// Quads the pool of `pool_bytes` holds, rounded down to whole units.
pub(crate) fn pool_quads_for_bytes(pool_bytes: u64) -> u64 {
    let unit = u64::from(POOL_UNIT_QUADS);
    pool_bytes / QUAD_BYTES / unit * unit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_counts_round_trip_the_slots_of_cp_mesh() {
        let slots = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let counts = LayerCounts::from_slots(slots);
        assert_eq!(counts.regular, [1, 2, 3, 4, 5, 6]);
        assert_eq!(counts.walls, [7, 8, 9, 10, 11, 12]);
        assert_eq!(counts.slots(), slots);
        assert_eq!(counts.total(), 78);
        assert_eq!(LayerCounts::EMPTY.total(), 0);
        assert_eq!(pool_quads_for_bytes(128 << 20), 16 << 20);
        assert_eq!(pool_quads_for_bytes(2047), 0);
        assert_eq!(pool_quads_for_bytes(2048 * 3 + 5), 768);
    }

    #[test]
    fn errors_stay_small_and_readable() {
        assert!(size_of::<VoxelError>() <= 64, "{}", size_of::<VoxelError>());
        let error = VoxelError::PoolFull {
            quads: 10,
            free_quads: 5,
            largest_quads: 2,
        };
        assert_eq!(
            error.to_string(),
            "the quad pool cannot fit 10 quads (5 quads free, the largest free range holds 2)"
        );
    }
}
