//! The landmarks of Heimat (STREAMING.md §4.5), placed on `+Z` relative to the start point S:
//! six stone towers along `+u`, two stone fins along `+v` and a stone plaza along `−u` with the
//! E1 structure set (pillar, one-thick wall, beam, hollow cube and tree, the layout of
//! [`crate::StructureField`]) on it.
//!
//! A landmark is a box of lattice voxels (the structure tree its trunk and crown). It is exact
//! on level 0; on coarser levels a cell is landmark iff the box meets the cell (contract §8,
//! "slightly inflated"), and the tree is kept conservatively like the structure field's.
//!
//! # The plaza
//! The plaza is a dry, open site whatever the terrain there: its top surface lies at least 1 m
//! above the sea level and no lower than the highest level-0 ground of its footprint, rounded up
//! to a boundary of the level-3 cells, and the structure set's origin is snapped to their grid
//! (the plaza's centre moves at most 4 m from 200 m along `−u`), so that the set stands on the
//! plaza on levels 0–3 exactly as the E1 structure field's first copy stands on its ground.
//! Above the plaza its site (the footprint and the structure set) is cleared: on every level
//! every cell whose centre lies over the site, above the plaza's top and below the highest any
//! terrain or feature reaches is air (the point rule of the terrain, applied to the removal).
//! The boxes are drawn over whatever the terrain or the clearing left; the structure tree
//! grows into the cells that are air after them.

use cp_core::det;
use cp_core::face::Face;
use cp_core::ids::BlockStateId;
use cp_core::math::{IAabb, IVec3};

use super::field::CubeField;
use super::shape::CubeFrame;
use super::surface::last_row_below;
use super::trees::Exclusion;
use crate::error::WorldgenError;
use crate::palette::TerrainPalette;
use crate::region::{Region, ceil_div, cells_overlapping, floor_div};
use crate::structures::{LAYOUT, LAYOUT_TREE, StructureKind};
use crate::trees::{TREE_CANOPY_MAX_LEVEL, TREE_MAX_RADIUS, Tree};

/// What a [`Landmark`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LandmarkKind {
    /// A stone tower of 8 × 8 m standing `height_m` above the ground at its centre.
    Tower {
        /// Height above the ground at the tower's centre column (m).
        height_m: u32,
    },
    /// A stone wall 2 m thick (along `v`), 128 m long (along `u`) and 96 m high.
    Fin,
    /// The 120 × 120 m stone plaza that carries the structure set: its top surface lies at least
    /// 1 m above the sea level and no lower than the highest ground of its footprint, and the
    /// site above it is clear.
    Plaza,
    /// One shape of the E1 structure set on the plaza (logs; the tree with leaves).
    Structure(StructureKind),
}

/// One landmark of a [`crate::CubeHillsSource`]: its kind, its face and the lattice voxels it
/// occupies (half-open; it touches every side of the box).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Landmark {
    /// What it is.
    pub kind: LandmarkKind,
    /// The face it stands on.
    pub face: Face,
    /// Its voxels, lattice coordinates (body + grid offset), half-open.
    pub bounds: IAabb,
}

