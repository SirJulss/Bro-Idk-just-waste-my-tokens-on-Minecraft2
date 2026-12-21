//! The GPU data of the voxel pipeline and how it is packed (contract §5.3, "Data on the GPU").
//!
//! Every `Gpu*` struct here is the byte image of a WGSL struct in `voxel/common.wgsl`; the
//! tests at the end of this file hold the member offsets and sizes of both sides against each
//! other with `wgpu::naga`. The constants are shared with the shaders the same way (a test
//! reads them out of the WGSL source).

use bytemuck::{Pod, Zeroable};
use cp_core::coords::{CHUNK_SIZE, CHUNK_VOLUME, MAX_LOD_LEVEL};
use cp_core::face::Face;
use cp_core::math::{IVec3, Vec3};
use cp_core::quad::PackedQuad;

/// Quads per allocation unit of the quad pool; a chunk gets whole units (contract §5.3: size
/// classes of 256 quads).
pub const POOL_UNIT_QUADS: u32 = 256;

/// Bytes of one [`PackedQuad`].
pub const QUAD_BYTES: u64 = 8;

/// Mesh layers of a chunk in their storage order (contract §5.2): opaque, cutout, fluid.
pub const MESH_LAYERS: usize = 3;

/// Range slots of a layer: six regular face ranges, then six wall ranges, each group in
/// [`FACE_STORAGE_ORDER`] (contract §5.2).
pub const RANGES_PER_LAYER: usize = 12;

/// The faces in the storage order of a layer's ranges: `+X, +Y, +Z, -X, -Y, -Z`. This is not
/// the [`Face::index`] order: positive faces come first.
pub const FACE_STORAGE_ORDER: [Face; 6] = [
    Face::PosX,
    Face::PosY,
    Face::PosZ,
    Face::NegX,
    Face::NegY,
    Face::NegZ,
];

/// Position of `face` in [`FACE_STORAGE_ORDER`]: `axis + 3 · negative`, in `0..6`.
#[inline]
#[must_use]
pub const fn storage_slot(face: Face) -> usize {
    face.axis() + 3 * face.is_negative() as usize
}

/// Most quads one regular face range of a chunk can hold: one per cell (a chunk of
/// alternating materials that greedy meshing cannot merge).
pub const MAX_REGULAR_RANGE_QUADS: u32 = CHUNK_VOLUME as u32;

/// Most quads one wall range can hold: one per cell of a chunk boundary.
pub const MAX_WALL_RANGE_QUADS: u32 = (CHUNK_SIZE * CHUNK_SIZE) as u32;

/// Most quads of one layer, and therefore of one draw: 202,752. The static index buffer holds
/// [`QUAD_INDEX_PATTERN`](cp_core::quad::QUAD_INDEX_PATTERN) repeated this many times.
pub const MAX_ITEM_QUADS: u32 = 6 * (MAX_REGULAR_RANGE_QUADS + MAX_WALL_RANGE_QUADS);

/// Number of LOD levels, `0..=MAX_LOD_LEVEL`.
pub const LOD_LEVELS: u32 = MAX_LOD_LEVEL as u32 + 1;

/// Pipelines that draw voxel quads, each with its own region of the indirect buffers: class 0
/// is the opaque pipeline (opaque and fluid layers), class 1 the cutout pipeline (the cutout
/// layer and every item that is fading, because both need `discard`).
pub const DRAW_CLASSES: u32 = 2;

/// Segments of the compacted draw lists: one per `(class, level)`, ordered by class, then by
/// level with level 0 first (near to far).
pub const SEGMENTS: u32 = DRAW_CLASSES * LOD_LEVELS;

/// Most draws one item can produce: maximal runs of visible ranges that no non-empty invisible
/// range interrupts, and twelve slots hold at most six such runs.
pub const MAX_ITEM_DRAWS: u32 = 6;

/// Threads per workgroup of the cull passes; also the number of items per block of the prefix
/// sum.
pub const CULL_WORKGROUP: u32 = 256;

/// LOD levels below this one sample the block textures; coarser levels draw the material's
/// average colour (which also covers cutout states meshed into the opaque layer from level 2
/// on, contract §5.2).
pub const TEXTURED_LEVELS: u8 = 2;

/// Relative margin of the frustum test. A box is culled only when it lies outside a plane by
/// more than this fraction of the magnitudes in the test, so that the GPU (which may fuse
/// multiply-adds) and the CPU cull only boxes that are outside in exact arithmetic.
pub const CULL_MARGIN: f32 = 1.0e-4;

/// How far the vertex shader moves every quad corner outward along both edges of its quad, in
/// pixels on screen (a recorded deviation from the exact lattice positions of contract §5.3).
///
/// Greedy meshes have T-junctions: corners of one quad on an edge of another. The rasteriser
/// snaps vertices to its subpixel grid (1/256 px on the baseline GPU), which leaves such a
/// corner up to about 0.006 px off the edge, and pixel centres in the sliver between them
/// would show the background. With every quad grown by this much, neighbours overlap instead;
/// the depth test hides the overlap and silhouettes grow by the same 1/20 px.
pub const EDGE_OVERLAP_PX: f32 = 0.05;

/// Most the edge overlap is lengthened along an edge direction: a corner moves at most this
/// many overlaps at its depth (`overlap · depth / focal length` metres, about 1.4 % of the
/// depth at 1080p and 60°) along each edge of its quad.
///
/// Surfaces seen at grazing angles need the stretch: all their directions project onto nearly
/// one screen line, so a corner has to move far along one edge to move the other edge sideways
/// by the overlap. With it the overlap closes cracks down to about 0.03° between view ray and
/// surface at the baseline's snapping; the corners of such slivers slide along their edges by
/// up to this many overlaps on screen, inside a wedge at most two overlaps wide. The bound
/// keeps the corners of edge-on quads from travelling far along their plane.
///
/// Moved corners leave their item's cell box and come up to √2 times that distance (about
/// 1.9 % of their depth at 1080p and 60°) nearer to the eye; the Hi-Z box test brings the box's
/// nearest depth that much nearer (`hiz_occluded`, `voxel/cull.wgsl`), so that it culls no item
/// whose moved edges would show.
pub const OVERLAP_STRETCH_MAX: f32 = 256.0;

/// Most a corner may slide along an edge of its quad on screen, in pixels, whatever the
/// stretch allows.
///
/// Where the two edge directions of a quad project onto nearly one screen line but the quad
/// is not edge-on (the side of a one-metre terrace seen obliquely from above at a distance),
/// the stretch moved corners by many pixels along the edges, and the faces grew into visible
/// flags and spikes above the terrain (beauty review E2, round 1). Moving a corner further
/// than this along its edge never closes a crack that a pixel centre can fall into, so the
/// bound costs nothing where cracks occur.
pub const OVERLAP_SLIDE_MAX_PX: f32 = 0.75;

/// Words of the counter buffer of path A (docs/STREAMING.md §6.2): `[0]`, `[1]` draws of
/// class 0 and 1 in the early phase (the count buffer of its indirect draws), `[2]` quads in
/// visible ranges of both phases, `[3]` in-frustum items that keep a dither threshold, `[4]`,
/// `[5]` draws of class 0 and 1 in the late phase (Hi-Z), `[6]` items the Hi-Z test culled,
/// `[7]` items drawn in the early phase.
pub const COUNTER_WORDS: usize = 8;

/// Index of the visible-quads counter in the counter buffer.
pub const COUNTER_QUADS: usize = 2;

/// Index of the in-frustum item counter in the counter buffer.
pub const COUNTER_IN_FRUSTUM: usize = 3;

