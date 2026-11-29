//! Trees of `cubeplanet:cube_hills` (STREAMING.md §4.5): a placer of its own per face on a
//! jittered [`TREE_GRID`] m grid of face-local voxel columns, density and species from 3D noise
//! at the column point `P`, trunks on the cube's own level-0 ground; and the far canopy that
//! stands in for the forests on the levels above the trees' canopy stand-in.
//!
//! Trees use the shapes of the plane hills (`crate::trees::shape`) in face-local voxel
//! coordinates (`x → u`, `z → v`, `y → h`, the height mirrored on negative faces), so a tree of
//! a negative face is the mirror image of the same tree on a positive one. Placement never
//! depends on the level or on the region asked for: whether and what a tree is follows from
//! its grid cell and the level-0 field at its trunk.

use cp_core::det;
use cp_core::face::Face;
use cp_core::hash::{Rng, hash_combine};
use cp_core::ids::BlockStateId;
use cp_core::math::{DVec3, smoothstep};

use super::field::{CubeField, slope};
use super::shape::CubeFrame;
use super::surface::{CubeSurface, last_row_below};
use crate::palette::TerrainPalette;
use crate::region::{ceil_div, floor_div};
use crate::trees::{FeatureKind, Rock, SMALL_FEATURE_MAX_LEVEL, Species, TREE_GRID, Tree, shape};

/// Trees keep this height (m) above the sea level.
pub(crate) const SHORE_CLEARANCE: f64 = 3.5;
/// No trees on slopes above this (rise over run).
pub(crate) const TREE_MAX_SLOPE: f64 = 0.6;
/// The far canopy covers every column from the second of these wood densities on, and below
/// it the columns whose own threshold, drawn between the two values from a hash of the
/// column's place, the wood density exceeds: the rim of a forest frays ...
///
/// Until the beauty review E3, round 5 every column from 0.45 on was covered and none below:
/// forests ended in a straight edge of 16 m cells and read as dark slate tiles from 1 km on.
/// (Gaps inside a forest, a canopy that starts at a higher density, or leaves from 0.30 on
/// break the agreement with the level-3 stand-ins within one coarse cell, which
/// `far_canopy_agrees_with_the_canopy_stand_ins` tests: tried and dropped.)
pub(crate) const FAR_CANOPY_COVER: (f64, f64) = (0.38, 0.45);
/// ... and rises from this wood density on ...
pub(crate) const FAR_CANOPY_FROM: f64 = 0.35;
/// ... to [`FAR_CANOPY_RISE`] at this one, in the clumps of [`CubeField::canopy_clump`]: at
/// least [`FAR_CANOPY_CLUMP_FLOOR`] of the rise everywhere.
pub(crate) const FAR_CANOPY_FULL: f64 = 0.8;
pub(crate) const FAR_CANOPY_CLUMP_FLOOR: f64 = 0.7;
/// Height (m) of the far canopy over the densest forests.
pub(crate) const FAR_CANOPY_RISE: f64 = 12.0;
/// Every cell a tree draws on levels 0 to 3 has its centre less than this far (m) above the
/// level-0 ground at the trunk: the tallest feature voxel (`TREE_MAX_HEIGHT` above the base,
/// which lies at most half a metre above the ground) plus half a level-3 cell of crown growth,
/// and a margin.
pub(crate) const TREE_TOP: f64 = 24.0;

/// Young trees: their share and size factor; veterans: their share (as the plane hills).
const YOUNG: (f64, f64) = (0.12, 0.35);
const VETERANS: f64 = 0.06;
/// Spruce takes over between these heights (m above the reference surface).
const SPRUCE_HEIGHTS: (f64, f64) = (220.0, 420.0);

const SALT_TREES: u64 = 0x4355_4245_5452_000C;
const SALT_SMALL: u64 = 0x4355_4245_534D_000D;
const SALT_COVER: u64 = 0x4355_4245_434F_0017;

/// Whether `level` draws bushes and boulders at all.
pub(crate) fn draws_small(level: u8) -> bool {
    level <= SMALL_FEATURE_MAX_LEVEL
}