/// Towers: distance from S along `+u` (m) and height above the ground (m).
const TOWERS: [(i64, u32); 6] = [
    (400, 64),
    (1000, 96),
    (2000, 128),
    (4000, 192),
    (8000, 256),
    (12_000, 256),
];
/// Tower footprint (m).
const TOWER_SIDE: i64 = 8;
/// Fins: distance from S along `+v` (m); thickness, length and height (m).
const FINS: [i64; 2] = [1500, 6000];
const FIN_SIZE: (i64, i64, i64) = (2, 128, 96);
/// The plaza: distance from S along `−u` and side (m).
const PLAZA_DISTANCE: i64 = 200;
const PLAZA_SIDE: i64 = 120;
/// The structure set's layout origin lies this far (m) before the plaza's centre along `u` and
/// `v`: the layout's `x` range `[8, 129)` covers the plaza's (and one metre of the tree's crown
/// beyond it), its `z` range `[4, 13)` lies around the plaza's centre line.
const LAYOUT_OFFSET: [i64; 2] = [68, 8];
/// The plaza's top and the layout origin lie on the grid of the cells of this level (8 m), the
/// coarsest on which trees are drawn: there the structure set stands on whole cells.
const PLAZA_GRID_LEVEL: u8 = TREE_CANOPY_MAX_LEVEL;
/// The plaza's top surface lies at least this far (m) above the sea level.
const PLAZA_FREEBOARD: f64 = 1.0;
/// Landmark footprints keep this distance (m) from every edge.
const EDGE_CLEARANCE: f64 = 600.0;
/// Trees keep this distance (m) from every landmark footprint.
const TREE_CLEARANCE: i64 = TREE_MAX_RADIUS as i64 + 2;

/// The state a landmark box is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Material {
    Stone,
    Log,
}

/// The landmarks of one source, ready to draw.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Landmarks {
    list: Vec<Landmark>,
    /// Boxes of lattice voxels in drawing order (stone, then the structure set's logs).
    boxes: Vec<(Region, Material)>,
    /// Boxes of lattice voxels whose cells (by their centres) are cleared to air before the
    /// boxes are drawn: the plaza's site above its top.
    clearings: Vec<Region>,
    /// The structure tree in face-local coordinates of `face`.
    trees: Vec<Tree>,
    face: Option<Face>,
    exclusions: Vec<Exclusion>,
    /// The highest landmark voxel ends this far above the reference surface (m).
    top: f64,
}

/// A face-local box `[x0, x1) × [h0, h1) × [z0, z1)` of voxels as lattice voxels.
fn lattice_box(face: Face, local: &Region) -> Region {
    let a = CubeFrame::to_lattice(face, local.min);
    let b = CubeFrame::to_lattice(face, [local.max[0] - 1, local.max[1] - 1, local.max[2] - 1]);
    Region::new(
        core::array::from_fn(|axis| a[axis].min(b[axis])),
        core::array::from_fn(|axis| a[axis].max(b[axis]) + 1),
    )
}

fn to_aabb(region: &Region) -> IAabb {
    // Landmarks lie inside the root set, well inside the voxel limits.
    let point = |p: [i64; 3]| IVec3::new(p[0] as i32, p[1] as i32, p[2] as i32);
    IAabb::new(point(region.min), point(region.max))
}

/// The multiple of `step` (> 0) nearest to `value`, ties upwards.
fn nearest_multiple(value: i64, step: i64) -> i64 {
    floor_div(value + step / 2, step) * step
}

impl Landmarks {
    /// No landmarks.
    pub(crate) fn none() -> Self {
        Self::default()
    }

