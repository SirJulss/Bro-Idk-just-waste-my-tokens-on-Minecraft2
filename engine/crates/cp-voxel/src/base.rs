//! The generator interface (contract §5.1): what a grid's procedurally generated base world
//! looks like, at any LOD level.
//!
//! `cp-worldgen` implements [`BaseSource`]; `cp-voxel` composes its output with player edits
//! ([`crate::EditStore`]) and caches it ([`crate::VoxelWorld`]).
//!
//! # Cell coordinates
//! A cell of level `L` with integer coordinates `c` covers the level-0 voxels
//! `[c * 2^L, (c + 1) * 2^L)` on every axis; level-0 cells are voxels. The chunk `key` covers
//! the level-`key.level` cells [`chunk_cells`]`(key)` = `[key.pos * 32, key.pos * 32 + 32)`.
//! Regions passed to [`BaseSource::fill`] are half-open boxes of such cells and are laid out
//! x fastest, then z, then y, like the cells of a chunk (contract §2.2).

use cp_core::coords::{CHUNK_SIZE, LodKey};
use cp_core::hash::{hash_bytes, hash_combine};
use cp_core::ids::BlockStateId;
use cp_core::math::{IAabb, IVec3};

/// Identifies the generator that produces a grid's base world (contract §5.1, §6).
///
/// Generator output for a given `(GeneratorIdentity, LodKey)` is identical on every machine
/// (contract §2.5 rule 6). A save pins the identity per body; every change of generator output
/// bumps `version`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GeneratorIdentity {
    /// Stable name of the generator, e.g. `"cubeplanet:flat"`.
    pub key: String,
    /// Output version of the generator; bumped on every change of its output.
    pub version: u32,
    /// World seed.
    pub seed: u64,
    /// Hash of every input besides key, version and seed that decides the output: parameters,
    /// palettes, body shape and baked macro maps (contract §5.1).
    pub macro_hash: u64,
}

impl GeneratorIdentity {
    /// A deterministic 64-bit hash of all four fields, for cache keys (contract §6).
    ///
    /// Fixed recipe, identical on every machine: FNV-1a over the UTF-8 key, then
    /// [`hash_combine`] with the version, the seed and the macro hash in this order. Pinned by a
    /// test; it must never change.
    #[must_use]
    pub fn stable_hash(&self) -> u64 {
        let mut hash = hash_bytes(self.key.as_bytes());
        hash = hash_combine(hash, u64::from(self.version));
        hash = hash_combine(hash, self.seed);
        hash_combine(hash, self.macro_hash)
    }
}

/// Conservative classification of a chunk at its level (contract §5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NodeClass {
    /// Every cell of the chunk is air.
    Empty,
    /// Every cell of the chunk is `OPAQUE`.
    Opaque,
    /// Anything else; always an allowed answer.
    Mixed,
}

/// Error of [`BaseSource::fill`]: the caller's cancel callback returned `true` and the
/// generator stopped. The contents of the output buffer are unspecified.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, thiserror::Error)]
#[error("base generation was cancelled")]
pub struct Cancelled;

/// Conservative O(1) shape of a base world, valid at every level (STREAMING.md §3.2): two
/// boxes in lattice voxels (grid-local level-0 coordinates, half-open like every [`IAabb`]).
///
/// The cell `k` of level `L` has its centre at `(k + ½) · 2^L` on every axis. For every level
/// the boxes promise:
/// - **core:** every cell whose centre lies strictly inside `core` (`core.min < centre <
///   core.max` on every axis) is `OPAQUE`;
/// - **hull:** every cell whose centre lies outside the closed box `[hull.min, hull.max]`
///   (`centre < hull.min` or `centre > hull.max` on some axis) is air. An empty `hull`
///   ([`IAabb::is_empty`]) promises air everywhere.
///
/// A centre on a face of a box is covered by neither promise, so a box rounded outwards (hull)
/// or inwards (core) to whole voxels is valid under any reading of its faces. `core` lies
/// inside `hull` or is empty. A shape never contradicts the source's `fill`, `classify` or
/// `subtree_empty`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SourceShape {
    /// Every cell of every level whose centre lies strictly inside `core` is `OPAQUE`.
    pub core: IAabb,
    /// Every cell of every level whose centre lies outside the closed `hull` is air.
    pub hull: IAabb,
}