/// Index of the first late-phase draw counter (class 0; class 1 follows).
pub const COUNTER_LATE_DRAWS: usize = 4;

/// Index of the counter of items the Hi-Z test culled.
pub const COUNTER_HIZ_CULLED: usize = 6;

/// Index of the counter of items drawn in the early phase.
pub const COUNTER_EARLY_ITEMS: usize = 7;

/// Dither thresholds of a fade: the 16 values of the 4 × 4 Bayer matrix, `0..16`
/// (docs/STREAMING.md §6.3). A fade level counts thresholds, `0..=FADE_LEVELS`.
pub const FADE_LEVELS: u8 = 16;

/// One of the mesh layers of a chunk (contract §5.2). The discriminant is the storage order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum MeshLayer {
    /// Opaque cube faces; from level 2 on also the faces of cutout states.
    Opaque = 0,
    /// Alpha-tested faces of cutout states (levels 0 and 1).
    Cutout = 1,
    /// Fluid surfaces; drawn opaque until a translucent pass exists.
    Fluid = 2,
}

impl MeshLayer {
    /// All layers in storage order.
    pub const ALL: [Self; MESH_LAYERS] = [Self::Opaque, Self::Cutout, Self::Fluid];

    /// Storage index `0..3`.
    #[inline]
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The layer with storage index `index`.
    #[inline]
    #[must_use]
    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::Opaque),
            1 => Some(Self::Cutout),
            2 => Some(Self::Fluid),
            _ => None,
        }
    }
}

/// The faces of a chunk whose wall ranges are drawn (contract §5.3, docs/STREAMING.md §5.3):
/// the faces towards a node of another LOD level that is not opaque. Bit `k` is face
/// `FACE_STORAGE_ORDER[k]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct WallMask(u8);

impl WallMask {
    /// No wall range is drawn.
    pub const NONE: Self = Self(0);
    /// Every wall range is drawn.
    pub const ALL: Self = Self(0x3F);

    /// The mask with the low six `bits` (storage-slot order).
    #[inline]
    #[must_use]
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & 0x3F)
    }

    /// The mask of `faces`.
    #[must_use]
    pub fn from_faces(faces: &[Face]) -> Self {
        faces.iter().fold(Self::NONE, |mask, &face| mask.with(face))
    }

    /// The bits in storage-slot order.
    #[inline]
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// The same mask with `face` added.
    #[inline]
    #[must_use]
    pub const fn with(self, face: Face) -> Self {
        Self(self.0 | 1 << storage_slot(face))
    }

    /// Whether the wall range of `face` is drawn.
    #[inline]
    #[must_use]
    pub const fn contains(self, face: Face) -> bool {
        self.0 & 1 << storage_slot(face) != 0
    }

    /// True when no wall range is drawn.
    #[inline]
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Which side of a fading family an item is on (docs/STREAMING.md §6.3). A child keeps the
/// dither thresholds below its level, a parent those at or above it: a child and a parent
/// with the same level, or the same ramp, keep every threshold exactly once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FadeRole {
    /// Keeps the thresholds `b < level` (the chunks that appear in a split; every item that
    /// does not fade).
    #[default]
    Child = 0,
    /// Keeps the thresholds `b >= level` (the chunk that is replaced in a split).
    Parent = 1,
}

/// The direction of a GPU-timed ramp of a fade level (docs/STREAMING.md §6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FadeRamp {
    /// The level rises from its start level towards [`FADE_LEVELS`].
    Up = 1,
    /// The level falls from its start level towards 0.
    Down = 2,
}

/// The dithered fade of an item (docs/STREAMING.md §6.3): an integer level `0..=16` of the 16
/// thresholds of the dither pattern, either static or ramping with the frame clock on the GPU
/// (2 CPU writes per member and transition instead of a write per frame), and a
/// [`FadeRole`] that says which thresholds the level keeps.
///
/// The level at frame clock `T` (milliseconds, [`VoxelRenderer::set_clock_ms`]): static →
/// the start level `s0`; a ramp → `elapsed = T − start` (wrapping; values ≥ 2^31 count as 0),
/// `steps = min(16, ⌊16 · min(elapsed, duration) / duration⌋)` (16 for a duration of 0), up →
/// `min(16, s0 + steps)`, down → `s0 − min(s0, steps)`. A child keeps threshold `b` iff
/// `b < level`, a parent iff `b >= level`, so a child and a parent with the same start level,
/// ramp, start and duration partition the thresholds exactly in every frame.
///
/// Items that are not full (a ramp, or a static level that does not keep every threshold) are
/// drawn by the cutout pipeline (draw class 1), which has the `discard` the dither needs; full
/// items keep the early depth test of the opaque pipeline. Items that keep no threshold at the
/// frame clock are culled and draw nothing.
///
/// [`VoxelRenderer::set_clock_ms`]: super::VoxelRenderer::set_clock_ms
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Fade {
    role: FadeRole,
    ramp: Option<FadeRamp>,
    start_level: u8,
    start_ms: u32,
    duration_ms: u16,
}

impl Default for Fade {
    fn default() -> Self {
        Self::FULL
    }
}

impl Fade {
    /// Every pixel is drawn: a child at the static level 16.
    pub const FULL: Self = Self::level(FadeRole::Child, FADE_LEVELS);

    /// No pixel is drawn: a child at the static level 0 (the item is culled).
    pub const HIDDEN: Self = Self::level(FadeRole::Child, 0);

    /// A static fade at `level` (clamped to `0..=16`).
    #[must_use]
    pub const fn level(role: FadeRole, level: u8) -> Self {
        Self {
            role,
            ramp: None,
            start_level: if level > FADE_LEVELS {
                FADE_LEVELS
            } else {
                level
            },
            start_ms: 0,
            duration_ms: 0,
        }
    }

    /// A fade whose level runs from `start_level` (clamped to `0..=16`) in direction `ramp`
    /// over `duration_ms` milliseconds of frame clock from `start_ms` (frame clock, wrapping).
    #[must_use]
    pub const fn ramp(
        role: FadeRole,
        ramp: FadeRamp,
        start_level: u8,
        start_ms: u32,
        duration_ms: u16,
    ) -> Self {
        Self {
            ramp: Some(ramp),
            start_ms,
            duration_ms,
            ..Self::level(role, start_level)
        }
    }

    /// A static fade that keeps `coverage` (`0..=1`; NaN counts as 0) of the thresholds: a
    /// child at level `round(16 · coverage)`, or with `complement` a parent at level
    /// `16 − round(16 · coverage)` (it keeps the same number of thresholds from the top).
    #[must_use]
    pub fn new(coverage: f32, complement: bool) -> Self {
        let scaled = if coverage.is_nan() {
            0.0
        } else {
            (coverage * f32::from(FADE_LEVELS)).round()
        };
        let kept = if scaled <= 0.0 {
            0
        } else if scaled >= f32::from(FADE_LEVELS) {
            FADE_LEVELS
        } else {
            // In 1..16 here.
            scaled as u8
        };
        if complement {
            Self::level(FadeRole::Parent, FADE_LEVELS - kept)
        } else {
            Self::level(FadeRole::Child, kept)
        }
    }

    /// The role.
    #[inline]
    #[must_use]
    pub const fn role(self) -> FadeRole {
        self.role
    }

    /// The ramp, `None` for a static fade.
    #[inline]
    #[must_use]
    pub const fn ramp_dir(self) -> Option<FadeRamp> {
        self.ramp
    }