    /// The landmarks around the start column `start` (face-local voxel column on `+Z`) of a body
    /// with the frame `frame` and the field `field`. `clear_to` (m above the reference surface)
    /// lies above every cell centre the terrain and its features may fill on any level: the
    /// plaza's site is cleared up to it.
    ///
    /// # Errors
    /// [`WorldgenError::InvalidConfig`] when a landmark would come closer than 600 m to an edge
    /// (a body too small for them).
    pub(crate) fn around(
        frame: &CubeFrame,
        field: &CubeField,
        start: [i64; 2],
        clear_to: f64,
    ) -> Result<Self, WorldgenError> {
        let face = Face::PosZ;
        let reference = frame.reference(face);
        let ground_top = |x: i64, z: i64| {
            let (a, b) = frame.column_coords(0, x, z);
            let (p, delta) = frame.column_point(face, a, b);
            last_row_below(0, reference, field.surface(0, p, delta))
        };
        // The lowest and the highest top ground row over a footprint.
        let ground_range = |x: [i64; 2], z: [i64; 2]| {
            let (mut low, mut high) = (i64::MAX, i64::MIN);
            for zz in z[0]..z[1] {
                for xx in x[0]..x[1] {
                    let top = ground_top(xx, zz);
                    low = low.min(top);
                    high = high.max(top);
                }
            }
            (low, high)
        };
        let mut landmarks = Self {
            face: Some(face),
            ..Self::default()
        };
        // The chart coordinates of the first and last columns stay 600 m inside the face.
        let fits = |x: [i64; 2], z: [i64; 2]| {
            let limit = frame.half_edge() - EDGE_CLEARANCE;
            [x[0], x[1] - 1, z[0], z[1] - 1]
                .iter()
                .all(|&c| frame.body(0, c).abs() <= limit)
        };
        let add = |landmarks: &mut Self, kind, x: [i64; 2], z: [i64; 2], h: [i64; 2]| {
            if !fits(x, z) {
                return Err(WorldgenError::InvalidConfig(format!(
                    "landmark {kind:?} does not fit the face (600 m from every edge)"
                )));
            }
            let local = Region::new([x[0], h[0], z[0]], [x[1], h[1], z[1]]);
            let voxels = lattice_box(face, &local);
            let material = match kind {
                LandmarkKind::Structure(_) => Material::Log,
                _ => Material::Stone,
            };
            landmarks.boxes.push((voxels, material));
            landmarks.list.push(Landmark {
                kind,
                face,
                bounds: to_aabb(&voxels),
            });
            landmarks.top = det::max(landmarks.top, (h[1] - reference) as f64);
            Ok(())
        };
        let [sx, sz] = start;
        for (distance, height) in TOWERS {
            let (x, z) = (
                [
                    sx + distance - TOWER_SIDE / 2,
                    sx + distance + TOWER_SIDE / 2,
                ],
                [sz - TOWER_SIDE / 2, sz + TOWER_SIDE / 2],
            );
            let (bottom, _) = ground_range(x, z);
            let top = ground_top(sx + distance, sz) + 1 + i64::from(height);
            let kind = LandmarkKind::Tower { height_m: height };
            add(&mut landmarks, kind, x, z, [bottom, top])?;
        }
        let (thickness, length, height) = FIN_SIZE;
        for distance in FINS {
            let (x, z) = (
                [sx - length / 2, sx + length / 2],
                [sz + distance - thickness / 2, sz + distance + thickness / 2],
            );
            let (bottom, _) = ground_range(x, z);
            let top = ground_top(sx, sz + distance) + 1 + height;
            add(&mut landmarks, LandmarkKind::Fin, x, z, [bottom, top])?;
        }
        // The plaza: the layout origin on the 8 m grid nearest to its place 200 m along −u.
        let grid = 1_i64 << PLAZA_GRID_LEVEL;
        let [ox, oz] = [
            nearest_multiple(sx - PLAZA_DISTANCE - LAYOUT_OFFSET[0], grid),
            nearest_multiple(sz - LAYOUT_OFFSET[1], grid),
        ];
        let centre = [ox + LAYOUT_OFFSET[0], oz + LAYOUT_OFFSET[1]];
        let (x, z) = (
            [centre[0] - PLAZA_SIDE / 2, centre[0] + PLAZA_SIDE / 2],
            [centre[1] - PLAZA_SIDE / 2, centre[1] + PLAZA_SIDE / 2],
        );
        let (bottom, highest) = ground_range(x, z);
        // Its top row lies no lower than the highest ground row of the footprint and its top
        // surface at least `PLAZA_FREEBOARD` above the sea level, rounded up to the grid.
        let above_sea = reference + (frame.sea_level() + PLAZA_FREEBOARD).ceil() as i64;
        let top = ceil_div((highest + 1).max(above_sea), grid) * grid;
        add(&mut landmarks, LandmarkKind::Plaza, x, z, [bottom, top])?;
        // The structure set on the plaza.
        let origin = [ox, top, oz];
        let mut site = (x, z);
        for (kind, parts) in LAYOUT {
            for &(min, max) in parts {
                let shifted = |p: [i64; 3]| [p[0] + origin[0], p[1] + origin[1], p[2] + origin[2]];
                let (min, max) = (shifted(min), shifted(max));
                site.0 = [site.0[0].min(min[0]), site.0[1].max(max[0])];
                site.1 = [site.1[0].min(min[2]), site.1[1].max(max[2])];
                add(
                    &mut landmarks,
                    LandmarkKind::Structure(kind),
                    [min[0], max[0]],
                    [min[2], max[2]],
                    [min[1], max[1]],
                )?;
            }
        }
        let ([tx, tz], trunk, radius) = LAYOUT_TREE;
        let tree = Tree::sphere(origin[0] + tx, origin[2] + tz, top, trunk, radius);
        let crown = tree.voxel_box();
        site.0 = [site.0[0].min(crown.min[0]), site.0[1].max(crown.max[0])];
        site.1 = [site.1[0].min(crown.min[2]), site.1[1].max(crown.max[2])];
        if !fits(site.0, site.1) {
            return Err(WorldgenError::InvalidConfig(
                "the plaza's structure set does not fit the face (600 m from every edge)"
                    .to_owned(),
            ));
        }
        let voxels = lattice_box(face, &crown);
        landmarks.list.push(Landmark {
            kind: LandmarkKind::Structure(StructureKind::Tree),
            face,
            bounds: to_aabb(&voxels),
        });
        landmarks.top = det::max(landmarks.top, (crown.max[1] - reference) as f64);
        landmarks.trees.push(tree);
        // The site above the plaza is cleared up to above the highest terrain and features.
        let clear_end = reference + clear_to.ceil() as i64 + 1;
        if clear_end > top {
            let (x, z) = site;
            let local = Region::new([x[0], top, z[0]], [x[1], clear_end, z[1]]);
            landmarks.clearings.push(lattice_box(face, &local));
        }
        // Trees keep clear of every footprint.
        landmarks.exclusions = landmarks
            .list
            .iter()
            .map(|landmark| {
                let local = CubeFrame::local_box(face, &Region::from_aabb(landmark.bounds));
                Exclusion {
                    face,
                    x: [local.min[0] - TREE_CLEARANCE, local.max[0] + TREE_CLEARANCE],
                    z: [local.min[2] - TREE_CLEARANCE, local.max[2] + TREE_CLEARANCE],
                }
            })
            .collect();
        Ok(landmarks)
    }

