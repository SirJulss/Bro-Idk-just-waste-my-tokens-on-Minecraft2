//! Columns of the cube sources (STREAMING.md §4.4): the surface kind of a column from its
//! height, slope and place, its layers, its water and its far canopy, resolved into thresholds
//! of face-local rows so that filling a column costs a few comparisons per cell.
//!
//! Every comparison is made in the face's height `t = centre(h) − Z_F` (exact, see
//! [`super::shape`]) against the column's surface `H'`, never in `Z_F + H'`: the faces of an edge
//! have different `Z_F`, and only the exact form keeps their cells bit-identical where both
//! evaluate the same `H'`.

use cp_core::det;
use cp_core::ids::BlockStateId;
use cp_core::math::DVec3;
use cp_core::noise::Fbm;

use super::field::{CubeField, Ground};
use crate::palette::TerrainPalette;
use crate::region::{cell_size, centre};

/// Beaches: sand where the surface lies at most [`CubeField::beach_height`] above the sea
/// level (0.4 to 4.2 m, by the place and its climate; 2.5 m everywhere before the beauty review
/// E3, round 5), shingle where the shore is steep, gravel and stone near an edge ...
///
/// STREAMING.md §4.4 asks for sand there "next to water"; the rule has no adjacency test
/// (a recorded deviation): an input that says whether water lies near a column and stays a
/// function of `P` alone (so that no material seam follows an edge) needs a sampled
/// neighbourhood of the field. So low inland hollows and plains just above the sea are sand
/// as well.
/// ... and sand on the sea floor down to this depth (m); gravel below it.
pub(crate) const GRAVEL_DEPTH: f64 = 8.0;
/// Snow lies on slopes below this (rise over run).
pub(crate) const SNOW_SLOPE: f64 = 0.8;
/// Bare stone or slate on slopes above this.
pub(crate) const ROCK_SLOPE: f64 = 1.0;
/// A shore steeper than this is gravel instead of sand.
pub(crate) const SHINGLE_SLOPE: f64 = 0.35;
/// Within this edge distance (m) the shore is bare stone: the dike that keeps the crest of an
/// edge above the sea was a beige line along all twelve edges from orbit (beauty review E3,
/// round 5).
pub(crate) const EDGE_STONE: f64 = 20.0;
/// The deepest layer of any surface kind (m): every cell whose centre lies deeper below the
/// surface (and that is not a column's top ground cell) is stone.
pub(crate) const DEEPEST_LAYER: f64 = 4.0;

/// Solid mare rock follows the plains before excavation. Convert the vertical distance
/// to the boundary to roughly four metres either side using the local plain gradient.
/// At a shared point the two charts have different neighbours, so use one common slope.
pub(crate) fn dry_material(
    seed: u64,
    p: DVec3,
    delta: f64,
    ground: Ground,
    (plain_slope, slope): (f64, f64),
    palette: &TerrainPalette,
) -> BlockStateId {
    if ground.boulder {
        return palette.stone;
    }
    let gradient = if delta == 0.0 {
        0.08
    } else {
        det::max(plain_slope, 0.01)
    };
    let width = 4.0 * gradient;
    let mare = if ground.plain.abs() < width {
        let noise = Fbm::new(1, 2.0, 0.5).sample3(seed ^ 0x4d41_5245, p * 0.6);
        ground.plain < width * noise
    } else {
        ground.plain < 0.0
    };
    if mare {
        palette.water
    } else if ground.rock || (delta > 0.0 && slope > 0.45) {
        // The shared regolith recipe uses #6a6968 here versus #7f7d7a on the plains
        // (16% less sRGB luma). Deep highland bowls never become pools of mare.
        palette.stone
    } else {
        palette.grass
    }
}

/// What the top of a ground column is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CubeSurface {
    /// Grass (1 m) over dirt (to 4 m) over stone.
    Grass,
    /// Beaches and shallow sea floors: sand to 4 m.
    Sand,
    /// Sea floors deeper than [`GRAVEL_DEPTH`], steep shores and shores near an edge: gravel
    /// to 2 m.
    Gravel,
    /// Above the snow line on gentle slopes: snow (1 m) over stone.
    Snow,
    /// Bare rock, and the crest of an edge at the shore: stone.
    Stone,
    /// Bare rock of the slate regions and of the slate strata: slate to 2 m.
    Slate,
}

