//! Grids, their root sets and the per-frame input (STREAMING.md §2.2 I1, §3.3).

use std::{collections::BTreeMap, sync::Arc};

use cp_core::coords::{CHUNK_SIZE, LodKey, MAX_LOD_LEVEL};
use cp_core::face::Face;
use cp_core::ids::GridId;
use cp_core::math::{DAabb, DVec3, IAabb, IVec3};
use cp_voxel::{EditReceipt, SourceShape, VoxelSnapshot};

use crate::ids::ViewId;
use crate::occlusion::Occluder;
use crate::octree::NONE;
use crate::view::{GridView, ViewDesc, ViewParams};

/// Most roots a root set may have (a guard against absurd boxes).
pub const MAX_ROOTS: usize = 4096;

/// The chunks a grid's octrees start from: every position in `[min, max]` (inclusive) at
/// `level`. Every streamed node lies below one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RootSet {
    /// Level of the roots.
    pub level: u8,
    /// Smallest root position (inclusive).
    pub min: IVec3,
    /// Largest root position (inclusive).
    pub max: IVec3,
}

impl RootSet {
    /// The root set of a body: the eight chunks `pos ∈ {−1, 0}³` at `root_level` (contract §2.2).
    #[must_use]
    pub const fn body(root_level: u8) -> Self {
        Self {
            level: root_level,
            min: IVec3::splat(-1),
            max: IVec3::splat(0),
        }
    }

    /// True for a valid set: level at most `MAX_LOD_LEVEL`, `min <= max`, every root a valid key,
    /// at most [`MAX_ROOTS`] roots.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        if self.level > MAX_LOD_LEVEL || self.min.cmpgt(self.max).any() {
            return false;
        }
        // In i64: the i32 difference of extreme bounds overflows.
        let size = self.max.as_i64vec3() - self.min.as_i64vec3() + cp_core::math::I64Vec3::ONE;
        let count = size.x.saturating_mul(size.y).saturating_mul(size.z);
        u64::try_from(count).is_ok_and(|count| count <= MAX_ROOTS as u64)
            && LodKey::new(self.level, self.min).is_valid()
            && LodKey::new(self.level, self.max).is_valid()
    }

    /// Number of roots.
    #[must_use]
    pub fn len(&self) -> usize {
        let size = self.max - self.min + IVec3::ONE;
        size.x as usize * size.y as usize * size.z as usize
    }

    /// False: a valid root set always has a root.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The roots in index order (x fastest, then z, then y).
    pub fn keys(&self) -> impl Iterator<Item = LodKey> + '_ {
        let size = self.max - self.min + IVec3::ONE;
        (0..self.len()).map(move |i| {
            let i = i as i32;
            let x = i % size.x;
            let z = (i / size.x) % size.z;
            let y = i / (size.x * size.z);
            LodKey::new(self.level, self.min + IVec3::new(x, y, z))
        })
    }

    /// Index of the root at `pos` in [`RootSet::keys`] order, if it is one.
    #[must_use]
    pub fn index_of(&self, pos: IVec3) -> Option<usize> {
        if pos.cmplt(self.min).any() || pos.cmpgt(self.max).any() {
            return None;
        }
        let size = self.max - self.min + IVec3::ONE;
        let local = pos - self.min;
        Some((local.x + local.z * size.x + local.y * size.x * size.z) as usize)
    }

    /// True when `key` lies in the subtree of a root.
    #[must_use]
    pub fn contains(&self, key: LodKey) -> bool {
        key.ancestor_at(self.level)
            .is_some_and(|root| self.index_of(root.pos).is_some())
    }

    /// The level-0 voxels covered by the roots.
    #[must_use]
    pub fn aabb_voxels(&self) -> IAabb {
        let extent = CHUNK_SIZE << self.level;
        IAabb::new(self.min * extent, (self.max + IVec3::ONE) * extent)
    }
}

/// A grid's cube (bodies): its centre and half edge `R`, for the cube-edge silhouette band and the
/// skyline altitude (§7.2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CubeFrame {
    /// Centre of the cube, lattice m (a body: `grid_offset` on every axis).
    pub centre: DVec3,
    /// Half edge `R`, m.
    pub half_edge: f64,
}

impl CubeFrame {
    /// Eye-side faces (bit `Face::index`): `s · (e_n − c_n) > R`.
    #[must_use]
    pub fn eye_side(&self, eye: DVec3) -> u8 {
        let q = eye - self.centre;
        let mut bits = 0;
        for face in Face::ALL {
            let s = if face.is_negative() { -1.0 } else { 1.0 };
            if s * q[face.axis()] > self.half_edge {
                bits |= 1 << face.index();
            }
        }
        bits
    }

    /// Altitude of `eye` above the reference surface: `‖e − c‖∞ − R`, m.
    #[must_use]
    pub fn altitude(&self, eye: DVec3) -> f64 {
        let q = (eye - self.centre).abs();
        cp_core::det::max(cp_core::det::max(q.x, q.y), q.z) - self.half_edge
    }