    /// The start level `s0`, `0..=16` (the level of a static fade).
    #[inline]
    #[must_use]
    pub const fn start_level(self) -> u8 {
        self.start_level
    }

    /// Frame clock (ms) at which the ramp starts; 0 for a static fade.
    #[inline]
    #[must_use]
    pub const fn start_ms(self) -> u32 {
        self.start_ms
    }

    /// Length of the ramp in ms of frame clock; 0 for a static fade.
    #[inline]
    #[must_use]
    pub const fn duration_ms(self) -> u16 {
        self.duration_ms
    }

    /// Whether the level is static (no ramp).
    #[inline]
    #[must_use]
    pub const fn is_static(self) -> bool {
        self.ramp.is_none()
    }

    /// The level `0..=16` at frame clock `clock_ms` (see the type's documentation); the
    /// shaders compute the same in `voxel/common.wgsl` (`fade_level_at`).
    #[must_use]
    pub const fn level_at(self, clock_ms: u32) -> u8 {
        let Some(ramp) = self.ramp else {
            return self.start_level;
        };
        let elapsed = clock_ms.wrapping_sub(self.start_ms);
        let elapsed = if elapsed >= 1 << 31 { 0 } else { elapsed };
        let duration = self.duration_ms as u32;
        let steps = if duration == 0 {
            FADE_LEVELS as u32
        } else {
            let run = if elapsed < duration {
                elapsed
            } else {
                duration
            };
            let steps = FADE_LEVELS as u32 * run / duration;
            if steps > FADE_LEVELS as u32 {
                FADE_LEVELS as u32
            } else {
                steps
            }
        };
        // At most 16, so the casts below are exact.
        let steps = steps as u8;
        match ramp {
            FadeRamp::Up => {
                let level = self.start_level + steps;
                if level > FADE_LEVELS {
                    FADE_LEVELS
                } else {
                    level
                }
            }
            FadeRamp::Down => {
                self.start_level
                    - if steps < self.start_level {
                        steps
                    } else {
                        self.start_level
                    }
            }
        }
    }

    /// Whether threshold `threshold` (`0..16`) is kept at frame clock `clock_ms`: a child
    /// keeps `threshold < level`, a parent `threshold >= level`.
    #[must_use]
    pub const fn keeps(self, threshold: u8, clock_ms: u32) -> bool {
        let level = self.level_at(clock_ms);
        match self.role {
            FadeRole::Child => threshold < level,
            FadeRole::Parent => threshold >= level,
        }
    }

    /// Whether at least one threshold is kept at frame clock `clock_ms`; an item that keeps
    /// none is culled.
    #[must_use]
    pub const fn keeps_any(self, clock_ms: u32) -> bool {
        let level = self.level_at(clock_ms);
        match self.role {
            FadeRole::Child => level > 0,
            FadeRole::Parent => level < FADE_LEVELS,
        }
    }

    /// True for a static fade that keeps every threshold ([`Fade::FULL`], or a parent at
    /// level 0): the item is drawn by the opaque pipeline.
    #[must_use]
    pub const fn is_full(self) -> bool {
        self.ramp.is_none()
            && match self.role {
                FadeRole::Child => self.start_level >= FADE_LEVELS,
                FadeRole::Parent => self.start_level == 0,
            }
    }

    /// The words of a [`GpuDrawItem`]: the `fade` word (start level in bits 0–4, role in bit
    /// 5, ramp in bits 6–7: 0 static, 1 up, 2 down; debug byte bits 8–15 zero; duration in
    /// ms in bits 16–31, 0 when static) and the ramp start (frame clock ms) for
    /// `reserved[0]`.
    #[must_use]
    pub const fn pack(self) -> [u32; 2] {
        let ramp = match self.ramp {
            None => 0,
            Some(FadeRamp::Up) => 1,
            Some(FadeRamp::Down) => 2,
        };
        let (start, duration) = match self.ramp {
            None => (0, 0),
            Some(_) => (self.start_ms, self.duration_ms as u32),
        };
        [
            self.start_level as u32 | (self.role as u32) << 5 | ramp << 6 | duration << 16,
            start,
        ]
    }

    /// The fade of a packed `fade` word and ramp start, as the shaders read them: a start
    /// level above 16 counts as 16, a ramp code of 3 as static; the debug byte is ignored.
    #[must_use]
    pub const fn unpack(word: u32, start_ms: u32) -> Self {
        let level = (word & 31) as u8;
        let role = if (word >> 5) & 1 == 1 {
            FadeRole::Parent
        } else {
            FadeRole::Child
        };
        let duration = (word >> 16) as u16;
        match (word >> 6) & 3 {
            1 => Self::ramp(role, FadeRamp::Up, level, start_ms, duration),
            2 => Self::ramp(role, FadeRamp::Down, level, start_ms, duration),
            _ => Self::level(role, level),
        }
    }
}

/// Which face of an item's cells counts as up for its shading (docs/STREAMING.md §6.8): the
/// plane of the tint, ground-cover and grass patterns, the faces that get ground cover (the up
/// face) and the grass fringe (faces whose axis is not the up axis).
///
/// Items with a [`UpMode::Face`] or [`UpMode::PerCell`] mode also take every per-cell and
/// per-texel choice from integers relative to their object's lattice centre
/// ([`VoxelScene::set_object_lattice_centre`]) plus a small interpolated offset (§6.7), so that
/// their patterns are exact at any coordinate; [`UpMode::Legacy`] items keep the E2 shading
/// bit for bit (absolute grid positions in `f32`).
///
/// [`VoxelScene::set_object_lattice_centre`]: super::VoxelScene::set_object_lattice_centre
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UpMode {
    /// The E2 behaviour: `+Y` is up, the plane coordinates are the grid's x and z.
    #[default]
    Legacy,
    /// The given face is up for every cell of the item.
    Face(Face),
    /// Each cell's up face is the face that owns it: the dominant axis of its centre minus the
    /// object's lattice centre, ties to the smaller axis, a zero component positive (contract
    /// §2.3).
    PerCell,
}

impl UpMode {
    /// The 3-bit code of `lod_flags` bits 14–16: 0 legacy, `Face::index() + 1`, 7 per cell.
    #[must_use]
    pub const fn bits(self) -> u32 {
        match self {
            Self::Legacy => 0,
            Self::Face(face) => face.index() as u32 + 1,
            Self::PerCell => 7,
        }
    }

    /// The mode of the low three bits of `bits`.
    #[must_use]
    pub const fn from_bits(bits: u32) -> Self {
        match bits & 7 {
            0 => Self::Legacy,
            7 => Self::PerCell,
            code => match Face::from_index(code as usize - 1) {
                Some(face) => Self::Face(face),
                None => Self::Legacy,
            },
        }
    }
}

/// An axis-aligned box of chunk cells, both corners inclusive, every coordinate in `0..32`,
/// `min <= max` on every axis. The faces of its cells lie in the lattice box `[min, max + 1]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CellBounds {
    /// Smallest cell coordinate per axis.
    pub min: [u8; 3],
    /// Largest cell coordinate per axis.
    pub max: [u8; 3],
}

impl CellBounds {
    /// The whole chunk.
    pub const CHUNK: Self = Self {
        min: [0; 3],
        max: [31; 3],
    };

    /// The box of the single cell `cell`.
    #[inline]
    #[must_use]
    pub const fn cell(cell: [u8; 3]) -> Self {
        Self {
            min: cell,
            max: cell,
        }
    }