impl CubeSurface {
    /// The surface of a column at `p` (edge distance `delta` m) whose surface lies at `height`
    /// m with the slope `slope`, on a body with the sea level `sea`. The beach, the snow line
    /// and the rock are evaluated only where they decide.
    pub(crate) fn of(
        field: &CubeField,
        p: DVec3,
        delta: f64,
        height: f64,
        slope: f64,
        sea: f64,
    ) -> Self {
        let rock = || {
            if field.is_slate(p)
                || slope > super::field::STRATA_SLOPE && field.in_slate_stratum(p, height)
            {
                Self::Slate
            } else {
                Self::Stone
            }
        };
        if height < sea {
            return if height < sea - GRAVEL_DEPTH {
                Self::Gravel
            } else {
                Self::Sand
            };
        }
        if height <= sea + super::field::BEACH_MAX {
            let beach = field.beach_height(p);
            if height <= sea + beach {
                // Near an edge the shore is the dike or the rim of the land bridge: stone on
                // the crest, gravel within the shaping's reach (which the beach's own noise
                // lets end here sooner, there later); elsewhere sand, shingle where steep.
                let reach = field.edge_reach() * (0.3 + 0.7 * beach / super::field::BEACH_MAX);
                return if delta < EDGE_STONE {
                    Self::Stone
                } else if delta < reach || slope > SHINGLE_SLOPE {
                    Self::Gravel
                } else {
                    Self::Sand
                };
            }
        }
        if slope > ROCK_SLOPE {
            rock()
        } else if height > field.lowest_snow_line() && height > field.snow_line(p) {
            if slope < SNOW_SLOPE {
                Self::Snow
            } else {
                rock()
            }
        } else {
            Self::Grass
        }
    }

    /// The two layers `(state, depth below the surface in m)` and the base state.
    pub(crate) fn layers(
        self,
        palette: &TerrainPalette,
    ) -> ([(BlockStateId, f64); 2], BlockStateId) {
        let stone = palette.stone;
        let layers = match self {
            Self::Grass => [(palette.grass, 1.0), (palette.dirt, DEEPEST_LAYER)],
            Self::Sand => [(palette.sand, DEEPEST_LAYER), (palette.sand, DEEPEST_LAYER)],
            Self::Gravel => [(palette.gravel, 2.0), (palette.gravel, 2.0)],
            Self::Snow => [(palette.snow, 1.0), (stone, 1.0)],
            Self::Stone => [(stone, 1.0), (stone, 1.0)],
            Self::Slate => [(palette.slate, 2.0), (palette.slate, 2.0)],
        };
        (layers, stone)
    }
}

/// Field values are clamped to this magnitude (m) before thresholds are derived from them.
const VALUE_GUARD: f64 = 1.0e12;

fn guard(value: f64) -> f64 {
    if value.is_nan() {
        0.0
    } else {
        cp_core::det::clamp(value, -VALUE_GUARD, VALUE_GUARD)
    }
}

/// The largest row `h` of `level` with `centre(h) − reference < value`.
pub(crate) fn last_row_below(level: u8, reference: i64, value: f64) -> i64 {
    let value = guard(value);
    let z = reference as f64;
    let size = cell_size(level);
    let below = |h: i64| centre(level, h) - z < value;
    let mut h = ((value + z) / size - 0.5).floor() as i64;
    while below(h + 1) {
        h += 1;
    }
    while !below(h) {
        h -= 1;
    }
    h
}

/// The smallest row `h` of `level` with `centre(h) − reference > value`.
pub(crate) fn first_row_above(level: u8, reference: i64, value: f64) -> i64 {
    let value = guard(value);
    let z = reference as f64;
    let size = cell_size(level);
    let above = |h: i64| centre(level, h) - z > value;
    let mut h = ((value + z) / size - 0.5).floor() as i64 + 1;
    while above(h - 1) {
        h -= 1;
    }
    while !above(h) {
        h += 1;
    }
    h
}

/// One column of face-local rows of one level, as thresholds.
///
/// Cell by cell it equals the plain rule ([`reference_state`]): ground below the surface with
/// the layers from the top (the top ground cell always takes the first layer), then the far
/// canopy up to its top, then water below the sea level, then air. A column with a far canopy
/// keeps its leaves on top like a surface layer: its highest ground or canopy cell is leaves
/// even where the canopy is thinner than a cell, so forests show on every level.
///
/// A column under the sea (`H' <` sea level) keeps its top cell below the sea level as water on
/// every level, like a surface layer: by the centre rule alone a sea floor shallower than half
/// a cell rounded up to a ground cell flush with the sea, so that shallow seas drained on the
/// coarse levels (floors up to 16 m deep at level 5, up to 128 m at level 8) and the planet
/// read as a desert of sand and gravel from the air (beauty review E3, round 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CubeColumn {
    ground_top: i64,
    starts: [i64; 2],
    states: [BlockStateId; 3],
    /// The highest canopy row (at least `ground_top`); `None` without a canopy.
    canopy_top: Option<i64>,
    canopy: BlockStateId,
    water_top: i64,
    water: BlockStateId,
}