    /// Keep a view's previous role through small changes of altitude.
    /// On first sight use the same midpoint as a stateless forecast.
    pub(crate) fn secondary(&self, eye: DVec3, previous: Option<bool>) -> bool {
        let altitude = self.altitude(eye);
        match previous {
            None => altitude > self.half_edge,
            Some(false) => altitude >= 1.1 * self.half_edge,
            Some(true) => altitude > 0.9 * self.half_edge,
        }
    }

    /// The silhouette edges for the eye-side faces `eye_side`: edges joining an eye-side and a
    /// non-eye-side face, as `(axis a, sign a, axis b, sign b)` with `a < b`.
    pub(crate) fn silhouette_edges(eye_side: u8) -> impl Iterator<Item = (usize, f64, usize, f64)> {
        let mut edges = Vec::new();
        for a in 0..3 {
            for b in a + 1..3 {
                for (na, nb) in [(false, false), (false, true), (true, false), (true, true)] {
                    let fa = Face::from_axis(a, na);
                    let fb = Face::from_axis(b, nb);
                    let side_a = eye_side & (1 << fa.index()) != 0;
                    let side_b = eye_side & (1 << fb.index()) != 0;
                    if side_a != side_b {
                        let sa = if na { -1.0 } else { 1.0 };
                        let sb = if nb { -1.0 } else { 1.0 };
                        edges.push((a, sa, b, sb));
                    }
                }
            }
        }
        edges.into_iter()
    }

    /// The box of half-width `w` around the edge `(a, sa, b, sb)`, lattice m.
    pub(crate) fn edge_box(&self, edge: (usize, f64, usize, f64), w: f64) -> DAabb {
        let (a, sa, b, sb) = edge;
        let c = 3 - a - b;
        let r = self.half_edge;
        let mut min = DVec3::ZERO;
        let mut max = DVec3::ZERO;
        min[a] = sa * r - w;
        max[a] = sa * r + w;
        min[b] = sb * r - w;
        max[b] = sb * r + w;
        min[c] = -r - w;
        max[c] = r + w;
        DAabb::new(min + self.centre, max + self.centre)
    }
}

/// A grid as the streamer is told about it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridDesc {
    /// The grid.
    pub grid: GridId,
    /// Its roots.
    pub roots: RootSet,
    /// Persistent salt of the disk-cache key (`cp_core::hash::hash_str(body key)` for bodies;
    /// `None` for constructs, which never use the disk cache). A `BodyId` never enters it.
    pub cache_salt: Option<u64>,
    /// The cube of a body (silhouette band, skylines), `None` otherwise.
    pub cube: Option<CubeFrame>,
}

/// One grid's input for one frame.
#[derive(Clone, Copy, Debug)]
pub struct GridFrame<'a> {
    /// The grid.
    pub grid: GridId,
    /// The latest snapshot.
    pub snapshot: &'a Arc<VoxelSnapshot>,
    /// The edit receipts produced since the previous frame, in apply order.
    pub receipts: &'a [EditReceipt],
    /// The views looking at this grid, in this grid's lattice frame.
    pub views: &'a [GridView],
}

/// The input of one [`crate::Streamer::update`].
#[derive(Clone, Copy, Debug)]
pub struct StreamFrame<'a> {
    /// Frame index, increasing by one per frame (Deterministic mode relies on it).
    pub frame: u64,
    /// The frame clock in ms that cp-app passes to `VoxelRenderer::set_clock_ms` for the same
    /// frame (wrapping); ramps are timed by it.
    pub clock_ms: u32,
    /// True when the renderer resets its TAA history in this frame: transitions are instant.
    pub taa_cut: bool,
    /// Every view of the frame, exactly one of them Primary.
    pub views: &'a [ViewDesc],
    /// Every grid's input.
    pub grids: &'a [GridFrame<'a>],
}

/// The previous frame's state of one view of a grid (odometer and full-walk triggers).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ViewMemo {
    pub id: ViewId,
    pub eye: DVec3,
    pub ahead: DVec3,
    pub eye_side: u8,
    pub inside_occluder: bool,
    pub rotation: cp_core::math::DQuat,
    pub focal: f64,
    pub fov_y: f64,
    pub aspect: f64,
    pub bias: f64,
    pub land_pressure: bool,
    pub reserve: f64,
    pub sky_pixel: f64,
    pub kind: crate::view::ViewKind,
    /// The demand frustum of a Frustum view (its re-marking when it moves).
    pub demand: Option<cp_core::math::Frustum>,
}

