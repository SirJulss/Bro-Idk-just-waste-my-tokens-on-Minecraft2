//! The cube frame shared by every cube source (STREAMING.md §4.2): cell centres, owner faces,
//! the chart of a face, clamped columns and the edge distance.
//!
//! # Coordinates
//! - **Lattice**: grid-local level-0 voxel coordinates, `lattice = body + o` on every axis
//!   (`o` = [`CubeShape::grid_offset`]). Cell `k` of level `L` has its centre at
//!   `c = (k + ½) · 2^L` (exact in `f64`) and the body-relative position `q = c − o`.
//! - **Owner face**: `Face::from_dominant_axis(q)` (ties to the smaller axis, a zero component
//!   counts as positive), the same rule on every level. Every owner region is a convex cone, so a
//!   box whose eight corner centres share an owner has that owner everywhere.
//! - **Chart of a face** `F` (normal axis `n`, sign `s`, tangents `u = (n + 1) % 3`,
//!   `v = (n + 2) % 3`): the *face-local* cell `(x, h, z)` is the lattice cell with `k_u = x`,
//!   `k_v = z` and `k_n = h` (`s = +`) or `k_n = −h − 1` (`s = −`): the axes permuted and the
//!   height mirrored on negative faces, the same cells on every level. The column `(x, z)` has
//!   the chart coordinates `(a, b) = (q_u, q_v)` m of its centre; the height of the cell centre
//!   above the face's reference plane is `t = centre(h) − Z_F` with `Z_F = R + o` (`s = +`) or
//!   `R − o` (`s = −`), an integer, so `t = s · q_n − R` exactly on every level.
//! - **Clamped column**: the column point on the reference cube is `P = s·R·e_n + clamp(a)·e_u +
//!   clamp(b)·e_v` (body m, clamped to `[−R, R]`), so columns beyond an edge use the edge point
//!   and the faces of an edge (or corner) evaluate the very same `P` there. The edge distance is
//!   `δ = R − max(|clamp a|, |clamp b|) ≥ 0`.

use cp_core::coords::CHUNK_SIZE;
use cp_core::det;
use cp_core::face::Face;
use cp_core::math::{DVec3, IAabb, IVec3};

use crate::error::WorldgenError;
use crate::region::{Region, centre};

/// The cube body a cube source generates (STREAMING.md §4.2). cp-app fills it from
/// `cp_universe::CubeDef` (cp-worldgen does not depend on cp-universe).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CubeShape {
    /// Edge of the cube in metres: even and at least 2. `R = edge / 2` is the distance of each
    /// face's reference surface from the cube centre.
    pub edge: u32,
    /// Shift `o` of the voxel lattice against the cube centre, voxels, the same on every axis:
    /// `lattice = body + o`.
    pub grid_offset: i32,
    /// Height of the ocean surface above the reference surface (m), negative below it.
    pub sea_level: f64,
}

impl CubeShape {
    /// The octree root level: the smallest `L` with `32 · 2^L ≥ edge / 2` (contract §2.2, the
    /// rule of `cp_universe::root_level`). Heimat (40,960 m): 10.
    #[must_use]
    pub fn root_level(&self) -> u8 {
        let half = u64::from(self.edge / 2);
        let mut level = 0_u8;
        while (u64::from(CHUNK_SIZE.unsigned_abs()) << level) < half {
            level += 1;
        }
        level
    }

    /// Half the extent of the root set in voxels, `E = 32 · 2^root_level`: the root chunks cover
    /// the lattice box `[−E, E)³`.
    #[must_use]
    pub fn root_extent(&self) -> i64 {
        i64::from(CHUNK_SIZE) << self.root_level()
    }
}

/// The validated frame of a [`CubeShape`] with the derived integers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CubeFrame {
    /// `R` (m), an integer.
    half_edge: i64,
    /// `o` (voxels).
    offset: i64,
    /// `E` (voxels).
    root_extent: i64,
    sea_level: f64,
}