/// The inputs of one column.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ColumnSpec {
    /// The column's level.
    pub(crate) level: u8,
    /// `Z_F` of the column's face.
    pub(crate) reference: i64,
    /// `H'` (m above the reference plane).
    pub(crate) surface: f64,
    /// The layers and base below the surface.
    pub(crate) layers: [(BlockStateId, f64); 2],
    pub(crate) base: BlockStateId,
    /// The sea level (m) and the water state.
    pub(crate) sea: f64,
    pub(crate) water: BlockStateId,
    /// The far canopy: its top (m above the reference plane) and its leaves.
    pub(crate) canopy: Option<(f64, BlockStateId)>,
}

impl CubeColumn {
    /// The column of `spec`.
    pub(crate) fn new(spec: &ColumnSpec) -> Self {
        let (level, z, surface) = (spec.level, spec.reference, spec.surface);
        let water_top = last_row_below(level, z, spec.sea);
        let mut ground_top = last_row_below(level, z, surface);
        if guard(surface) < guard(spec.sea) {
            // A sea column: its top cell below the sea level stays water.
            ground_top = ground_top.min(water_top - 1);
        }
        let start0 = first_row_above(level, z, surface - spec.layers[0].1).min(ground_top);
        let start1 = first_row_above(level, z, surface - spec.layers[1].1).min(start0);
        let (canopy_top, canopy) = match spec.canopy {
            Some((top, leaves)) => (Some(last_row_below(level, z, top).max(ground_top)), leaves),
            None => (None, BlockStateId::AIR),
        };
        Self {
            ground_top,
            starts: [start0, start1],
            states: [spec.layers[0].0, spec.layers[1].0, spec.base],
            canopy_top,
            canopy,
            water_top,
            water: spec.water,
        }
    }

    /// The state of row `h`.
    #[inline]
    pub(crate) fn state(&self, h: i64) -> BlockStateId {
        if let Some(top) = self.canopy_top
            && h > self.ground_top.min(top - 1)
            && h <= top
        {
            // The canopy above the ground, and its leaves on the column's top cell.
            return self.canopy;
        }
        if h <= self.ground_top {
            if h >= self.starts[0] {
                self.states[0]
            } else if h >= self.starts[1] {
                self.states[1]
            } else {
                self.states[2]
            }
        } else if h <= self.water_top {
            self.water
        } else {
            BlockStateId::AIR
        }
    }

    /// The lowest row the column leaves as air: features grow from here up.
    pub(crate) fn open_from(&self) -> i64 {
        self.ground_top
            .max(self.canopy_top.unwrap_or(self.ground_top))
            .max(self.water_top)
            + 1
    }
}