    /// The cells whose face `quad` covers. `quad` must be valid
    /// ([`PackedQuad::validate`]).
    #[must_use]
    pub fn of_quad(quad: PackedQuad) -> Self {
        let face = quad.face();
        let min = quad.cell();
        let mut max = min;
        max[face.u_axis()] += quad.width() - 1;
        max[face.v_axis()] += quad.height() - 1;
        Self { min, max }
    }

    /// The smallest box containing both.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        Self {
            min: [0, 1, 2].map(|axis| self.min[axis].min(other.min[axis])),
            max: [0, 1, 2].map(|axis| self.max[axis].max(other.max[axis])),
        }
    }

    /// The `cell_bounds` word of a [`GpuDrawItem`]: min x, y, z in bits 0–4, 5–9, 10–14, max
    /// in bits 15–19, 20–24, 25–29.
    #[inline]
    #[must_use]
    pub const fn pack(self) -> u32 {
        let [x0, y0, z0] = self.min;
        let [x1, y1, z1] = self.max;
        (x0 as u32 & 31)
            | (y0 as u32 & 31) << 5
            | (z0 as u32 & 31) << 10
            | (x1 as u32 & 31) << 15
            | (y1 as u32 & 31) << 20
            | (z1 as u32 & 31) << 25
    }

    /// The box of a packed `cell_bounds` word.
    #[inline]
    #[must_use]
    pub const fn unpack(bits: u32) -> Self {
        const fn field(bits: u32, shift: u32) -> u8 {
            ((bits >> shift) & 31) as u8
        }
        Self {
            min: [field(bits, 0), field(bits, 5), field(bits, 10)],
            max: [field(bits, 15), field(bits, 20), field(bits, 25)],
        }
    }
}

/// One drawable layer of one chunk: the 64-byte draw item of contract §5.3, WGSL `DrawItem`
/// (docs/STREAMING.md §6.2).
///
/// `origin` is the chunk's min corner in level-0 voxels of its grid. `lod_flags` holds the LOD
/// level in bits 0–4, the [`MeshLayer`] in bits 5–6, the [`WallMask`] in bits 8–13 and the
/// [`UpMode`] in bits 14–16. Bit 7 marks fractional faces and bits 17–31 hold the low
/// 15 bits of the Land radius in metres (zero on legacy grids). `cell_bounds` is a packed
/// [`CellBounds`] of every quad the item can draw. The item's quads start at pool index
/// `quad_base` and follow the twelve range slots without gaps; `counts[k]` holds the regular
/// count of storage slot `k` in bits 0–15 and its wall count in bits 16–26. Bits 27–31 of
/// words 0 and 1 hold radius bits 15–19 and 20–24, respectively. `object` indexes
/// the object table. `fade` is the first word of [`Fade::pack`] with the debug byte (the
/// LodLag heat, docs/STREAMING.md §6.10) in bits 8–15; `reserved[0]` is the ramp start and
/// `reserved[1]` the frame clock (ms) at which the item's mesh became resident.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Pod, Zeroable)]
pub struct GpuDrawItem {
    /// Min corner of the chunk, level-0 voxels, grid-local.
    pub origin: [i32; 3],
    /// Level, layer, wall mask and up mode.
    pub lod_flags: u32,
    /// Packed inclusive cell bounds.
    pub cell_bounds: u32,
    /// Pool index of the item's first quad.
    pub quad_base: u32,
    /// Regular and wall counts per storage slot.
    pub counts: [u32; 6],
    /// Object index.
    pub object: u32,
    /// Packed fade and debug byte.
    pub fade: u32,
    /// Ramp start and resident-since time, frame clock ms.
    pub reserved: [u32; 2],
}

const _: () = assert!(size_of::<GpuDrawItem>() == 64);
const _: () = assert!(MAX_WALL_RANGE_QUADS < 1 << 11);
const _: () = assert!(CHUNK_SIZE << MAX_LOD_LEVEL <= 1 << 25);

impl GpuDrawItem {
    /// Full datum radius up to the largest supported octree.
    pub(crate) fn set_land_radius(&mut self, radius: u32) {
        self.lod_flags = (self.lod_flags & 0x1ffff) | (radius << 17);
        for (slot, shift) in [15, 20].into_iter().enumerate() {
            self.counts[slot] = (self.counts[slot] & 0x07ff_ffff) | ((radius >> shift) << 27);
        }
    }

    pub(crate) const fn land_radius(&self) -> u32 {
        (self.lod_flags >> 17) | ((self.counts[0] >> 27) << 15) | ((self.counts[1] >> 27) << 20)
    }

    /// The `lod_flags` word for `level`, `layer` and `walls` with the legacy up mode.
    #[inline]
    #[must_use]
    pub const fn pack_lod_flags(level: u8, layer: MeshLayer, walls: WallMask) -> u32 {
        Self::pack_lod_flags_up(level, layer, walls, UpMode::Legacy)
    }

    /// The `lod_flags` word for `level`, `layer`, `walls` and `up`.
    #[inline]
    #[must_use]
    pub const fn pack_lod_flags_up(
        level: u8,
        layer: MeshLayer,
        walls: WallMask,
        up: UpMode,
    ) -> u32 {
        (level as u32 & 31) | (layer as u32) << 5 | (walls.bits() as u32) << 8 | up.bits() << 14
    }

    /// The up mode.
    #[inline]
    #[must_use]
    pub const fn up_mode(&self) -> UpMode {
        UpMode::from_bits(self.lod_flags >> 14)
    }

    /// The fade (without the debug byte).
    #[inline]
    #[must_use]
    pub const fn fade(&self) -> Fade {
        Fade::unpack(self.fade, self.reserved[0])
    }

    /// The debug byte (LodLag heat).
    #[inline]
    #[must_use]
    pub const fn debug_byte(&self) -> u8 {
        (self.fade >> 8) as u8
    }

    /// Frame clock (ms) at which the item's mesh became resident.
    #[inline]
    #[must_use]
    pub const fn resident_since_ms(&self) -> u32 {
        self.reserved[1]
    }

    /// LOD level, `0..=20`.
    #[inline]
    #[must_use]
    pub const fn level(&self) -> u8 {
        (self.lod_flags & 31) as u8
    }

    /// Mesh layer index (`0..3`).
    #[inline]
    #[must_use]
    pub const fn layer_index(&self) -> u32 {
        (self.lod_flags >> 5) & 3
    }

    /// The wall mask.
    #[inline]
    #[must_use]
    pub const fn walls(&self) -> WallMask {
        WallMask::from_bits(((self.lod_flags >> 8) & 0x3F) as u8)
    }

    /// Cell edge in metres: `2^level`.
    #[inline]
    #[must_use]
    pub const fn cell_size(&self) -> i32 {
        1 << self.level()
    }

    /// The draw class (docs/STREAMING.md §6.4): 1 (the cutout pipeline, which can discard) for
    /// the cutout layer and for items that are not full (a ramp, or a static level that does
    /// not keep every threshold), else 0.
    #[inline]
    #[must_use]
    pub const fn draw_class(&self) -> u32 {
        if self.layer_index() == MeshLayer::Cutout as u32 || !self.fade().is_full() {
            1
        } else {
            0
        }
    }

    /// The segment of the compacted draw lists: `class * LOD_LEVELS + level`.
    #[inline]
    #[must_use]
    pub const fn segment(&self) -> u32 {
        self.draw_class() * LOD_LEVELS + self.level() as u32
    }