    /// Every landmark, towers first, then fins, the plaza and the structure set.
    pub(crate) fn list(&self) -> &[Landmark] {
        &self.list
    }

    /// The face the landmarks stand on, `None` without landmarks.
    pub(crate) fn face(&self) -> Option<Face> {
        self.face
    }

    /// The structure trees (face-local coordinates of [`Self::face`]).
    pub(crate) fn trees(&self) -> &[Tree] {
        &self.trees
    }

    /// Where landscape trees may not stand.
    pub(crate) fn exclusions(&self) -> &[Exclusion] {
        &self.exclusions
    }

    /// The highest landmark voxel ends this far above the reference surface (m); 0 without
    /// landmarks.
    pub(crate) fn top(&self) -> f64 {
        self.top
    }

    /// True when a landmark (box or tree) may put a cell of `level` into the lattice cells
    /// `cells`.
    pub(crate) fn meet(&self, level: u8, cells: &Region) -> bool {
        self.list.iter().any(|landmark| {
            overlapping(level, &Region::from_aabb(landmark.bounds)).intersects(cells)
        })
    }

    /// True when the clearing of the plaza's site turns a cell of `level` among the lattice
    /// cells `cells` into air (whatever the terrain put there).
    pub(crate) fn clears(&self, level: u8, cells: &Region) -> bool {
        self.clearings
            .iter()
            .any(|voxels| centred(level, voxels).intersects(cells))
    }