/// The plain rule of [`CubeColumn`] for one row (the reference of the tests).
#[cfg(test)]
pub(crate) fn reference_state(spec: &ColumnSpec, h: i64) -> BlockStateId {
    let t = |h: i64| centre(spec.level, h) - spec.reference as f64;
    let surface = spec.surface;
    // Ground lies below the surface; under the sea the last cell below the sea level is water.
    let ground = |h: i64| t(h) < surface && (surface >= spec.sea || t(h + 1) < spec.sea);
    if let Some((top, leaves)) = spec.canopy {
        // The top filled cell of a forest column is leaves, and so is everything between the
        // ground and the canopy's top.
        let filled = |h: i64| ground(h) || t(h) < top;
        if filled(h) && (!filled(h + 1) || !ground(h)) {
            return leaves;
        }
    }
    if ground(h) {
        if !ground(h + 1) {
            return spec.layers[0].0;
        }
        for &(state, depth) in &spec.layers {
            if t(h) > surface - depth {
                return state;
            }
        }
        return spec.base;
    }
    if t(h) < spec.sea {
        spec.water
    } else {
        BlockStateId::AIR
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_core::hash::Rng;

    #[test]
    fn mare_mixes_over_eight_metres_and_does_not_flood_highland_floors() {
        let palette = crate::palette::numbered_palette();
        let state = |x: f64, y: f64, rock: bool| {
            let ground = Ground {
                height: -30.0,
                plain: x * 0.1,
                rock,
                boulder: false,
            };
            dry_material(
                13,
                DVec3::new(x, y, 2750.0),
                300.0,
                ground,
                (0.1, 0.0),
                &palette,
            )
        };
        let mut dark = 0;
        for i in 0..256 {
            let y = f64::from(i);
            assert_eq!(state(-4.0, y, false), palette.water);
            assert_eq!(state(4.0, y, false), palette.grass);
            assert_eq!(state(4.0, y, true), palette.stone);
            dark += usize::from(state(0.0, y, false) == palette.water);
        }
        assert!((80..180).contains(&dark));
    }

    #[test]
    fn row_thresholds_match_the_exact_predicate() {
        let mut rng = Rng::new(12, 1);
        for _ in 0..20_000 {
            let level = rng.range_u32(0, 11) as u8;
            let reference = i64::from(rng.range_u32(0, 40_000)) - 20_000;
            let value = rng.range_f64(-2000.0, 2000.0);
            let below = last_row_below(level, reference, value);
            let t = |h: i64| centre(level, h) - reference as f64;
            assert!(t(below) < value && t(below + 1) >= value);
            let above = first_row_above(level, reference, value);
            assert!(t(above) > value && t(above - 1) <= value);
            // Exactly on a centre.
            let on = t(below + 1);
            assert_eq!(last_row_below(level, reference, on), below);
        }
        let _ = (
            last_row_below(3, 0, f64::NAN),
            first_row_above(3, 0, f64::INFINITY),
        );
    }

    #[test]
    fn columns_equal_the_reference_rule() {
        let mut rng = Rng::new(13, 1);
        let states = [1, 2, 3, 4, 5, 6].map(BlockStateId);
        for _ in 0..4000 {
            let level = rng.range_u32(0, 9) as u8;
            let reference = i64::from(rng.range_u32(0, 30_000)) - 15_000;
            let surface = rng.range_f64(-120.0, 900.0);
            let first = rng.range_f64(0.0, 4.0);
            let spec = ColumnSpec {
                level,
                reference,
                surface,
                layers: [
                    (states[0], first),
                    (states[1], first + rng.range_f64(0.0, 4.0)),
                ],
                base: states[2],
                sea: rng.range_f64(-20.0, 20.0),
                water: states[3],
                canopy: (rng.range_u32(0, 2) == 0)
                    .then(|| (surface + rng.range_f64(0.0, 12.0), states[4])),
            };
            let column = CubeColumn::new(&spec);
            let size = 1_i64 << level;
            let around = (reference as f64 + surface) as i64 / size;
            for h in around - 40..around + 40 {
                assert_eq!(column.state(h), reference_state(&spec, h), "{spec:?} {h}");
            }
            assert!(column.state(column.open_from()).is_air());
            assert!(!column.state(column.open_from() - 1).is_air());
        }
    }

    #[test]
    fn sea_columns_keep_water_on_top_on_every_level() {
        let states = [1, 2, 3, 4].map(BlockStateId);
        let (ground, water) = (states[0], states[3]);
        // Heimat's faces: Z_F = o + R and o - R (the heights of a negative face run the other
        // way, which the column does not see), and a face on the lattice.
        for reference in [21_845_i64, -19_115, 0] {
            for level in 0..=8_u8 {
                for depth in [0.5, 2.0, 6.0, 40.0, 300.0] {
                    let sea = 0.0;
                    let spec = ColumnSpec {
                        level,
                        reference,
                        surface: sea - depth,
                        layers: [(ground, 4.0), (ground, 4.0)],
                        base: states[1],
                        sea,
                        water,
                        canopy: None,
                    };
                    let column = CubeColumn::new(&spec);
                    let t = |h: i64| centre(level, h) - reference as f64;
                    // The top cell is the last one whose centre lies below the sea level, and
                    // it is water, however shallow the sea is against the cell.
                    let top = column.open_from() - 1;
                    assert!(t(top) < sea && t(top + 1) >= sea, "{spec:?}");
                    assert_eq!(column.state(top), water, "{spec:?}");
                    assert_eq!(column.state(top + 1), BlockStateId::AIR);
                    // Ground follows below: at once where the floor is shallower than the
                    // cell, and never above the floor.
                    let floor = (top - 400..top).rev().find(|&h| column.state(h) != water);
                    let floor = floor.expect("ground below the water");
                    assert_eq!(column.state(floor), ground, "{spec:?}");
                    assert!(t(floor) < sea - depth, "{spec:?}");
                    for h in top - 40..=top + 2 {
                        assert_eq!(column.state(h), reference_state(&spec, h), "{spec:?} {h}");
                    }
                }
                // Land at the sea level and above it is untouched: no water on top.
                for height in [0.0, 0.3, 5.0] {
                    let spec = ColumnSpec {
                        level,
                        reference,
                        surface: height,
                        layers: [(ground, 4.0), (ground, 4.0)],
                        base: states[1],
                        sea: 0.0,
                        water,
                        canopy: None,
                    };
                    let column = CubeColumn::new(&spec);
                    assert_ne!(column.state(column.open_from() - 1), water, "{spec:?}");
                }
            }
        }
    }
}