/// Small features (bushes and boulders, one candidate per grid cell beside the cell's tree
/// candidate, drawn on levels 0 and 1): the meadows at eye level were a level carpet with
/// nothing between the camera and the nearest trees (beauty review E3, round 4).
///
/// Shares of the grid cells (64 m² each) that hold a bush: on open meadow, added at the edge
/// of a wood (wood density 0.02 to 0.7, most at 0.15 to 0.4), under dense wood, and added in
/// dry regions (tussocks of birch leaves).
const BUSH_OPEN: f64 = 0.13;
const BUSH_EDGE: f64 = 0.22;
const BUSH_WOOD: f64 = 0.1;
const BUSH_DRY: f64 = 0.15;
/// The share of the bushes that are tufts of one to three cells (see `FaceTrees::small_at`).
const BUSH_TUFTS: f64 = 0.35;
/// Shares of the grid cells that hold a boulder: anywhere, added in dry regions, and added on
/// slopes above [`BOULDER_SLOPE`] or ground above [`BOULDER_HEIGHT`] m.
const BOULDER_ANY: f64 = 0.05;
const BOULDER_DRY: f64 = 0.06;
const BOULDER_ROUGH: f64 = 0.1;
const BOULDER_SLOPE: f64 = 0.27;
const BOULDER_HEIGHT: f64 = 150.0;
/// No boulders on slopes above this (rise over run).
const BOULDER_MAX_SLOPE: f64 = 1.5;
/// The largest share of grid cells with a small feature (the sum of the shares above).
const SMALL_MAX: f64 = BUSH_OPEN + BUSH_EDGE + BUSH_DRY + BOULDER_ANY + BOULDER_DRY + BOULDER_ROUGH;

/// A draw in `0..2^16` as a fraction in `[0, 1)`.
fn unit(draw: u32) -> f64 {
    f64::from(draw) / 65_536.0
}

/// The share of spruce among the trees on ground at `height` m.
fn spruce_share(height: f64) -> f64 {
    smoothstep(SPRUCE_HEIGHTS.0, SPRUCE_HEIGHTS.1, height)
}

/// The share of birch among the other trees in a region of dryness `dryness`.
fn birch_share(dryness: f64) -> f64 {
    0.15 + 0.5 * smoothstep(0.15, 0.6, dryness)
}

/// The species of a tree with the species draw fraction `u` on ground at `height` m in a region
/// of dryness `dryness`.
fn species(u: f64, height: f64, dryness: f64) -> Species {
    let spruce = spruce_share(height);
    if u < spruce {
        return Species::Spruce;
    }
    let u = (u - spruce) / (1.0 - spruce);
    if u < birch_share(dryness) {
        Species::Birch
    } else {
        Species::Oak
    }
}

/// The species most trees have at `height` m and dryness `dryness` (the far canopy's leaves).
pub(crate) fn dominant_species(height: f64, dryness: f64) -> Species {
    if spruce_share(height) >= 0.5 {
        Species::Spruce
    } else if birch_share(dryness) >= 0.5 {
        Species::Birch
    } else {
        Species::Oak
    }
}

/// The leaves of `species` in `palette`.
pub(crate) fn leaves(species: Species, palette: &TerrainPalette) -> BlockStateId {
    match species {
        Species::Oak => palette.leaves,
        Species::Birch => palette.leaves_birch,
        Species::Spruce => palette.leaves_spruce,
        Species::Cherry => palette.leaves_cherry,
    }
}

/// Whether trees may stand on a column: far enough from an edge, above the shore, on grass and
/// not too steep (grass also keeps them below the snow line and off beaches and rock).
pub(crate) fn trees_allowed(
    margin: f64,
    sea: f64,
    delta: f64,
    height: f64,
    slope: f64,
    surface: CubeSurface,
) -> bool {
    delta >= margin
        && height >= sea + SHORE_CLEARANCE
        && slope <= TREE_MAX_SLOPE
        && surface == CubeSurface::Grass
}

/// The far canopy of a column at `p` (levels above the trees' canopy stand-in): its top in m
/// above the reference surface and its leaves, or `None` where no forest stands. `allowed` is
/// [`trees_allowed`] for the column.
pub(crate) fn far_canopy(
    field: &CubeField,
    palette: &TerrainPalette,
    p: DVec3,
    height: f64,
    allowed: bool,
) -> Option<(f64, BlockStateId)> {
    if !allowed {
        return None;
    }
    let dryness = field.dryness(p);
    let wood = field.wood(p, dryness);
    if wood <= FAR_CANOPY_COVER.0 {
        return None;
    }
    // Which columns of a thin wood are covered: a hash of the column's place (its bits; the
    // columns of two levels are different places and draw independently).
    if wood < FAR_CANOPY_COVER.1 {
        let hash = hash_combine(
            hash_combine(hash_combine(SALT_COVER, p.x.to_bits()), p.y.to_bits()),
            p.z.to_bits(),
        );
        let threshold = FAR_CANOPY_COVER.0
            + (FAR_CANOPY_COVER.1 - FAR_CANOPY_COVER.0) * unit((hash >> 48) as u32);
        if wood <= threshold {
            return None;
        }
    }
    let species = dominant_species(field.species_height(p, height), dryness);
    let full = smoothstep(FAR_CANOPY_FROM, FAR_CANOPY_FULL, wood);
    let clump = FAR_CANOPY_CLUMP_FLOOR + (1.0 - FAR_CANOPY_CLUMP_FLOOR) * field.canopy_clump(p);
    // The leaves lie on the column's top cell even where the rise is nothing.
    Some((
        height + FAR_CANOPY_RISE * full * clump,
        leaves(species, palette),
    ))
}