impl CubeFrame {
    /// The frame of `shape`.
    ///
    /// # Errors
    /// [`WorldgenError::InvalidConfig`] for an odd or tiny edge, a sea level that is not finite,
    /// or a grid offset that moves a face of the cube out of the root set.
    pub(crate) fn new(shape: &CubeShape) -> Result<Self, WorldgenError> {
        let invalid = |message: String| Err(WorldgenError::InvalidConfig(message));
        if shape.edge < 2 || !shape.edge.is_multiple_of(2) {
            return invalid(format!(
                "cube edge {} m must be even and at least 2",
                shape.edge
            ));
        }
        if !shape.sea_level.is_finite() {
            return invalid("the sea level must be finite".to_owned());
        }
        let frame = Self {
            half_edge: i64::from(shape.edge / 2),
            offset: i64::from(shape.grid_offset),
            root_extent: shape.root_extent(),
            sea_level: shape.sea_level,
        };
        if frame.half_edge + frame.offset.abs() >= frame.root_extent {
            return invalid(format!(
                "grid offset {} moves a face of the {} m cube out of the root set",
                shape.grid_offset, shape.edge
            ));
        }
        Ok(frame)
    }

    /// `R` in metres.
    pub(crate) fn half_edge(&self) -> f64 {
        // |R| < 2^31: exact.
        self.half_edge as f64
    }

    /// `R` as an integer.
    pub(crate) fn half_edge_i(&self) -> i64 {
        self.half_edge
    }

    /// `o` in voxels.
    pub(crate) fn offset(&self) -> i64 {
        self.offset
    }

    /// `E` in voxels.
    pub(crate) fn root_extent(&self) -> i64 {
        self.root_extent
    }

    /// The sea level (m above the reference surface).
    pub(crate) fn sea_level(&self) -> f64 {
        self.sea_level
    }

    /// `Z_F`: the face-local height (m) of the reference plane of `face`, `R + o` on positive and
    /// `R − o` on negative faces.
    pub(crate) fn reference(&self, face: Face) -> i64 {
        if face.is_negative() {
            self.half_edge - self.offset
        } else {
            self.half_edge + self.offset
        }
    }

    /// `q = centre − o` of lattice cell `k` of `level` on one axis (m, exact).
    pub(crate) fn body(&self, level: u8, k: i64) -> f64 {
        centre(level, k) - self.offset as f64
    }

    /// The owner face of the lattice cell `cell` of `level`.
    pub(crate) fn owner(&self, level: u8, cell: [i64; 3]) -> Face {
        Face::from_dominant_axis(DVec3::new(
            self.body(level, cell[0]),
            self.body(level, cell[1]),
            self.body(level, cell[2]),
        ))
    }

    /// The owner face of the lattice point `lattice` (m).
    pub(crate) fn owner_of_point(&self, lattice: DVec3) -> Face {
        Face::from_dominant_axis(lattice - DVec3::splat(self.offset as f64))
    }

    /// The face-local cell `[x, h, z]` of the lattice cell `cell` in the chart of `face`.
    pub(crate) fn to_local(face: Face, cell: [i64; 3]) -> [i64; 3] {
        let (n, u, v) = (face.axis(), face.u_axis(), face.v_axis());
        let h = if face.is_negative() {
            -cell[n] - 1
        } else {
            cell[n]
        };
        [cell[u], h, cell[v]]
    }

    /// The lattice cell of the face-local cell `[x, h, z]` of `face` (inverse of
    /// [`Self::to_local`]).
    pub(crate) fn to_lattice(face: Face, local: [i64; 3]) -> [i64; 3] {
        let (n, u, v) = (face.axis(), face.u_axis(), face.v_axis());
        let mut cell = [0; 3];
        cell[u] = local[0];
        cell[v] = local[2];
        cell[n] = if face.is_negative() {
            -local[1] - 1
        } else {
            local[1]
        };
        cell
    }

    /// The face-local box (cells of the same level) of the lattice box `region` in the chart of
    /// `face`.
    pub(crate) fn local_box(face: Face, region: &Region) -> Region {
        let (n, u, v) = (face.axis(), face.u_axis(), face.v_axis());
        let (h0, h1) = if face.is_negative() {
            (-region.max[n], -region.min[n])
        } else {
            (region.min[n], region.max[n])
        };
        Region::new(
            [region.min[u], h0, region.min[v]],
            [region.max[u], h1, region.max[v]],
        )
    }

    /// Height `t` (m) of the centre of face-local cell row `h` of `level` above the reference
    /// plane of `face`: `centre(h) − Z_F`, exact.
    pub(crate) fn height_of(&self, level: u8, face: Face, h: i64) -> f64 {
        centre(level, h) - self.reference(face) as f64
    }

    /// Chart coordinates `(a, b)` (m) of the centre of face-local column `(x, z)` of `level`.
    pub(crate) fn column_coords(&self, level: u8, x: i64, z: i64) -> (f64, f64) {
        (self.body(level, x), self.body(level, z))
    }