/// The doubled cell centres of a chunk along one axis, in lattice voxels: `first`, `first +
/// step`, …, `last` (32 values), `2 · centre = (2k + 1) · 2^L` for the cells `k` of the chunk.
/// Doubled so that they are integers on every level; `i64` because they reach `±2^31`.
#[derive(Clone, Copy)]
struct CentreSpan {
    first: i64,
    last: i64,
    step: i64,
}

impl CentreSpan {
    /// The span of `key` (a valid key) on `axis`.
    fn of(key: LodKey, axis: usize) -> Self {
        let level = u32::from(key.level);
        let cells = i64::from(key.pos[axis]) * i64::from(CHUNK_SIZE);
        Self {
            first: (2 * cells + 1) << level,
            last: (2 * (cells + i64::from(CHUNK_SIZE) - 1) + 1) << level,
            step: 2 << level,
        }
    }

    /// True when every centre lies strictly between `min` and `max`.
    fn strictly_inside(self, min: i32, max: i32) -> bool {
        2 * i64::from(min) < self.first && self.last < 2 * i64::from(max)
    }

    /// True when some centre lies in the closed interval `[min, max]`.
    fn meets_closed(self, min: i32, max: i32) -> bool {
        let (low, high) = (2 * i64::from(min), 2 * i64::from(max));
        if self.last < low || self.first > high {
            return false;
        }
        // The smallest centre >= low exists (last >= low) and is at most `last`.
        let smallest = if low <= self.first {
            self.first
        } else {
            let below = low - self.first;
            self.first + (below + self.step - 1) / self.step * self.step
        };
        smallest <= high
    }
}

impl SourceShape {
    /// A world without any solid cell: empty core and hull.
    pub const ALL_AIR: Self = Self {
        core: IAabb::EMPTY,
        hull: IAabb::EMPTY,
    };

    /// The class of the chunk `key` at its level that the shape alone proves, O(1):
    /// `Some(Empty)` when no cell centre of the chunk lies in the closed hull, `Some(Opaque)`
    /// when every one lies strictly inside the core, `None` otherwise (and for invalid keys or
    /// a shape whose core leaves its hull). Never `Some(Mixed)`.
    #[must_use]
    pub fn class_of(&self, key: LodKey) -> Option<NodeClass> {
        if !key.is_valid() {
            return None;
        }
        let spans = [0, 1, 2].map(|axis| CentreSpan::of(key, axis));
        let empty = self.hull.is_empty()
            || (0..3)
                .any(|axis| !spans[axis].meets_closed(self.hull.min[axis], self.hull.max[axis]));
        let opaque = (0..3)
            .all(|axis| spans[axis].strictly_inside(self.core.min[axis], self.core.max[axis]));
        match (empty, opaque) {
            (true, false) => Some(NodeClass::Empty),
            (false, true) => Some(NodeClass::Opaque),
            _ => None,
        }
    }

    /// True when the voxel box of `key` ([`LodKey::aabb_voxels`]) shares no voxel with the
    /// hull: then every cell of `key` and of every descendant, at every level, is air (their
    /// centres lie strictly inside the voxel box). O(1); `false` for invalid keys.
    #[must_use]
    pub fn subtree_empty(&self, key: LodKey) -> bool {
        key.is_valid() && (self.hull.is_empty() || !key.aabb_voxels().intersects(&self.hull))
    }
}

/// A render source that also exposes the next finer cells to the mesher.
/// The edit pyramid must use the same parent rule as the unedited fill.
pub trait Subdivision {
    /// The underlying source, including the native coarse rows at joints.
    fn unrefined(&self) -> &dyn BaseSource;
    /// State of a parent with at least one explicit child override.
    fn parent_state(&self, cell: IVec3, children: [BlockStateId; 8]) -> BlockStateId;
    /// Fine cells beyond each chunk face read by this mesh, including its halo.
    fn fine_padding(&self) -> i32;
}