/// A face-local rectangle `[x0, x1) × [z0, z1)` of voxel columns of one face where no tree may
/// stand (the landmarks and their surroundings).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Exclusion {
    pub(crate) face: Face,
    pub(crate) x: [i64; 2],
    pub(crate) z: [i64; 2],
}

/// What placing a tree reads.
#[derive(Clone, Copy)]
pub(crate) struct Placement<'a> {
    pub(crate) field: &'a CubeField,
    pub(crate) frame: &'a CubeFrame,
    pub(crate) exclusions: &'a [Exclusion],
}

/// The tree placers of the six faces.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FaceTrees {
    /// One seed per face, [`Face::index`] order.
    seeds: [u64; 6],
    /// The share of grid cells in the densest forests that hold a tree, `(0, 1]`.
    density: f64,
    /// No trees within this edge distance (m).
    margin: f64,
}

impl FaceTrees {
    /// Placers for the world seed `seed`.
    pub(crate) fn new(seed: u64, density: f64, margin: f64) -> Self {
        let base = hash_combine(seed, SALT_TREES);
        Self {
            seeds: core::array::from_fn(|face| hash_combine(base, face as u64)),
            density,
            margin,
        }
    }

    /// Every tree of `face` whose trunk column lies in the face-local window
    /// `[x0, x1) × [z0, z1)` (voxels), in grid order (z, then x), with the bushes and boulders
    /// of the window when `small` is set (callers that draw a level above
    /// [`SMALL_FEATURE_MAX_LEVEL`] leave them out: they are not drawn there, and placing them
    /// costs field evaluations). `cancel` is polled per grid cell; `None` when it fired.
    pub(crate) fn trees_in(
        &self,
        place: &Placement<'_>,
        face: Face,
        (x, z): ([i64; 2], [i64; 2]),
        small: bool,
        cancel: &dyn Fn() -> bool,
    ) -> Option<Vec<Tree>> {
        let grid = i64::from(TREE_GRID);
        let cells = |lo: i64, hi: i64| floor_div(lo, grid)..ceil_div(hi, grid);
        let mut trees = Vec::new();
        for gz in cells(z[0], z[1]) {
            for gx in cells(x[0], x[1]) {
                if cancel() {
                    return None;
                }
                if let Some(tree) = self.tree_at(place, face, [gx, gz], (x, z)) {
                    trees.push(tree);
                }
                if small && let Some(feature) = self.small_at(place, face, [gx, gz], (x, z)) {
                    trees.push(feature);
                }
            }
        }
        Some(trees)
    }