    /// The clamped column point `P` (body m) of the chart coordinates `(a, b)` of `face` and the
    /// edge distance `δ ≥ 0` (m).
    pub(crate) fn column_point(&self, face: Face, a: f64, b: f64) -> (DVec3, f64) {
        let r = self.half_edge();
        let (a, b) = (det::clamp(a, -r, r), det::clamp(b, -r, r));
        let mut p = [0.0; 3];
        p[face.axis()] = if face.is_negative() { -r } else { r };
        p[face.u_axis()] = a;
        p[face.v_axis()] = b;
        let delta = r - det::max(a.abs(), b.abs());
        (DVec3::new(p[0], p[1], p[2]), delta)
    }

    /// The faces whose owner cones may hold a centre of a cell of `region` (cells of `level`),
    /// in [`Face::ALL`] order, and whether a single face owns all of them.
    pub(crate) fn owners(&self, level: u8, region: &Region) -> Owners {
        let lo: [f64; 3] = core::array::from_fn(|axis| self.body(level, region.min[axis]));
        let hi: [f64; 3] = core::array::from_fn(|axis| self.body(level, region.max[axis] - 1));
        // The owner regions are convex: equal owners at the eight corners hold for the box.
        let corner = |i: usize| {
            DVec3::new(
                if i & 1 == 0 { lo[0] } else { hi[0] },
                if i & 2 == 0 { lo[1] } else { hi[1] },
                if i & 4 == 0 { lo[2] } else { hi[2] },
            )
        };
        let first = Face::from_dominant_axis(corner(0));
        if (1..8).all(|i| Face::from_dominant_axis(corner(i)) == first) {
            return Owners {
                faces: [Some(first), None, None, None, None, None],
                single: true,
            };
        }
        let mut faces = [None; 6];
        let mut count = 0;
        for face in Face::ALL {
            if cone_meets_box(face, lo, hi) {
                faces[count] = Some(face);
                count += 1;
            }
        }
        Owners {
            faces,
            single: false,
        }
    }

    /// The lattice box of the cells within `half` voxels of the cube centre on every axis,
    /// `[o − half, o + half)` (checked against the voxel limits by the callers' validation).
    pub(crate) fn centred_box(&self, half: i64) -> IAabb {
        let corner = |v: i64| i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX });
        IAabb::new(
            IVec3::splat(corner(self.offset - half)),
            IVec3::splat(corner(self.offset + half)),
        )
    }
}

/// The faces that may own cells of a region ([`CubeFrame::owners`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Owners {
    faces: [Option<Face>; 6],
    /// Exactly one face owns every cell (then `faces` holds only it).
    pub(crate) single: bool,
}

impl Owners {
    /// The faces, in [`Face::ALL`] order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = Face> + '_ {
        self.faces.iter().flatten().copied()
    }
}

/// The smallest `|x|` over `[lo, hi]`.
fn min_abs(lo: f64, hi: f64) -> f64 {
    if lo <= 0.0 && hi >= 0.0 {
        0.0
    } else {
        det::min(lo.abs(), hi.abs())
    }
}