    /// Writes the landmarks but the trees into the lattice region `region` (cells of `level`)
    /// of `out` (fill layout) over the terrain: the clearings as air, then the boxes with the
    /// states of `palette`.
    pub(crate) fn draw(
        &self,
        level: u8,
        region: &Region,
        out: &mut [BlockStateId],
        palette: &TerrainPalette,
    ) {
        let cleared = self
            .clearings
            .iter()
            .map(|voxels| (centred(level, voxels), BlockStateId::AIR));
        let boxes = self.boxes.iter().map(|(voxels, material)| {
            let state = match material {
                Material::Stone => palette.stone,
                Material::Log => palette.log,
            };
            (overlapping(level, voxels), state)
        });
        for (cells, state) in cleared.chain(boxes) {
            let Some(cells) = cells.intersection(region) else {
                continue;
            };
            for y in cells.min[1]..cells.max[1] {
                for z in cells.min[2]..cells.max[2] {
                    for x in cells.min[0]..cells.max[0] {
                        out[region.index(x, y, z)] = state;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
impl Landmarks {
    /// Adds a clearing of the lattice voxels `voxels` (tests of the classification).
    pub(crate) fn add_clearing(&mut self, voxels: Region) {
        self.clearings.push(voxels);
    }
}

/// The cells of `level` that overlap any voxel of `voxels`.
fn overlapping(level: u8, voxels: &Region) -> Region {
    let x = cells_overlapping(level, voxels.min[0], voxels.max[0]);
    let y = cells_overlapping(level, voxels.min[1], voxels.max[1]);
    let z = cells_overlapping(level, voxels.min[2], voxels.max[2]);
    Region::new([x.0, y.0, z.0], [x.1, y.1, z.1])
}

/// The cells of `level` whose centres lie inside the voxel box `voxels` (possibly none).
fn centred(level: u8, voxels: &Region) -> Region {
    // Centre `(c + ½) · 2^L` lies in `[lo, hi)` iff `(2c + 1) · 2^L` lies in `[2 lo, 2 hi)`.
    let size = 1_i64 << level;
    let first = |v: i64| ceil_div(2 * v - size, 2 * size);
    Region::new(voxels.min.map(first), voxels.max.map(first))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lattice_boxes_mirror_negative_faces() {
        let local = Region::new([3, 10, -4], [5, 20, 2]);
        let positive = lattice_box(Face::PosZ, &local);
        assert_eq!(positive, Region::new([3, -4, 10], [5, 2, 20]));
        let negative = lattice_box(Face::NegX, &local);
        // −X: u = y, v = z, k_x = −h − 1.
        assert_eq!(negative, Region::new([-20, 3, -4], [-10, 5, 2]));
        assert_eq!(negative.volume(), local.volume());
        assert_eq!(
            overlapping(2, &Region::new([-3, 0, 5], [4, 1, 6])),
            Region::new([-1, 0, 1], [1, 1, 2])
        );
    }

    #[test]
    fn centred_cells_are_those_whose_centres_lie_inside() {
        for level in 0..6_u8 {
            let size = 1_i64 << level;
            for lo in -70..70_i64 {
                for hi in [lo + 1, lo + 5, lo + 33, lo + 100] {
                    let cells = centred(level, &Region::new([lo; 3], [hi; 3]));
                    for c in -80..80_i64 {
                        // Doubled centre against the doubled bounds.
                        let centre2 = (2 * c + 1) * size;
                        let inside = 2 * lo <= centre2 && centre2 < 2 * hi;
                        assert_eq!(
                            (cells.min[0]..cells.max[0]).contains(&c),
                            inside,
                            "level {level} [{lo}, {hi}) cell {c}"
                        );
                    }
                }
            }
        }
        assert_eq!(nearest_multiple(417, 8), 416);
        assert_eq!(nearest_multiple(2941, 8), 2944);
        assert_eq!(nearest_multiple(-3, 8), 0);
        assert_eq!(nearest_multiple(-5, 8), -8);
        assert_eq!(nearest_multiple(4, 8), 8);
    }
}