    /// The bush or boulder of grid cell `cell` of `face`, if its column lies in the window
    /// (see [`BUSH_OPEN`]). Like a tree it follows from its grid cell and the level-0 field
    /// at its column alone.
    fn small_at(
        &self,
        place: &Placement<'_>,
        face: Face,
        cell: [i64; 2],
        (x, z): ([i64; 2], [i64; 2]),
    ) -> Option<Tree> {
        let hash = hash_combine(
            hash_combine(
                hash_combine(self.seeds[face.index()], SALT_SMALL),
                cell[0] as u64,
            ),
            cell[1] as u64,
        );
        let mut rng = Rng::new(hash, 0);
        // Every draw happens in a fixed order, whatever the outcome of the tests below.
        let mut draw = || rng.range_u32(0, 1 << 16);
        let exists = unit(draw());
        let grid = TREE_GRID.unsigned_abs();
        let tx = cell[0] * i64::from(TREE_GRID) + i64::from(draw() % grid);
        let tz = cell[1] * i64::from(TREE_GRID) + i64::from(draw() % grid);
        let size = unit(draw());
        let species_draw = draw();
        let shape_draws = [draw(), draw(), draw(), draw()];
        if exists >= SMALL_MAX || tx < x[0] || tx >= x[1] || tz < z[0] || tz >= z[1] {
            return None;
        }
        let frame = place.frame;
        let (a, b) = frame.column_coords(0, tx, tz);
        let delta = frame.half_edge() - det::max(a.abs(), b.abs());
        if delta < self.margin {
            return None;
        }
        if place.exclusions.iter().any(|e| {
            e.face == face && (e.x[0]..e.x[1]).contains(&tx) && (e.z[0]..e.z[1]).contains(&tz)
        }) {
            return None;
        }
        let field = place.field;
        let (p, _) = frame.column_point(face, a, b);
        let dryness = field.dryness(p);
        let wood = field.wood(p, dryness);
        let dry = smoothstep(0.3, 0.6, dryness);
        let edge = smoothstep(0.02, 0.15, wood) * (1.0 - smoothstep(0.4, 0.7, wood));
        let bush = BUSH_OPEN
            + BUSH_EDGE * edge
            + (BUSH_WOOD - BUSH_OPEN) * smoothstep(0.4, 0.7, wood)
            + BUSH_DRY * dry;
        let boulder = BOULDER_ANY + BOULDER_DRY * dry;
        if exists >= bush + boulder + BOULDER_ROUGH {
            return None;
        }
        let sea = frame.sea_level();
        let ground = field.surface(0, p, delta);
        if ground < sea + SHORE_CLEARANCE {
            return None;
        }
        let height_at = |da: f64, db: f64| {
            let (q, d) = frame.column_point(face, a + da, b + db);
            field.surface(0, q, d)
        };
        let gradient = slope(
            [
                height_at(-1.0, 0.0),
                height_at(1.0, 0.0),
                height_at(0.0, -1.0),
                height_at(0.0, 1.0),
            ],
            1.0,
        );
        let surface = CubeSurface::of(field, p, delta, ground, gradient, sea);
        let is_bush = exists < bush;
        let kind = if is_bush {
            if !trees_allowed(self.margin, sea, delta, ground, gradient, surface) {
                return None;
            }
            // The tussocks of the dry regions are birch; elsewhere the bushes follow the
            // trees' species.
            let species = if dry > 0.5 && exists >= bush - BUSH_DRY * dry {
                Species::Birch
            } else {
                species(unit(species_draw), field.species_height(p, ground), dryness)
            };
            FeatureKind::Bush(species)
        } else {
            let rough = gradient > BOULDER_SLOPE || ground > BOULDER_HEIGHT;
            if (exists >= bush + boulder && !rough)
                || gradient > BOULDER_MAX_SLOPE
                || matches!(surface, CubeSurface::Sand | CubeSurface::Gravel)
            {
                return None;
            }
            FeatureKind::Boulder(if field.is_slate(p) {
                Rock::Slate
            } else {
                Rock::Stone
            })
        };
        let base = last_row_below(0, frame.reference(face), ground) + 1;
        // Bushes: the larger ones are the hump of two or three overlapping mounds, 2 to 4 m
        // (the shape of the plane hills' bushes; the largest at the edge of a wood); the
        // others, and all of a dry region, are a tuft of one to three cells (the smallest
        // mound of a boulder, in leaves). The boulder's larger mounds in leaves were boxes of
        // up to 4 × 3 × 2 m, hedge blocks on the meadow (beauty review E3, round 5).
        if let FeatureKind::Bush(_) = kind {
            if size <= BUSH_TUFTS || dry > 0.5 {
                let draws = [0, shape_draws[1] & !1, shape_draws[2], shape_draws[3]];
                let mut tuft = shape(
                    FeatureKind::Boulder(Rock::Stone),
                    [tx, base, tz],
                    0.0,
                    draws,
                    false,
                );
                tuft.kind = kind;
                return Some(tuft);
            }
            let large = f64::from(u8::from(edge > 0.5 && size > 0.83));
            return Some(shape(kind, [tx, base, tz], large, shape_draws, false));
        }
        Some(shape(kind, [tx, base, tz], 0.0, shape_draws, false))
    }