/// A deterministic base world: the generator interface implemented by `cp-worldgen`
/// (contract §5.1).
///
/// Rules for implementors: a cell at level `L` is solid iff the generator's band-limited field
/// at the cell centre says so (the same rule on every level, no bias); features are placed
/// independently of the level and evaluated pull-based within a declared maximum radius; every
/// feature class names the coarsest level at which it is still rasterised and its stand-in
/// above it. Output for a given `(identity, level, cell)` never depends on the region that
/// was asked for, on the thread or on the machine. Never returns
/// [`BlockStateId::UNCHANGED`].
pub trait BaseSource: Send + Sync {
    /// The identity that determines this source's output.
    fn identity(&self) -> &GeneratorIdentity;
    /// Optional mesh subdivision at this parent level.
    fn subdivision(&self, _level: u8) -> Option<&dyn Subdivision> {
        None
    }
    /// Fills `out` with the cells of `region` (cells of `level`, x fastest, then z, then y).
    ///
    /// `out.len()` equals the region's cell count ([`region_volume`]); `region` is not empty.
    /// Implementations poll `cancel` at a coarse granularity (per column or row) and return
    /// [`Cancelled`] as soon as it returns `true`.
    ///
    /// Cost: callers fill without asking [`BaseSource::classify`] first, so regions an
    /// implementation can decide without evaluating its field (for example all air above
    /// every terrain, feature and water level) should take a fast path here. Fills of a few
    /// cells (`cp-voxel` asks for at most 3³ around an edit) should cost about as much as
    /// those cells' columns.
    fn fill(
        &self,
        level: u8,
        region: IAabb,
        out: &mut [BlockStateId],
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), Cancelled>;
    /// Exact-conservative for THIS chunk at its level: Empty ⇒ every cell is air,
    /// Opaque ⇒ every cell is OPAQUE. Mixed is always allowed.
    ///
    /// A pure function of the key, like `fill`: `cp-voxel` memoises the answer per edited
    /// chunk. Cost: implementations decide analytically where they can; for chunks they
    /// cannot (typically those that cross the surface) it may cost as much as evaluating the
    /// field over the chunk's columns, i.e. about as much as a `fill` of the chunk. Callers
    /// with a time budget must not assume it is cheap.
    fn classify(&self, key: LodKey) -> NodeClass;
    /// Conservative: true only if no cell of any descendant at any level is non-air.
    fn subtree_empty(&self, key: LodKey) -> bool;
    /// The declared shape of the whole base world ([`SourceShape`]), or `None` (the default)
    /// when the source declares none.
    ///
    /// Must be O(1) and constant for the source's lifetime: streaming plans with it on the
    /// frame thread, which never evaluates a generator field (STREAMING.md I6). It never
    /// contradicts `fill`, `classify` or `subtree_empty`.
    fn shape(&self) -> Option<SourceShape> {
        None
    }
}

/// The level-`key.level` cells of the chunk `key`: `[key.pos * 32, key.pos * 32 + 32)`.
#[inline]
#[must_use]
pub fn chunk_cells(key: LodKey) -> IAabb {
    let min = key.pos * CHUNK_SIZE;
    IAabb::new(min, min + IVec3::splat(CHUNK_SIZE))
}

/// The cells of the chunk `key` plus a one-cell halo on every side (34³ cells of
/// `key.level`), the region a [`crate::PaddedChunk`] is filled from.
#[inline]
#[must_use]
pub fn padded_cells(key: LodKey) -> IAabb {
    chunk_cells(key).expand(1)
}

/// Number of cells in `region`; 0 for an empty region.
#[inline]
#[must_use]
pub fn region_volume(region: IAabb) -> usize {
    if region.is_empty() {
        return 0;
    }
    let size = region.size();
    // Sizes are positive here; 64-bit targets only (contract §2.5), so the product fits.
    size.x as usize * size.y as usize * size.z as usize
}