/// The streamer's state of one grid.
pub(crate) struct GridState {
    /// What the grid is.
    pub desc: GridDesc,
    /// The latest snapshot.
    pub snapshot: Arc<VoxelSnapshot>,
    /// The base's declared shape (constant for the source's lifetime).
    pub shape: Option<SourceShape>,
    /// The root node per root index ([`RootSet::keys`] order).
    pub roots: Vec<u32>,
    /// Sink members of this grid, in the key order of Streamer::drawn (L37 (7)).
    /// Only membership is indexed. Display, upload and mesh state stay on the node.
    pub held_by_key: BTreeMap<LodKey, u32>,
    /// The core occluder (§7.4).
    pub occluder: Occluder,
    /// This frame's drawing views, sorted by id.
    pub views: Vec<ViewParams>,
    /// The previous frame's views.
    pub memo: Vec<ViewMemo>,
    /// Eye travel and bias drift are in this grid's coordinates (H-D2).
    pub odo: crate::octree::Odometer,
    /// True until every cut leaf of the grid has been ready once (§7.6 bootstrap).
    pub bootstrap: bool,
    /// The current skyline nodes.
    pub skyline: Vec<u32>,
}

impl GridState {
    /// A grid with no nodes yet.
    pub(crate) fn new(desc: GridDesc, snapshot: Arc<VoxelSnapshot>) -> Self {
        let shape = snapshot.shape();
        let occluder = Occluder::new(shape.as_ref(), desc.roots.level, &snapshot);
        Self {
            desc,
            shape,
            roots: vec![NONE; desc.roots.len()],
            held_by_key: BTreeMap::new(),
            occluder,
            snapshot,
            views: Vec::new(),
            memo: Vec::new(),
            odo: crate::octree::Odometer::default(),
            bootstrap: true,
            skyline: Vec::new(),
        }
    }

    /// The root node containing `key`, if `key` lies below the root set.
    pub(crate) fn root_of(&self, key: LodKey) -> Option<u32> {
        let root = key.ancestor_at(self.desc.roots.level)?;
        let index = self.desc.roots.index_of(root.pos)?;
        let n = self.roots[index];
        (n != NONE).then_some(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_roots() {
        let roots = RootSet::body(10);
        assert!(roots.is_valid());
        assert_eq!(roots.len(), 8);
        let keys: Vec<LodKey> = roots.keys().collect();
        assert_eq!(keys[0], LodKey::new(10, IVec3::splat(-1)));
        assert_eq!(keys[7], LodKey::new(10, IVec3::splat(0)));
        for (i, key) in keys.iter().enumerate() {
            assert_eq!(roots.index_of(key.pos), Some(i));
        }
        assert_eq!(
            roots.aabb_voxels(),
            IAabb::new(IVec3::splat(-32768), IVec3::splat(32768))
        );
        assert!(roots.contains(LodKey::new(0, IVec3::new(-1024, 1023, 0))));
        assert!(!roots.contains(LodKey::new(0, IVec3::new(1024, 0, 0))));
        assert!(!roots.contains(LodKey::new(11, IVec3::ZERO)));
        assert!(
            !RootSet {
                level: 3,
                min: IVec3::ONE,
                max: IVec3::ZERO
            }
            .is_valid()
        );
    }

    #[test]
    fn extreme_root_sets_are_invalid_without_overflow() {
        // The i32 difference `max - min` of these bounds overflows; the check works in i64.
        let huge = RootSet {
            level: 3,
            min: IVec3::splat(i32::MIN),
            max: IVec3::splat(i32::MAX),
        };
        assert!(!huge.is_valid());
        let long = RootSet {
            level: 0,
            min: IVec3::new(i32::MIN, 0, 0),
            max: IVec3::new(i32::MAX, 0, 0),
        };
        assert!(!long.is_valid());
        // 4096 roots are allowed, 4097 are not.
        let max = RootSet {
            level: 4,
            min: IVec3::new(-8, -8, -8),
            max: IVec3::new(7, 7, 7),
        };
        assert!(max.is_valid());
        assert!(
            !RootSet {
                max: IVec3::new(8, 7, 7),
                ..max
            }
            .is_valid()
        );
    }

    #[test]
    fn eye_side_faces_and_silhouette_edges() {
        let cube = CubeFrame {
            centre: DVec3::splat(1365.0),
            half_edge: 20_480.0,
        };
        // On the +Z face: only +Z is eye-side; its four edges are the silhouette.
        let ground = DVec3::new(1365.0, 1365.0, 1365.0 + 20_490.0);
        assert_eq!(cube.eye_side(ground), 1 << Face::PosZ.index());
        assert_eq!(
            CubeFrame::silhouette_edges(cube.eye_side(ground)).count(),
            4
        );
        assert!((cube.altitude(ground) - 10.0).abs() < 1e-9);
        // Towards a corner: three eye-side faces, six limb edges.
        let corner = DVec3::splat(1365.0 + 60_000.0);
        assert_eq!(
            CubeFrame::silhouette_edges(cube.eye_side(corner)).count(),
            6
        );
        // Inside the cube: no eye-side face, no silhouette.
        assert_eq!(
            CubeFrame::silhouette_edges(cube.eye_side(cube.centre)).count(),
            0
        );
        let edge = cube.edge_box((0, 1.0, 2, 1.0), 256.0);
        assert!(edge.contains(DVec3::new(1365.0 + 20_480.0, 1365.0, 1365.0 + 20_480.0)));
    }
}