    /// Quads in range slot `slot` (`0..6` regular, `6..12` walls, storage order).
    ///
    /// # Panics
    /// If `slot >= 12`.
    #[inline]
    #[must_use]
    pub const fn slot_count(&self, slot: usize) -> u32 {
        assert!(slot < RANGES_PER_LAYER, "range slot out of range");
        let word = self.counts[slot % 6];
        if slot < 6 {
            word & 0xFFFF
        } else {
            (word >> 16) & 0x7ff
        }
    }

    /// Quads of the item over all twelve slots.
    #[must_use]
    pub fn quad_count(&self) -> u32 {
        (0..RANGES_PER_LAYER)
            .map(|slot| self.slot_count(slot))
            .sum()
    }
}

/// One grid that is drawn (contract §5.3 "Objects"), WGSL `Object`, 224 bytes.
///
/// "Local" space is the grid's own axes with the origin at the integer `anchor` voxel: a
/// vertex's local position is `origin - anchor + lattice · cell_size`, computed in `i32` and
/// exact in `f32`. The matrices are composed in `f64` on the CPU and are column-major
/// (`[column][row]`): `local_to_clip` carries the fractional camera offset, `local_to_render`
/// maps to camera-relative render space, `prev_local_to_clip` is last frame's `local_to_clip`
/// for the same anchor (for velocity later). `camera_local` is the camera position in local
/// space, for the face test.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuObject {
    /// Local → clip space.
    pub local_to_clip: [[f32; 4]; 4],
    /// Last frame's local → clip space, same anchor.
    pub prev_local_to_clip: [[f32; 4]; 4],
    /// Local → render space (camera-relative, axes of the camera's reference frame).
    pub local_to_render: [[f32; 4]; 4],
    /// Anchor voxel, grid-local.
    pub anchor: [i32; 3],
    /// Universe object flags (§6.7). Zero selects legacy rendering.
    pub flags: u32,
    /// Camera position in local space, metres.
    pub camera_local: [f32; 3],
    /// The object's lattice centre `o` (level-0 voxels, the same on every axis) as the bits of
    /// an `i32` (docs/STREAMING.md §6.2; [`super::VoxelScene::set_object_lattice_centre`]);
    /// 0 for objects without one.
    pub reserved: u32,
}

const _: () = assert!(size_of::<GpuObject>() == 224);

/// Object coverage on the sixteen Bayer thresholds (§6.7). The E3 zero word is full.
pub(crate) const fn object_fade_level(flags: u32) -> u8 {
    16 - ((flags >> 8) & 31) as u8
}

/// WGSL `covered_sea`: whether the object's distant water is covered
/// ([`super::VoxelScene::set_object_covered_sea`]).
pub(crate) const fn covered_sea(flags: u32) -> bool {
    flags & (1 << 5) != 0
}

/// WGSL `far_mirrored`: whether the object draws planes of `level` further in
/// ([`super::VoxelScene::set_object_far_mirror`]: bits 20-27 the first plane that moves, bits
/// 28-31 the coarsest level).
pub(crate) const fn far_mirrored(level: u8, flags: u32) -> bool {
    (flags >> 20) & 255 != 0 && level >= 8 && level as u32 <= flags >> 28
}

/// WGSL `far_mirror`: how far (m, grid axes) the far levels of `object` draw the lattice point
/// `point` further in.
pub(crate) fn far_mirror(point: IVec3, level: u8, object: &GpuObject) -> IVec3 {
    if !far_mirrored(level, object.flags) {
        return IVec3::ZERO;
    }
    let limit = ((object.flags >> 20) & 255) as i32 * 256;
    let shift = (object.reserved as i32).wrapping_mul(2) & ((1 << level) - 1);
    point.map(|c| if c <= -limit { shift } else { 0 })
}

/// WGSL `plane_move`, the shared plane rule of LandSource::plane. Both banks and water
/// move to the same datum, including corners at an edge of the body. The half plane
/// between moved endpoints follows their midpoint so no half cell can collapse.
pub(crate) fn land_move(
    point: IVec3,
    level: u8,
    centre: i32,
    radius: u32,
    mirrored: IVec3,
) -> Vec3 {
    let size = 1_i32 << level;
    let mut result = mirrored.as_vec3();
    for axis in 0..3 {
        let shift = |p: i32| {
            let x = p - centre;
            let delta = x.abs() - radius as i32;
            if delta >= -(size / 2) && delta < (size + 1) / 2 {
                -x.signum() * delta
            } else {
                mirrored[axis]
            }
        };
        let p = point[axis];
        result[axis] = if level == 4 && p & 8 != 0 {
            (shift(p - 8) + shift(p + 8)) as f32 * 0.5
        } else {
            shift(p) as f32
        };
    }
    result
}

/// The per-frame uniform of every voxel pass, WGSL `Frame`.
///
/// `render_to_clip` is the projection times the view rotation (the camera sits at the origin
/// of render space), `clip_to_render` its inverse. Directions are unit vectors in render
/// space, colours linear Rec.709.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuFrame {
    /// Render → clip space.
    pub render_to_clip: [[f32; 4]; 4],
    /// Clip → render space.
    pub clip_to_render: [[f32; 4]; 4],
    /// xyz: direction to the sun; w: cosine of the sun's angular radius.
    pub sun_direction: [f32; 4],
    /// rgb: sun illuminance colour; w: opacity of the cloud layer (1 by default,
    /// [`super::VoxelRenderer::set_space`]).
    pub sun_color: [f32; 4],
    /// rgb: sky colour at the zenith. w: current horizontal projection jitter in NDC.
    pub sky_zenith: [f32; 4],
    /// rgb: sky colour at the horizon (also the fog colour). w: vertical jitter in NDC.
    pub sky_horizon: [f32; 4],
    /// rgb: colour of the ground hemisphere for ambient light.
    pub ground: [f32; 4],
    /// xyz: the local up direction (away from gravity); w: 1 when path A culls in two phases
    /// against the Hi-Z pyramid this frame, 0 otherwise.
    pub up: [f32; 4],
    /// rgb per tint class: none, grass, foliage, water.
    pub tints: [[f32; 4]; 4],
    /// Width, height, 1 / width, 1 / height of the output in pixels.
    pub viewport: [f32; 4],
    /// Exposure (linear factor), ambient intensity, fog density (1/m), near plane (m).
    pub light: [f32; 4],
    /// Item count, block count, blocks per segment row, draw slots per class.
    pub cull: [u32; 4],
    /// Scratch offset of the block sums, scratch offset of the segment totals, frame index,
    /// frame clock in ms (the clock of the fades, [`super::VoxelRenderer::set_clock_ms`]).
    pub scratch: [u32; 4],
    /// Debug view, draw mode (0 A, 1 B, 2 direct), output is sRGB (1) or unorm (0), ground-map
    /// mode (0 plane, 1 faces).
    pub mode: [u32; 4],
    /// Width and height of the block texture layers in texels; focal length in pixels (pixels
    /// per metre across the view ray at a depth of 1 m: half the output height times
    /// `1 / tan(fov_y / 2)`); the edge overlap of the quads in pixels ([`EDGE_OVERLAP_PX`]).
    pub raster: [f32; 4],
    /// rgb: sky colour at the horizon below the sun; w: the space factor (0 on the ground, 1
    /// in space; [`super::VoxelRenderer::set_space`]).
    pub sky_sunset: [f32; 4],
    /// Fog falloff with height (1/m), camera altitude above the fog's reference level (m),
    /// start and end of the fade into the sky (m; equal values disable it).
    pub atmosphere: [f32; 4],
    /// xyz: camera position in its reference frame modulo the cloud anchor period (m); w: 0
    /// when the frame is not accumulated by temporal anti-aliasing, otherwise 1 (dither
    /// patterns may then change from frame to frame) plus the distance the camera moved since
    /// the last frame (m, at most 10 km).
    pub anchor: [f32; 4],
    /// Plane mode: the ground map ([`super::GroundMap`]), grid x and z (m) of its corner,
    /// `1 / extent` (1/m) and its side in texels. Face mode ([`super::FaceGroundMaps`]): the
    /// half edge `R` (m), `1 / (size · texel)` (1/m; `1 / (2R)` for maps that span the face),
    /// the texel edge (m) and the side in texels.
    pub ground_map: [f32; 4],
    /// rgb: the light of the sky on a surface facing up, before the ambient intensity
    /// ([`super::Lighting::sky_light`]); w: the gain of the sky's own brightness
    /// ([`super::Lighting::sky_gain`]).
    pub sky_light: [f32; 4],
    /// The lighting pass's view of the ground map: render-space x and z (m) of its corner (its
    /// origin less the camera's position in its frame), 1 when it carries relief (0
    /// otherwise), zero.
    pub ground_view: [f32; 4],
    /// A cube body ([`super::VoxelRenderer::set_cube_body`]): xyz the camera's position in the
    /// body frame (m; the render frame has the body's axes), w the distance of the sea level
    /// from the body's centre along a face axis, `R + sea level` (m). `w = 0` (the default): a
    /// plane world, whose heights are measured along `up`.
    pub body: [f32; 4],
}