    /// The tree of grid cell `cell` of `face`, if its trunk column lies in the window.
    fn tree_at(
        &self,
        place: &Placement<'_>,
        face: Face,
        cell: [i64; 2],
        (x, z): ([i64; 2], [i64; 2]),
    ) -> Option<Tree> {
        // The grid cell coordinates enter the hash as their two's complement bits.
        let hash = hash_combine(
            hash_combine(self.seeds[face.index()], cell[0] as u64),
            cell[1] as u64,
        );
        let mut rng = Rng::new(hash, 0);
        // Every draw happens in a fixed order, whatever the outcome of the tests below.
        let mut draw = || rng.range_u32(0, 1 << 16);
        let exists = draw();
        let grid = TREE_GRID.unsigned_abs();
        let tx = cell[0] * i64::from(TREE_GRID) + i64::from(draw() % grid);
        let tz = cell[1] * i64::from(TREE_GRID) + i64::from(draw() % grid);
        let size_draw = draw();
        let species_draw = draw();
        let shape_draws = [draw(), draw(), draw(), draw()];
        let age = unit(draw());
        if tx < x[0] || tx >= x[1] || tz < z[0] || tz >= z[1] {
            return None;
        }
        let frame = place.frame;
        let (a, b) = frame.column_coords(0, tx, tz);
        let r = frame.half_edge();
        let delta = r - det::max(a.abs(), b.abs());
        if delta < self.margin {
            return None;
        }
        if place.exclusions.iter().any(|e| {
            e.face == face && (e.x[0]..e.x[1]).contains(&tx) && (e.z[0]..e.z[1]).contains(&tz)
        }) {
            return None;
        }
        let field = place.field;
        let (p, _) = frame.column_point(face, a, b);
        let dryness = field.dryness(p);
        let wood = field.wood(p, dryness);
        if unit(exists) >= self.density * wood {
            return None;
        }
        let sea = frame.sea_level();
        let ground = field.surface(0, p, delta);
        if ground < sea + SHORE_CLEARANCE {
            return None;
        }
        // The level-0 slope from the four neighbouring columns, as the fill computes it.
        let height_at = |da: f64, db: f64| {
            let (q, d) = frame.column_point(face, a + da, b + db);
            field.surface(0, q, d)
        };
        let gradient = slope(
            [
                height_at(-1.0, 0.0),
                height_at(1.0, 0.0),
                height_at(0.0, -1.0),
                height_at(0.0, 1.0),
            ],
            1.0,
        );
        let surface = CubeSurface::of(field, p, delta, ground, gradient, sea);
        if !trees_allowed(self.margin, sea, delta, ground, gradient, surface) {
            return None;
        }
        let kind = FeatureKind::Tree(species(
            unit(species_draw),
            field.species_height(p, ground),
            dryness,
        ));
        let mut size = det::clamp(0.2 + 0.45 * wood + 0.8 * (unit(size_draw) - 0.5), 0.05, 1.0);
        if age < YOUNG.0 {
            size *= YOUNG.1;
        }
        let veteran = age >= 1.0 - VETERANS;
        let base = last_row_below(0, frame.reference(face), ground) + 1;
        Some(shape(kind, [tx, base, tz], size, shape_draws, veteran))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cube::field::CubeHillsConfig;
    use crate::cube::shape::CubeShape;
    use crate::trees::{TREE_MAX_HEIGHT, TREE_MAX_RADIUS};

    #[test]
    fn placement_is_pull_based_and_trees_stay_off_edges_and_water() {
        let frame = CubeFrame::new(&CubeShape {
            edge: 40_960,
            grid_offset: 1365,
            sea_level: 0.0,
        })
        .unwrap();
        let field = CubeField::new(14159, &CubeHillsConfig::default(), 0.0);
        let place = Placement {
            field: &field,
            frame: &frame,
            exclusions: &[],
        };
        let trees = FaceTrees::new(14159, 0.9, 32.0);
        let o = frame.offset();
        let mut count = 0;
        for face in [Face::PosZ, Face::NegX] {
            // Windows of 512 × 512 m on land (seed 14159 has sea around the +Z centre), and one
            // along an edge.
            for (x0, z0) in [
                (o - 7000, o + 2000),
                (o + 5000, o - 9000),
                (o + 20_480 - 300, o - 128),
            ] {
                let window = ([x0, x0 + 512], [z0, z0 + 512]);
                let all = trees
                    .trees_in(&place, face, window, true, &|| false)
                    .unwrap();
                // Two half windows give the same trees, in the same order.
                let left = ([x0, x0 + 256], window.1);
                let right = ([x0 + 256, x0 + 512], window.1);
                let mut halves = trees.trees_in(&place, face, left, true, &|| false).unwrap();
                halves.extend(
                    trees
                        .trees_in(&place, face, right, true, &|| false)
                        .unwrap(),
                );
                // Grid order; a cell's tree comes before its bush or boulder (a cell the two
                // half windows share may hold one in each).
                halves.sort_by_key(|t| (t.z.div_euclid(8), t.x.div_euclid(8), t.height == 0));
                assert_eq!(all, halves);
                for tree in &all {
                    let (a, b) = frame.column_coords(0, tree.x, tree.z);
                    let delta = frame.half_edge() - det::max(a.abs(), b.abs());
                    assert!(delta >= 32.0);
                    let (p, d) = frame.column_point(face, a, b);
                    let ground = field.surface(0, p, d);
                    assert!(ground >= SHORE_CLEARANCE);
                    assert_eq!(
                        tree.base,
                        last_row_below(0, frame.reference(face), ground) + 1
                    );
                    // The tree fits the declared size.
                    let voxels = tree.voxel_box();
                    assert!(voxels.max[1] - tree.base <= i64::from(TREE_MAX_HEIGHT));
                    assert!(voxels.max[0] - tree.x <= i64::from(TREE_MAX_RADIUS));
                }
                count += all.len();
            }
        }
        assert!(count > 100, "{count}");
        // Cancelling stops the placement.
        let window = ([o, o + 64], [o, o + 64]);
        assert!(
            trees
                .trees_in(&place, Face::PosZ, window, true, &|| true)
                .is_none()
        );
    }

    #[test]
    fn small_features_are_placed_between_the_trees() {
        let frame = CubeFrame::new(&CubeShape {
            edge: 40_960,
            grid_offset: 1365,
            sea_level: 0.0,
        })
        .unwrap();
        let field = CubeField::new(14159, &CubeHillsConfig::default(), 0.0);
        let place = Placement {
            field: &field,
            frame: &frame,
            exclusions: &[],
        };
        let trees = FaceTrees::new(14159, 0.9, 32.0);
        let o = frame.offset();
        let (mut bushes, mut boulders, mut cells) = (0, 0, 0);
        for face in Face::ALL {
            for (x0, z0) in [
                (o - 7000, o + 2000),
                (o + 5000, o - 9000),
                (o + 900, o + 700),
            ] {
                let window = ([x0, x0 + 1024], [z0, z0 + 1024]);
                let all = trees
                    .trees_in(&place, face, window, true, &|| false)
                    .unwrap();
                cells += 128 * 128;
                for feature in &all {
                    let small = match feature.kind {
                        FeatureKind::Tree(_) => continue,
                        FeatureKind::Bush(_) => {
                            bushes += 1;
                            true
                        }
                        FeatureKind::Boulder(_) => {
                            boulders += 1;
                            true
                        }
                    };
                    assert!(small && feature.height == 0);
                    // On dry ground of its own face, away from the edges, and small.
                    let (a, b) = frame.column_coords(0, feature.x, feature.z);
                    let delta = frame.half_edge() - det::max(a.abs(), b.abs());
                    assert!(delta >= 32.0);
                    let (p, d) = frame.column_point(face, a, b);
                    let ground = field.surface(0, p, d);
                    assert!(ground >= SHORE_CLEARANCE);
                    assert_eq!(
                        feature.base,
                        last_row_below(0, frame.reference(face), ground) + 1
                    );
                    let voxels = feature.voxel_box();
                    assert!(voxels.max[1] - feature.base <= 4, "{feature:?}");
                    assert!(voxels.max[0] - feature.x <= 4 && feature.x - voxels.min[0] <= 4);
                }
            }
        }
        // A fifth of the grid cells or so: a foreground every 15 m, far from a hedge.
        let share = f64::from(bushes + boulders) / f64::from(cells);
        assert!(bushes > 200 && boulders > 50, "{bushes} {boulders}");
        assert!((0.02..0.4).contains(&share), "{share}");
    }

    #[test]
    fn species_follow_height_and_dryness() {
        assert_eq!(species(0.5, 10.0, -1.0), Species::Oak);
        assert_eq!(species(0.05, 10.0, -1.0), Species::Birch);
        assert_eq!(species(0.5, 600.0, 0.0), Species::Spruce);
        assert_eq!(dominant_species(600.0, 0.0), Species::Spruce);
        assert_eq!(dominant_species(50.0, 0.9), Species::Birch);
        assert_eq!(dominant_species(50.0, -0.5), Species::Oak);
    }
}