/// True when the owner cone of `face` (`s · q_n ≥ |q_u|, |q_v|`) may meet the box `[lo, hi]` of
/// body positions: a superset test (it ignores the tie rules), exact enough to skip faces.
fn cone_meets_box(face: Face, lo: [f64; 3], hi: [f64; 3]) -> bool {
    let (n, u, v) = (face.axis(), face.u_axis(), face.v_axis());
    let outward = if face.is_negative() { -lo[n] } else { hi[n] };
    outward >= 0.0 && outward >= min_abs(lo[u], hi[u]) && outward >= min_abs(lo[v], hi[v])
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_core::hash::Rng;

    fn heimat() -> CubeFrame {
        CubeFrame::new(&CubeShape {
            edge: 40_960,
            grid_offset: 1365,
            sea_level: 0.0,
        })
        .unwrap()
    }

    #[test]
    fn root_levels_and_validation() {
        let shape = |edge, grid_offset| CubeShape {
            edge,
            grid_offset,
            sea_level: 0.0,
        };
        assert_eq!(shape(40_960, 1365).root_level(), 10);
        assert_eq!(shape(40_960, 1365).root_extent(), 32_768);
        assert_eq!(shape(5500, 0).root_level(), 7);
        assert_eq!(shape(2, 0).root_level(), 0);
        assert!(CubeFrame::new(&shape(41, 0)).is_err());
        assert!(CubeFrame::new(&shape(0, 0)).is_err());
        assert!(CubeFrame::new(&shape(40_960, 12_288)).is_err());
        assert!(CubeFrame::new(&shape(40_960, -12_287)).is_ok());
        let mut nan = shape(64, 0);
        nan.sea_level = f64::NAN;
        assert!(CubeFrame::new(&nan).is_err());
        let frame = heimat();
        assert_eq!(frame.reference(Face::PosZ), 21_845);
        assert_eq!(frame.reference(Face::NegZ), 19_115);
    }

    #[test]
    fn charts_round_trip_and_heights_are_exact() {
        let frame = heimat();
        let mut rng = Rng::new(1, 1);
        for _ in 0..20_000 {
            let level = rng.range_u32(0, 11) as u8;
            let cell = [0; 3].map(|_| i64::from(rng.range_u32(0, 4096)) - 2048);
            for face in Face::ALL {
                let local = CubeFrame::to_local(face, cell);
                assert_eq!(CubeFrame::to_lattice(face, local), cell);
                // t = s·q_n − R exactly.
                let q = frame.body(level, cell[face.axis()]);
                let s = if face.is_negative() { -1.0 } else { 1.0 };
                assert_eq!(
                    frame.height_of(level, face, local[1]),
                    s * q - frame.half_edge()
                );
            }
        }
        // The face-local box of a region holds exactly the images of its cells.
        let region = Region::new([-3, 5, 7], [1, 8, 9]);
        for face in Face::ALL {
            let local = CubeFrame::local_box(face, &region);
            assert_eq!(local.volume(), region.volume());
            for y in region.min[1]..region.max[1] {
                for z in region.min[2]..region.max[2] {
                    for x in region.min[0]..region.max[0] {
                        assert!(local.contains(CubeFrame::to_local(face, [x, y, z])));
                    }
                }
            }
        }
    }

    #[test]
    fn faces_of_an_edge_share_the_clamped_point() {
        let frame = heimat();
        let r = frame.half_edge();
        let mut rng = Rng::new(2, 1);
        for _ in 0..10_000 {
            // A point beyond the +X/+Y edge.
            let (x, y, z) = (
                r + rng.range_f64(0.0, 900.0),
                r + rng.range_f64(0.0, 900.0),
                rng.range_f64(-r, r),
            );
            let (px, dx) = frame.column_point(Face::PosX, y, z);
            let (py, dy) = frame.column_point(Face::PosY, z, x);
            assert_eq!(px, py);
            assert_eq!((dx, dy), (0.0, 0.0));
            // −Z / −X / +Y corner region.
            let (p1, _) = frame.column_point(Face::NegZ, -x, y);
            let (p2, _) = frame.column_point(Face::NegX, y, -x);
            let (p3, _) = frame.column_point(Face::PosY, -x, -x);
            assert_eq!(p1, DVec3::new(-r, r, -r));
            assert_eq!(p1, p2);
            assert_eq!(p1, p3);
        }
    }

    #[test]
    fn owners_cover_every_cell_of_a_region() {
        let frame = heimat();
        let mut rng = Rng::new(3, 1);
        let o = frame.offset();
        let r = frame.half_edge_i();
        for _ in 0..400 {
            let level = rng.range_u32(0, 4) as u8;
            // Boxes around edges, corners, face centres and the cube centre.
            let around = [0; 3].map(|_| match rng.range_u32(0, 3) {
                0 => o + r,
                1 => o - r,
                _ => o,
            });
            let min: [i64; 3] = core::array::from_fn(|axis| {
                (around[axis] >> level) - i64::from(rng.range_u32(0, 12))
            });
            let max: [i64; 3] =
                core::array::from_fn(|axis| min[axis] + 1 + i64::from(rng.range_u32(0, 12)));
            let region = Region::new(min, max);
            let owners = frame.owners(level, &region);
            for y in min[1]..max[1] {
                for z in min[2]..max[2] {
                    for x in min[0]..max[0] {
                        let owner = frame.owner(level, [x, y, z]);
                        assert!(owners.iter().any(|face| face == owner), "{region:?}");
                        if owners.single {
                            assert_eq!(owners.iter().count(), 1);
                        }
                    }
                }
            }
        }
    }
}