const _: () = assert!(size_of::<GpuFrame>() == 496);

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use cp_core::ids::MaterialId;
    use wgpu::naga;

    use super::*;
    use crate::shader::{ShaderFile, ShaderLibrary, ShaderTarget};

    /// The member offsets and the size of every struct named in `names`, from a program that
    /// binds them.
    fn wgsl_layouts(names: &[&str]) -> BTreeMap<String, (Vec<(String, u32)>, u32)> {
        let files: &'static [ShaderFile] = Vec::leak(
            ShaderLibrary::builtin()
                .files()
                .iter()
                .copied()
                .chain([ShaderFile::new(
                    "layout_probe.wgsl",
                    "#include \"voxel/common.wgsl\"\n\
                     @group(0) @binding(0) var<storage, read> items: array<DrawItem>;\n\
                     @group(0) @binding(1) var<storage, read> objects: array<Object>;\n\
                     @group(0) @binding(2) var<uniform> frame: Frame;\n",
                )])
                .collect(),
        );
        let validated = ShaderLibrary::new(files)
            .validate("layout_probe.wgsl", &ShaderTarget::baseline())
            .unwrap_or_else(|error| panic!("{error}"));
        let module = &validated.module;
        let mut layouts = BTreeMap::new();
        for (_, ty) in module.types.iter() {
            let Some(name) = ty.name.as_deref() else {
                continue;
            };
            if !names.contains(&name) {
                continue;
            }
            let naga::TypeInner::Struct { members, span } = &ty.inner else {
                panic!("{name} is not a struct");
            };
            let offsets = members
                .iter()
                .map(|member| (member.name.clone().unwrap(), member.offset))
                .collect();
            layouts.insert(name.to_owned(), (offsets, *span));
        }
        layouts
    }

    fn owned(fields: &[(&str, usize)]) -> Vec<(String, u32)> {
        fields
            .iter()
            .map(|&(name, offset)| (name.to_owned(), u32::try_from(offset).unwrap()))
            .collect()
    }

    #[test]
    fn the_wgsl_structs_have_the_rust_layouts() {
        use std::mem::offset_of;
        let layouts = wgsl_layouts(&["DrawItem", "Object", "Frame"]);
        let item = owned(&[
            ("origin", offset_of!(GpuDrawItem, origin)),
            ("lod_flags", offset_of!(GpuDrawItem, lod_flags)),
            ("cell_bounds", offset_of!(GpuDrawItem, cell_bounds)),
            ("quad_base", offset_of!(GpuDrawItem, quad_base)),
            ("counts", offset_of!(GpuDrawItem, counts)),
            ("object", offset_of!(GpuDrawItem, object)),
            ("fade", offset_of!(GpuDrawItem, fade)),
            ("reserved", offset_of!(GpuDrawItem, reserved)),
        ]);
        assert_eq!(layouts["DrawItem"], (item, 64));
        let object = owned(&[
            ("local_to_clip", offset_of!(GpuObject, local_to_clip)),
            (
                "prev_local_to_clip",
                offset_of!(GpuObject, prev_local_to_clip),
            ),
            ("local_to_render", offset_of!(GpuObject, local_to_render)),
            ("anchor", offset_of!(GpuObject, anchor)),
            ("flags", offset_of!(GpuObject, flags)),
            ("camera_local", offset_of!(GpuObject, camera_local)),
            ("reserved", offset_of!(GpuObject, reserved)),
        ]);
        assert_eq!(layouts["Object"], (object, 224));
        let frame = owned(&[
            ("render_to_clip", offset_of!(GpuFrame, render_to_clip)),
            ("clip_to_render", offset_of!(GpuFrame, clip_to_render)),
            ("sun_direction", offset_of!(GpuFrame, sun_direction)),
            ("sun_color", offset_of!(GpuFrame, sun_color)),
            ("sky_zenith", offset_of!(GpuFrame, sky_zenith)),
            ("sky_horizon", offset_of!(GpuFrame, sky_horizon)),
            ("ground", offset_of!(GpuFrame, ground)),
            ("up", offset_of!(GpuFrame, up)),
            ("tints", offset_of!(GpuFrame, tints)),
            ("viewport", offset_of!(GpuFrame, viewport)),
            ("light", offset_of!(GpuFrame, light)),
            ("cull", offset_of!(GpuFrame, cull)),
            ("scratch", offset_of!(GpuFrame, scratch)),
            ("mode", offset_of!(GpuFrame, mode)),
            ("raster", offset_of!(GpuFrame, raster)),
            ("sky_sunset", offset_of!(GpuFrame, sky_sunset)),
            ("atmosphere", offset_of!(GpuFrame, atmosphere)),
            ("anchor", offset_of!(GpuFrame, anchor)),
            ("ground_map", offset_of!(GpuFrame, ground_map)),
            ("sky_light", offset_of!(GpuFrame, sky_light)),
            ("ground_view", offset_of!(GpuFrame, ground_view)),
            ("body", offset_of!(GpuFrame, body)),
        ]);
        assert_eq!(layouts["Frame"], (frame, 496));
    }

    #[test]
    fn the_wgsl_constants_match_the_rust_ones() {
        let source = ShaderLibrary::builtin()
            .file("voxel/common.wgsl")
            .expect("the voxel include is in the library")
            .source;
        let expected = [
            format!("const LOD_LEVELS: u32 = {LOD_LEVELS}u;"),
            format!("const DRAW_CLASSES: u32 = {DRAW_CLASSES}u;"),
            format!("const SEGMENTS: u32 = {SEGMENTS}u;"),
            format!("const SLOTS: u32 = {RANGES_PER_LAYER}u;"),
            format!("const LAYER_CUTOUT: u32 = {}u;", MeshLayer::Cutout as u32),
            format!("const TEXTURED_LEVELS: u32 = {TEXTURED_LEVELS}u;"),
            format!("const CULL_GROUP: u32 = {CULL_WORKGROUP}u;"),
            format!("const COUNTER_QUADS: u32 = {COUNTER_QUADS}u;"),
            format!("const COUNTER_IN_FRUSTUM: u32 = {COUNTER_IN_FRUSTUM}u;"),
            format!("const COUNTER_LATE_DRAWS: u32 = {COUNTER_LATE_DRAWS}u;"),
            format!("const COUNTER_HIZ_CULLED: u32 = {COUNTER_HIZ_CULLED}u;"),
            format!("const COUNTER_EARLY_ITEMS: u32 = {COUNTER_EARLY_ITEMS}u;"),
            format!("const FADE_LEVELS: u32 = {FADE_LEVELS}u;"),
            format!("const UP_PER_CELL: u32 = {}u;", UpMode::PerCell.bits()),
            "const CULL_MARGIN: f32 = 1e-4;".to_owned(),
            "const OVERLAP_STRETCH_MAX: f32 = 256.0;".to_owned(),
            "const OVERLAP_SLIDE_MAX_PX: f32 = 0.75;".to_owned(),
        ];
        for line in expected {
            assert!(source.contains(&line), "voxel/common.wgsl lacks `{line}`");
        }
        assert_eq!(CULL_MARGIN, 1e-4);
        assert_eq!(OVERLAP_STRETCH_MAX, 256.0);
        assert_eq!(OVERLAP_SLIDE_MAX_PX, 0.75);
        assert_eq!(SEGMENTS, 42);
        assert_eq!(MAX_ITEM_QUADS, 202_752);
    }

    #[test]
    fn storage_slots_put_positive_faces_first() {
        for (slot, face) in FACE_STORAGE_ORDER.into_iter().enumerate() {
            assert_eq!(storage_slot(face), slot);
        }
        let faces: Vec<Face> = Face::ALL.to_vec();
        let mut by_slot = faces.clone();
        by_slot.sort_by_key(|&face| storage_slot(face));
        assert_eq!(by_slot, FACE_STORAGE_ORDER);
    }

    #[test]
    fn wall_masks_and_fades_pack_as_documented() {
        let mask = WallMask::from_faces(&[Face::PosY, Face::NegZ]);
        assert_eq!(mask.bits(), 0b10_0010);
        assert!(mask.contains(Face::PosY) && mask.contains(Face::NegZ));
        assert!(!mask.contains(Face::PosX));
        assert_eq!(WallMask::from_bits(0xFF), WallMask::ALL);
        assert!(WallMask::NONE.is_empty());

        // The words of docs/STREAMING.md §6.2.
        assert_eq!(Fade::FULL.pack(), [16, 0]);
        assert!(Fade::FULL.is_full());
        assert_eq!(Fade::HIDDEN.pack(), [0, 0]);
        assert!(!Fade::HIDDEN.keeps_any(0));
        let ramp = Fade::ramp(FadeRole::Parent, FadeRamp::Down, 13, 0xDEAD_BEEF, 250);
        assert_eq!(ramp.pack(), [13 | 1 << 5 | 2 << 6 | 250 << 16, 0xDEAD_BEEF]);
        assert_eq!(
            Fade::unpack(ramp.pack()[0] | 0xAB << 8, ramp.pack()[1]),
            ramp
        );
        let up = Fade::ramp(FadeRole::Child, FadeRamp::Up, 0, 7, 66);
        assert_eq!(up.pack(), [1 << 6 | 66 << 16, 7]);
        assert_eq!(Fade::unpack(up.pack()[0], up.pack()[1]), up);
        // Static fades carry no start or duration.
        assert_eq!(Fade::level(FadeRole::Parent, 99).pack(), [16 | 1 << 5, 0]);
        assert_eq!(
            Fade::unpack(31 | 3 << 6, 5),
            Fade::level(FadeRole::Child, 16)
        );
        // The coverage constructor: a child keeps round(16 c), a parent keeps as many from
        // the top.
        assert_eq!(Fade::new(0.5, false), Fade::level(FadeRole::Child, 8));
        assert_eq!(Fade::new(0.5, true), Fade::level(FadeRole::Parent, 8));
        assert_eq!(Fade::new(0.25, true), Fade::level(FadeRole::Parent, 12));
        assert_eq!(Fade::new(-1.0, false), Fade::HIDDEN);
        assert_eq!(Fade::new(f32::NAN, false), Fade::HIDDEN);
        assert_eq!(Fade::new(7.0, false), Fade::FULL);
        assert!(
            Fade::new(1.0, true).is_full(),
            "a parent at level 0 keeps everything"
        );
        assert!(!Fade::new(0.5, true).is_full());
        assert_eq!(Fade::default(), Fade::FULL);
        for (fade, kept) in [
            (Fade::new(0.25, false), 4),
            (Fade::new(0.25, true), 4),
            (Fade::FULL, 16),
            (Fade::HIDDEN, 0),
        ] {
            assert_eq!(
                (0..16).filter(|&b| fade.keeps(b, 0)).count(),
                kept,
                "{fade:?}"
            );
        }
    }

    /// The level of a fade the slow way: the formula of docs/STREAMING.md §6.3 in `u64`.
    fn reference_level(s0: u8, ramp: Option<FadeRamp>, elapsed: u64, duration: u64) -> u8 {
        let Some(ramp) = ramp else {
            return s0;
        };
        let elapsed = if elapsed >= 1 << 31 { 0 } else { elapsed };
        let steps = (16 * elapsed.min(duration))
            .checked_div(duration)
            .map_or(16, |steps| steps.min(16));
        match ramp {
            FadeRamp::Up => (u64::from(s0) + steps).min(16) as u8,
            FadeRamp::Down => u64::from(s0).saturating_sub(steps) as u8,
        }
    }

    #[test]
    fn fade_levels_follow_the_ramp_formula() {
        let durations = [0_u16, 1, 15, 16, 17, 66, 250, 1000, 65_535];
        let elapsed_values = [
            0_u32,
            1,
            7,
            15,
            16,
            33,
            65,
            66,
            67,
            124,
            125,
            249,
            250,
            251,
            999,
            65_535,
            65_536,
            (1 << 31) - 1,
            1 << 31,
            u32::MAX,
        ];
        for s0 in 0..=16_u8 {
            for ramp in [None, Some(FadeRamp::Up), Some(FadeRamp::Down)] {
                for &duration in &durations {
                    for &start in &[0_u32, 12_345, u32::MAX - 3] {
                        for &elapsed in &elapsed_values {
                            let fade = match ramp {
                                None => Fade::level(FadeRole::Child, s0),
                                Some(ramp) => {
                                    Fade::ramp(FadeRole::Child, ramp, s0, start, duration)
                                }
                            };
                            let clock = start.wrapping_add(elapsed);
                            assert_eq!(
                                fade.level_at(clock),
                                reference_level(s0, ramp, u64::from(elapsed), u64::from(duration)),
                                "s0 {s0} {ramp:?} start {start} elapsed {elapsed} duration \
                                 {duration}"
                            );
                        }
                    }
                }
            }
        }
        // Monotone in time and ending at the ends.
        let up = Fade::ramp(FadeRole::Child, FadeRamp::Up, 3, 1000, 250);
        let down = Fade::ramp(FadeRole::Parent, FadeRamp::Down, 16, 1000, 250);
        let mut last = (0, 16);
        for clock in 1000..1300 {
            let now = (up.level_at(clock), down.level_at(clock));
            assert!(now.0 >= last.0 && now.1 <= last.1);
            last = now;
        }
        assert_eq!(last, (16, 0));
        // Before its start (a clock behind it wraps to ≥ 2^31) a ramp stays at its start.
        assert_eq!(up.level_at(999), 3);
    }

    #[test]
    fn parent_and_child_of_one_family_partition_the_thresholds() {
        // Every threshold is kept by exactly one member for every start level, ramp and
        // elapsed time, including a reversal: both members restart from the level they reached,
        // in the opposite direction, in the same frame (docs/STREAMING.md §6.3).
        let mut checked = 0_u64;
        for s0 in 0..=16_u8 {
            for ramp in [None, Some(FadeRamp::Up), Some(FadeRamp::Down)] {
                for duration in [0_u16, 66, 250] {
                    let start = 5_000_u32;
                    let pair = |role| match ramp {
                        None => Fade::level(role, s0),
                        Some(ramp) => Fade::ramp(role, ramp, s0, start, duration),
                    };
                    let (child, parent) = (pair(FadeRole::Child), pair(FadeRole::Parent));
                    for elapsed in 0..400_u32 {
                        let clock = start + elapsed;
                        for threshold in 0..16 {
                            assert!(
                                child.keeps(threshold, clock) != parent.keeps(threshold, clock),
                                "s0 {s0} {ramp:?} duration {duration} elapsed {elapsed} \
                                 threshold {threshold}"
                            );
                            checked += 1;
                        }
                        // A reversal at this clock keeps the partition and the level.
                        if let Some(ramp) = ramp {
                            let back = match ramp {
                                FadeRamp::Up => FadeRamp::Down,
                                FadeRamp::Down => FadeRamp::Up,
                            };
                            let level = child.level_at(clock);
                            let child2 = Fade::ramp(FadeRole::Child, back, level, clock, duration);
                            let parent2 =
                                Fade::ramp(FadeRole::Parent, back, level, clock, duration);
                            if duration > 0 {
                                assert_eq!(child2.level_at(clock), level, "continuous reversal");
                            }
                            for later in [clock, clock + 10, clock + 130, clock + 300] {
                                for threshold in 0..16 {
                                    assert!(
                                        child2.keeps(threshold, later)
                                            != parent2.keeps(threshold, later)
                                    );
                                    checked += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(checked > 1_000_000, "{checked}");
    }

    #[test]
    fn up_modes_have_three_bit_codes() {
        assert_eq!(UpMode::default(), UpMode::Legacy);
        assert_eq!(UpMode::Legacy.bits(), 0);
        assert_eq!(UpMode::PerCell.bits(), 7);
        for face in Face::ALL {
            let mode = UpMode::Face(face);
            assert_eq!(mode.bits(), face.index() as u32 + 1);
            assert_eq!(UpMode::from_bits(mode.bits()), mode);
        }
        assert_eq!(UpMode::from_bits(7 | 8), UpMode::PerCell);
        let item = GpuDrawItem {
            lod_flags: GpuDrawItem::pack_lod_flags_up(
                9,
                MeshLayer::Fluid,
                WallMask::ALL,
                UpMode::Face(Face::NegZ),
            ),
            ..GpuDrawItem::default()
        };
        assert_eq!(item.up_mode(), UpMode::Face(Face::NegZ));
        assert_eq!((item.level(), item.layer_index()), (9, 2));
        assert_eq!(item.walls(), WallMask::ALL);
        assert_eq!(item.lod_flags >> 17, 0, "bits 17-31 stay zero");
        assert_eq!(item.lod_flags & 1 << 7, 0, "bit 7 stays zero");
    }

    #[test]
    fn items_pack_and_unpack_their_fields() {
        let bounds = CellBounds {
            min: [1, 2, 3],
            max: [31, 30, 29],
        };
        assert_eq!(CellBounds::unpack(bounds.pack()), bounds);
        assert_eq!(bounds.pack() >> 30, 0);
        assert_eq!(
            CellBounds::unpack(CellBounds::CHUNK.pack()),
            CellBounds::CHUNK
        );
        let mut item = GpuDrawItem {
            lod_flags: GpuDrawItem::pack_lod_flags(20, MeshLayer::Fluid, WallMask::ALL),
            fade: Fade::FULL.pack()[0],
            ..GpuDrawItem::default()
        };
        assert_eq!(item.level(), 20);
        assert_eq!(item.layer_index(), 2);
        assert_eq!(item.walls(), WallMask::ALL);
        assert_eq!(item.cell_size(), 1 << 20);
        assert_eq!(item.draw_class(), 0);
        assert_eq!(item.segment(), 20);
        item.lod_flags = GpuDrawItem::pack_lod_flags(3, MeshLayer::Cutout, WallMask::NONE);
        assert_eq!(item.draw_class(), 1);
        assert_eq!(item.segment(), LOD_LEVELS + 3);
        item.lod_flags = GpuDrawItem::pack_lod_flags(3, MeshLayer::Opaque, WallMask::NONE);
        item.fade = Fade::new(0.25, false).pack()[0];
        assert_eq!(item.draw_class(), 1, "fading items use the cutout pipeline");
        // A ramp is class 1 even while it keeps everything; a full parent is class 0.
        let [word, start] = Fade::ramp(FadeRole::Child, FadeRamp::Up, 16, 0, 250).pack();
        (item.fade, item.reserved[0]) = (word, start);
        assert_eq!(item.draw_class(), 1);
        item.fade = Fade::level(FadeRole::Parent, 0).pack()[0] | 0x55 << 8;
        assert_eq!(item.draw_class(), 0);
        assert_eq!(item.debug_byte(), 0x55);
        item.fade = Fade::FULL.pack()[0];
        item.counts = [5 | 7 << 16, 0, 1, 0, 0, 65535 | 1024 << 16];
        assert_eq!(item.slot_count(0), 5);
        assert_eq!(item.slot_count(6), 7);
        assert_eq!(item.slot_count(5), 65535);
        assert_eq!(item.slot_count(11), 1024);
        assert_eq!(item.quad_count(), 5 + 7 + 1 + 65535 + 1024);
    }

    #[test]
    fn full_radius_never_interferes_with_wall_counts_or_flags() {
        let legacy = GpuDrawItem {
            counts: [MAX_REGULAR_RANGE_QUADS | (MAX_WALL_RANGE_QUADS << 16); 6],
            lod_flags: GpuDrawItem::pack_lod_flags_up(
                9,
                MeshLayer::Fluid,
                WallMask::ALL,
                UpMode::PerCell,
            ),
            ..GpuDrawItem::default()
        };
        let mut item = legacy;
        for radius in [1, 20480, 32768, 0x101_2345, (1 << 25) - 1, 0] {
            item.set_land_radius(radius);
            assert_eq!(item.land_radius(), radius);
            assert_eq!(item.lod_flags & 0x1ffff, legacy.lod_flags);
            for slot in 0..12 {
                assert_eq!(item.slot_count(slot), legacy.slot_count(slot));
            }
        }
        assert_eq!(item, legacy);
    }

    #[test]
    fn quad_bounds_cover_the_quads_cells() {
        for face in Face::ALL {
            let quad = PackedQuad::new([2, 3, 4], 5, 6, face, MaterialId(1), 0, false).unwrap();
            let bounds = CellBounds::of_quad(quad);
            let mut min = [u8::MAX; 3];
            let mut max = [0_u8; 3];
            for cell in quad.covered_cells() {
                for axis in 0..3 {
                    min[axis] = min[axis].min(cell[axis]);
                    max[axis] = max[axis].max(cell[axis]);
                }
            }
            assert_eq!(bounds, CellBounds { min, max }, "{face:?}");
        }
        let a = CellBounds::cell([4, 9, 1]);
        let b = CellBounds::cell([2, 12, 5]);
        assert_eq!(
            a.union(b),
            CellBounds {
                min: [2, 9, 1],
                max: [4, 12, 5]
            }
        );
    }
}