/// Index of the cell `cell` inside the `fill` layout of `region` (x fastest, then z, then y).
///
/// `cell` must lie inside `region`.
#[inline]
#[must_use]
pub fn region_index(region: IAabb, cell: IVec3) -> usize {
    debug_assert!(region.contains(cell), "cell outside the region");
    let size = region.size();
    let local = cell - region.min;
    local.x as usize
        + local.z as usize * size.x as usize
        + local.y as usize * size.x as usize * size.z as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regions_of_a_chunk() {
        let key = LodKey::new(3, IVec3::new(-1, 0, 2));
        assert_eq!(
            chunk_cells(key),
            IAabb::new(IVec3::new(-32, 0, 64), IVec3::new(0, 32, 96))
        );
        assert_eq!(
            padded_cells(key),
            IAabb::new(IVec3::new(-33, -1, 63), IVec3::new(1, 33, 97))
        );
        assert_eq!(region_volume(chunk_cells(key)), 32 * 32 * 32);
        assert_eq!(region_volume(padded_cells(key)), 34 * 34 * 34);
        assert_eq!(region_volume(IAabb::EMPTY), 0);
        let region = padded_cells(key);
        assert_eq!(region_index(region, region.min), 0);
        assert_eq!(region_index(region, region.min + IVec3::X), 1);
        assert_eq!(region_index(region, region.min + IVec3::Z), 34);
        assert_eq!(region_index(region, region.min + IVec3::Y), 34 * 34);
        assert_eq!(
            region_index(region, region.max - IVec3::ONE),
            34 * 34 * 34 - 1
        );
    }

    #[test]
    fn identity_hash_is_pinned() {
        let identity = GeneratorIdentity {
            key: "cubeplanet:flat".to_owned(),
            version: 1,
            seed: 42,
            macro_hash: 0,
        };
        let hash = identity.stable_hash();
        // Recomputed from the documented recipe.
        let expected = hash_combine(
            hash_combine(hash_combine(hash_bytes(b"cubeplanet:flat"), 1), 42),
            0,
        );
        assert_eq!(hash, expected);
        let mut other = identity.clone();
        other.version = 2;
        assert_ne!(other.stable_hash(), hash);
        let mut other = identity.clone();
        other.seed = 43;
        assert_ne!(other.stable_hash(), hash);
        let mut other = identity;
        other.macro_hash = 1;
        assert_ne!(other.stable_hash(), hash);
    }

    #[test]
    fn cancelled_is_an_error() {
        let error: Box<dyn std::error::Error> = Box::new(Cancelled);
        assert_eq!(error.to_string(), "base generation was cancelled");
    }

    fn cube(min: i32, max: i32) -> IAabb {
        IAabb::new(IVec3::splat(min), IVec3::splat(max))
    }

    /// The class of the definition, from every cell centre of the chunk as `f64` (exact here).
    fn reference_class(shape: &SourceShape, key: LodKey) -> Option<NodeClass> {
        let size = f64::from(key.cell_size());
        let inside_core = |c: [f64; 3]| {
            (0..3)
                .all(|a| f64::from(shape.core.min[a]) < c[a] && c[a] < f64::from(shape.core.max[a]))
        };
        let in_closed_hull = |c: [f64; 3]| {
            !shape.hull.is_empty()
                && (0..3).all(|a| {
                    f64::from(shape.hull.min[a]) <= c[a] && c[a] <= f64::from(shape.hull.max[a])
                })
        };
        let (mut any_in_hull, mut all_in_core) = (false, true);
        for index in 0..32 * 32 * 32 {
            let local = IVec3::new(index & 31, (index >> 10) & 31, (index >> 5) & 31);
            let cell = key.pos * CHUNK_SIZE + local;
            let centre = [0, 1, 2].map(|axis| (f64::from(cell[axis]) + 0.5) * size);
            any_in_hull |= in_closed_hull(centre);
            all_in_core &= inside_core(centre);
        }
        match (!any_in_hull, all_in_core) {
            (true, false) => Some(NodeClass::Empty),
            (false, true) => Some(NodeClass::Opaque),
            _ => None,
        }
    }

    #[test]
    fn shape_classes_follow_the_cell_centres() {
        // Faces on cell centres of level 1 (odd coordinates), 2 (2 mod 4), 3 (4 mod 8) and 4
        // (8 mod 16), a large core and two all-air shapes.
        let shapes = [
            SourceShape {
                core: IAabb::new(IVec3::new(-63, -2, -12), IVec3::new(65, 98, 200)),
                hull: IAabb::new(IVec3::new(-97, -130, -40), IVec3::new(131, 166, 264)),
            },
            SourceShape {
                core: IAabb::new(IVec3::new(-300, -250, -330), IVec3::new(310, 290, 270)),
                hull: IAabb::new(IVec3::new(-400, -380, -420), IVec3::new(390, 410, 350)),
            },
            SourceShape {
                core: IAabb::EMPTY,
                hull: cube(-12, 20),
            },
            SourceShape::ALL_AIR,
        ];
        let mut seen = [0_usize; 3];
        for shape in &shapes {
            for level in 0..=4_u8 {
                for x in -3..3 {
                    for y in -3..3 {
                        for z in -3..3 {
                            let key = LodKey::new(level, IVec3::new(x, y, z));
                            let class = shape.class_of(key);
                            assert_eq!(class, reference_class(shape, key), "{shape:?} {key:?}");
                            seen[match class {
                                Some(NodeClass::Empty) => 0,
                                Some(NodeClass::Opaque) => 1,
                                _ => 2,
                            }] += 1;
                            if shape.subtree_empty(key) {
                                assert_eq!(class, Some(NodeClass::Empty), "{key:?}");
                            }
                        }
                    }
                }
            }
        }
        assert!(seen.iter().all(|&count| count > 20), "{seen:?}");
    }

    #[test]
    fn shape_faces_are_covered_by_neither_promise() {
        // Level-1 centres of chunk 0 lie at 1, 3, ..., 63 m.
        let key = LodKey::new(1, IVec3::ZERO);
        let hull = cube(-64, 128);
        let opaque = |core| SourceShape { core, hull }.class_of(key);
        assert_eq!(opaque(cube(0, 64)), Some(NodeClass::Opaque));
        assert_eq!(opaque(cube(1, 64)), None, "a centre on the min face");
        assert_eq!(opaque(cube(0, 63)), None, "a centre on the max face");
        // Level-1 centres of chunk 1 lie at 65, ..., 127 m.
        let key = LodKey::new(1, IVec3::new(1, 0, 0));
        let empty = |hull| {
            SourceShape {
                core: IAabb::EMPTY,
                hull,
            }
            .class_of(key)
        };
        assert_eq!(empty(cube(-64, 64)), Some(NodeClass::Empty));
        assert_eq!(empty(cube(-64, 65)), None, "a centre on the max face");
        let from_x = |x| IAabb::new(IVec3::new(x, -64, -64), IVec3::new(200, 128, 128));
        assert_eq!(empty(from_x(127)), None, "a centre on the min face");
        assert_eq!(empty(from_x(128)), Some(NodeClass::Empty));
        // An empty hull is all air, whatever its corners.
        let degenerate = IAabb::new(IVec3::splat(65), IVec3::splat(65));
        assert_eq!(empty(degenerate), Some(NodeClass::Empty));
    }

    #[test]
    fn shape_subtrees_and_invalid_keys() {
        let shape = SourceShape {
            core: cube(0, 16),
            hull: cube(-32, 32),
        };
        // Chunks whose voxel boxes touch the hull only at a face lie outside it.
        assert!(shape.subtree_empty(LodKey::new(0, IVec3::new(1, 0, 0))));
        assert!(shape.subtree_empty(LodKey::new(0, IVec3::new(0, -2, 0))));
        assert!(!shape.subtree_empty(LodKey::new(0, IVec3::new(-1, 0, 0))));
        assert!(!shape.subtree_empty(LodKey::new(5, IVec3::new(-1, -1, -1))));
        assert!(SourceShape::ALL_AIR.subtree_empty(LodKey::new(20, IVec3::new(-1, 0, 0))));
        assert_eq!(
            SourceShape::ALL_AIR.class_of(LodKey::new(20, IVec3::new(-32, 31, 0))),
            Some(NodeClass::Empty)
        );
        // Invalid keys are unknown.
        for key in [
            LodKey::new(21, IVec3::ZERO),
            LodKey::new(0, IVec3::new(1 << 25, 0, 0)),
        ] {
            assert_eq!(SourceShape::ALL_AIR.class_of(key), None, "{key:?}");
            assert!(!SourceShape::ALL_AIR.subtree_empty(key), "{key:?}");
        }
        // A core outside its hull contradicts itself: nothing is claimed.
        let broken = SourceShape {
            core: cube(100, 300),
            hull: cube(-10, 10),
        };
        assert_eq!(broken.class_of(LodKey::new(1, IVec3::new(2, 2, 2))), None);
    }
}
