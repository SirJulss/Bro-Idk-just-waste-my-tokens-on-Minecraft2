//! The height field of `cubeplanet:cube_hills` (STREAMING.md §4.3): 3D channels of
//! `cp_core::noise::Fbm` at the reference-cube point `P` of a column, band-limited per level,
//! and the land bridge along the cube's edges; plus the slow 3D fields that decide snow, rock,
//! wood and dryness.

use cp_core::det;
use cp_core::hash::hash_combine;
use cp_core::math::{DVec3, smoothstep};
use cp_core::noise::Fbm;

use super::craters::{Craters, Relief};
use super::noise3::BandLimitedNoise3;
use crate::error::WorldgenError;
use crate::field::{MAX_OCTAVES, NoiseShape};

/// One noise channel of the height field: `octaves` octaves of `Fbm` (lacunarity 2, gain 0.5)
/// whose first octave has the wavelength `wavelength_m`, contributing up to `amplitude_m`.
#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CubeChannel {
    /// Wavelength of the first octave (m), finite and > 0.
    pub wavelength_m: f64,
    /// Octaves at full resolution, at most 32.
    pub octaves: u32,
    /// Amplitude (m, or the warp's displacement per axis), finite and ≥ 0; multiplied by
    /// [`CubeHillsConfig::relief_scale`] for the height channels.
    pub amplitude_m: f64,
}

/// The mountain mask: plain noise mapped through `smoothstep(from, to, c)` to `[0, 1]`.
#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CubeMask {
    /// Wavelength of the first octave (m), finite and > 0.
    pub wavelength_m: f64,
    /// Octaves at full resolution, at most 32.
    pub octaves: u32,
    /// The mask is 0 below this channel value ...
    pub from: f64,
    /// ... and 1 above this one (`from < to`).
    pub to: f64,
}

/// Parameters of [`crate::CubeHillsSource`] (STREAMING.md §4.3–§4.5); the defaults are the
/// contract's.
///
/// `H_L(P)`, metres above the reference surface, is
/// `continents · c − continent_offset + hills · h + mountains · m · r² + detail · d` with the
/// band-limited channel values `c`, `h`, `d` in `[−1, 1]`, the mask `m` in `[0, 1]` and
/// `r = (ridged + 1) / 2`; hills and mountains are sampled at the domain-warped point. Every
/// height amplitude is multiplied by `relief_scale` (the warp is a horizontal displacement and
/// is not).
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CubeHillsConfig {
    /// Factor on every height amplitude, `(0, 1]`; cp-app passes `min(1, edge / 40,960)`.
    pub relief_scale: f64,
    /// Plain, 8,192 m, 3 octaves, 40 m.
    pub continents: CubeChannel,
    /// Subtracted from the continents (m, scaled by `relief_scale`): 8 m.
    pub continent_offset_m: f64,
    /// Plain, warped, 512 m, 6 octaves, 24 m.
    pub hills: CubeChannel,
    /// Ridged, warped, 3,072 m, 6 octaves, 900 m (times the mask and `r²`).
    pub mountains: CubeChannel,
    /// Plain, 9,000 m, 2 octaves, `smoothstep(0.10, 0.45, c)`.
    pub mountain_mask: CubeMask,
    /// Plain, 48 m, 2 octaves, 1.5 m.
    pub detail: CubeChannel,
    /// `domain_warp3` of `P` for hills and mountains: 1,500 m, 2 octaves, at most 300 m per axis,
    /// identical on every level.
    pub warp: CubeChannel,
    /// The mean edge distance (m) within which the land bridge lifts the ground to about 5 m
    /// above the sea level or the reference surface, whichever is higher: 128 m. Along an edge
    /// the distance varies between 0.3 and 1.7 times this value ([`CubeField::surface`]).
    pub land_bridge_inner_m: f64,
    /// The mean edge distance (m) at which the land bridge has faded out by smoothstep: 512 m
    /// (the fade is 0.39 to 1.17 times `outer − inner` wide).
    pub land_bridge_outer_m: f64,
    /// Mean height of the snow line above the reference surface (m): 520 m.
    pub snow_line_m: f64,
    /// The snow line wanders by up to this much (3D noise, m): 60 m.
    pub snow_line_variation_m: f64,
    /// Share of the 8 m grid cells in the densest forests that hold a tree, `[0, 1]`: 0.9.
    pub tree_density: f64,
    /// No trees within this edge distance (m), at least 16 m: 32 m.
    pub tree_edge_margin_m: f64,
    /// On the levels above the trees' canopy stand-in (4 to the root level) forests rise by up to
    /// 12 m with the leaves of their species on the column's top cell (needs trees).
    pub far_canopy: bool,
    /// The landmarks around the start point (towers, fins, plaza); Heimat only.
    pub landmarks: bool,
    /// Impact craters: factor on their depth and rims, `[0, 2]`; 0 (none) unless a body asks for
    /// them. `relief_scale` does not apply. With a water plane at or below -128 m the
    /// ground is dry and the palette's water slot supplies solid mare rock.
    pub craters: f64,
}

impl Default for CubeHillsConfig {
    fn default() -> Self {
        let channel = |wavelength_m, octaves, amplitude_m| CubeChannel {
            wavelength_m,
            octaves,
            amplitude_m,
        };
        Self {
            relief_scale: 1.0,
            continents: channel(8192.0, 3, 40.0),
            continent_offset_m: 8.0,
            hills: channel(512.0, 6, 24.0),
            mountains: channel(3072.0, 6, 900.0),
            mountain_mask: CubeMask {
                wavelength_m: 9000.0,
                octaves: 2,
                from: 0.10,
                to: 0.45,
            },
            detail: channel(48.0, 2, 1.5),
            warp: channel(1500.0, 2, 300.0),
            land_bridge_inner_m: 128.0,
            land_bridge_outer_m: 512.0,
            snow_line_m: 520.0,
            snow_line_variation_m: 60.0,
            tree_density: 0.9,
            // 32 m, not the smallest margin: with 16 m (tried for the beauty review E3, round
            // 5, against the treeless lawn along every edge) trees stood on the crest of the
            // edges, whose skyline then moved by up to 1.19 coarse cells when a level
            // switched (gate A10's pop probe; 1.16 with 32 m).
            tree_edge_margin_m: 32.0,
            far_canopy: true,
            landmarks: false,
            craters: 0.0,
        }
    }
}

/// The land bridge lifts the ground this far (m) above the sea level (or the reference surface,
/// whichever is higher): above the beaches (at most 4.2 m, [`BEACH_MAX`]), so that the bridge
/// is meadow and only its seaward rim a beach. Lifted to the sea level exactly, every one of the
/// twelve edges wore the same dead-flat strip of sand 128 to 512 m wide (beauty review E3,
/// round 1). Every column within the inner distance still lies above the sea, so no water
/// reaches an edge.
pub(crate) const BRIDGE_RISE: f64 = 5.0;

/// All valid terrain lies above this plane. A crater world with its water plane here
/// or deeper has no sea, including inside the deepest overlapping bowls.
pub(crate) const MIN_LOW_BOUND: f64 = -128.0;

/// Keep one inward neighbour beside every diagonal cell, even inside a deep bowl.
/// Stop at the datum, so this support never forms a raised rim along the cube.
fn dry_support(level: u8, delta: f64) -> f64 {
    det::min(0.0, 1.5 * crate::region::cell_size(level) - delta)
}

/// Column sample shared between the height grid and the material pass. The mare follows
/// the terrain before excavation and edge support.
#[derive(Clone, Copy, Default)]
pub(crate) struct Ground {
    pub(crate) height: f64,
    pub(crate) plain: f64,
    pub(crate) rock: bool,
    pub(crate) boulder: bool,
}

/// The edge distance the land bridge reads wanders by up to this much (m, two octaves of
/// [`EDGE_WOBBLE_FREQUENCY`]): the bridge's rim is a coast, not a line parallel to the edge.
const EDGE_WOBBLE: f64 = 180.0;
const EDGE_WOBBLE_FREQUENCY: f64 = 1.0 / 700.0;
/// The bridge's widths and the height cap vary along an edge with two octaves of this
/// frequency (4 km).
const EDGE_ALONG_FREQUENCY: f64 = 1.0 / 4000.0;
/// The inner bridge distance is `inner · (1 ± EDGE_INNER_SPAN)`.
const EDGE_INNER_SPAN: f64 = 0.7;
/// The fade of the bridge is `(outer − inner) · (EDGE_FADE.0 ± EDGE_FADE.1)` wide.
const EDGE_FADE: (f64, f64) = (0.78, 0.39);
/// Every column lies at least `sea + EDGE_DIKE − max(0, δ − plateau)` high (m): the crest of an
/// edge stays above the sea where the bridge is narrow or missing (a sand bar three metres
/// wide on levels 0 and 1), so that no water reaches an edge and the ground on the diagonal
/// between two faces is ground for both. From level 2 on the dike has a plateau one cell of
/// the level wide ([`dike_plateau`]): the columns next to an edge are land on every level.
/// Without it the dike vanished between the cell centres of the coarse levels, two seas met on
/// the crest of an edge, and the Holes view found back faces of the far sea's cells along
/// that crest (119 magenta pixels on the flight, gate A1).
const EDGE_DIKE: f64 = 1.5;

/// The width (m) of the dike's plateau on `level`: none on levels 0 and 1, one cell above.
#[inline]
pub(crate) fn dike_plateau(level: u8) -> f64 {
    if level < 2 {
        0.0
    } else {
        f64::from(1_u32 << level.min(31))
    }
}
/// The height cap near an edge: `floor + EDGE_CAP.0 ± EDGE_CAP.1 + EDGE_CAP_SLOPE · δ` (m),
/// blended over [`EDGE_CAP_BLEND`] m. Beyond an edge every column takes the height of the
/// edge point (clamped charts), so the ground there is the extrusion of the edge's profile as
/// wide as the edge is high: mountains at an edge became a stepped pyramid of straight bands
/// of snow, stone and slate 300 to 500 m long (beauty review E3, round 4). Capped, mountains
/// run out towards an edge as foothills and the extrusion is at most 25 to 85 m wide.
const EDGE_CAP: (f64, f64) = (50.0, 30.0);
const EDGE_CAP_SLOPE: f64 = 0.8;
const EDGE_CAP_BLEND: f64 = 30.0;
const EDGE_NOISE: Fbm = Fbm::new(2, 2.0, 0.5);
const SALT_EDGE_WOBBLE: u64 = 0x4355_4245_4544_0010;
const SALT_EDGE_INNER: u64 = 0x4355_4245_4544_0011;
const SALT_EDGE_FADE: u64 = 0x4355_4245_4544_0012;
const SALT_EDGE_CAP: u64 = 0x4355_4245_4544_0014;

/// The polynomial smooth minimum of `a` and `b` with the blend width `k` (> 0): the minimum
/// where they differ by `k` or more, up to `k / 4` below it where they are equal;
/// non-decreasing in both.
#[inline]
pub(crate) fn smooth_min(a: f64, b: f64, k: f64) -> f64 {
    let h = det::max(k - (a - b).abs(), 0.0) / k;
    det::min(a, b) - 0.25 * h * h * k
}

/// Smallest accepted tree edge margin (m): the largest reach of a tree from its trunk on the
/// canopy levels (6 m radius plus half a level-3 cell, rounded up) and a margin, so that every
/// tree stays inside its own face's chart.
pub(crate) const MIN_TREE_EDGE_MARGIN: f64 = 16.0;

impl CubeHillsConfig {
    /// Checks the documented ranges.
    ///
    /// # Errors
    /// [`WorldgenError::InvalidConfig`] naming the first value out of range.
    pub(crate) fn validate(&self) -> Result<(), WorldgenError> {
        let invalid = |what: &str| Err(WorldgenError::InvalidConfig(format!("cube hills: {what}")));
        let channel = |c: &CubeChannel| {
            c.wavelength_m.is_finite()
                && c.wavelength_m > 0.0
                && c.octaves <= MAX_OCTAVES
                && c.amplitude_m.is_finite()
                && c.amplitude_m >= 0.0
        };
        if !(self.relief_scale.is_finite() && self.relief_scale > 0.0 && self.relief_scale <= 1.0) {
            return invalid("relief_scale must lie in (0, 1]");
        }
        for (name, c) in [
            ("continents", &self.continents),
            ("hills", &self.hills),
            ("mountains", &self.mountains),
            ("detail", &self.detail),
            ("warp", &self.warp),
        ] {
            if !channel(c) {
                return invalid(&format!("channel `{name}` out of range"));
            }
        }
        let mask = &self.mountain_mask;
        if !(mask.wavelength_m.is_finite()
            && mask.wavelength_m > 0.0
            && mask.octaves <= MAX_OCTAVES
            && mask.from.is_finite()
            && mask.to.is_finite()
            && mask.from < mask.to)
        {
            return invalid("mountain_mask out of range (from < to, wavelength > 0)");
        }
        if !self.continent_offset_m.is_finite() {
            return invalid("continent_offset_m must be finite");
        }
        if !(self.land_bridge_inner_m.is_finite()
            && self.land_bridge_outer_m.is_finite()
            && 0.0 <= self.land_bridge_inner_m
            && self.land_bridge_inner_m < self.land_bridge_outer_m)
        {
            return invalid("the land bridge needs 0 <= inner < outer");
        }
        if !(self.snow_line_m.is_finite()
            && self.snow_line_variation_m.is_finite()
            && self.snow_line_variation_m >= 0.0)
        {
            return invalid("snow line out of range");
        }
        if !(0.0..=1.0).contains(&self.tree_density) {
            return invalid("tree_density must lie in [0, 1]");
        }
        if !(self.tree_edge_margin_m.is_finite() && self.tree_edge_margin_m >= MIN_TREE_EDGE_MARGIN)
        {
            return invalid("tree_edge_margin_m must be at least 16 m");
        }
        if !(0.0..=2.0).contains(&self.craters) {
            return invalid("craters must lie in [0, 2]");
        }
        Ok(())
    }
}

const SALT_CONTINENTS: u64 = 0x4355_4245_434F_0001;
const SALT_HILLS: u64 = 0x4355_4245_4849_0002;
const SALT_MOUNTAINS: u64 = 0x4355_4245_4D4F_0003;
const SALT_MASK: u64 = 0x4355_4245_4D41_0004;
const SALT_DETAIL: u64 = 0x4355_4245_4445_0005;
const SALT_WARP: u64 = 0x4355_4245_5741_0006;
const SALT_SNOW: u64 = 0x4355_4245_534E_0007;
const SALT_ROCK: u64 = 0x4355_4245_524F_0008;
const SALT_FOREST: u64 = 0x4355_4245_464F_0009;
const SALT_GROVE: u64 = 0x4355_4245_4752_000A;
const SALT_DRY: u64 = 0x4355_4245_4452_000B;
const SALT_BEACH: u64 = 0x4355_4245_4245_0015;
const SALT_CANOPY: u64 = 0x4355_4245_4341_0016;

/// The snow line's noise: two octaves of 700 m.
const SNOW: Fbm = Fbm::new(2, 2.0, 0.5);
const SNOW_FREQUENCY: f64 = 1.0 / 700.0;
/// Slate instead of stone where this one-octave noise of 900 m exceeds 0.2.
const ROCK: Fbm = Fbm::new(1, 2.0, 0.5);
const ROCK_FREQUENCY: f64 = 1.0 / 900.0;
const SLATE_FROM: f64 = 0.2;
/// The strata of bare rock ([`CubeField::in_slate_stratum`]): the mean thickness of a bed (m),
/// the shares of a bed that are slate (lowest and highest, drawn per bed), the two warps of
/// the beds (m and the frequency of their noise), how far the beds' thickness wanders (m, with
/// the wavelength of that wander in m of bed height) and the dip of the beds (rise over run,
/// about 9°) along [`STRATA_DIP_AXIS`].
const STRATA_PERIOD: f64 = 48.0;
const STRATA_SLATE: (f64, f64) = (0.2, 0.5);
const STRATA_WARP: (f64, f64) = (40.0, 1.0 / 400.0);
const STRATA_WARP_FINE: (f64, f64) = (8.0, 1.0 / 80.0);
const STRATA_WANDER: (f64, f64) = (16.0, 170.0);
const STRATA_DIP: f64 = 0.16;
/// A unit vector: the beds are planes in space, so they dip differently on every face.
const STRATA_DIP_AXIS: DVec3 = DVec3::new(0.635_000_635, 0.381_000_381, -0.673_100_673);
const STRATA_SALT: u64 = 0x5354_5241_5441_0001;
const STRATA_SALT_FINE: u64 = 0x5354_5241_5441_0002;
const STRATA_SALT_WANDER: u64 = 0x5354_5241_5441_0003;
const STRATA_SALT_SHARE: u64 = 0x5354_5241_5441_0004;
/// Strata show only on rock steeper than this (rise over run): on gentler rock, bands of
/// equal thickness followed the contours like the lines of a map (beauty review E3, round 4).
pub(crate) const STRATA_SLOPE: f64 = 1.4;
/// Forests: two octaves of 320 m; dense from `FOREST_RAMP.1` on.
const FOREST: Fbm = Fbm::new(2, 2.0, 0.5);
const FOREST_FREQUENCY: f64 = 1.0 / 320.0;
const FOREST_RAMP: (f64, f64) = (-0.05, 0.3);
/// Groves and clearings in the forests: one octave of 60 m.
const GROVE: Fbm = Fbm::new(1, 2.0, 0.5);
const GROVE_FREQUENCY: f64 = 1.0 / 60.0;
/// Dry and lush regions: two octaves of 1,400 m.
const DRY: Fbm = Fbm::new(2, 2.0, 0.5);
const DRY_FREQUENCY: f64 = 1.0 / 1400.0;
/// The dry regions keep this share of their trees at most.
const DRY_THINNING: f64 = 0.6;
/// Beaches: two octaves of 600 m decide how high above the sea the sand reaches, between
/// `BEACH_RANGE.0` and `BEACH_RANGE.0 + BEACH_RANGE.1` m in a temperate climate; a cold
/// climate keeps `1 − BEACH_COLD` of that, a dry one adds up to `BEACH_DRY` of it. With one
/// height of 2.5 m everywhere every coast and every lake wore the same beige rim, and low
/// islands were flats of sand (beauty review E3, round 5).
const BEACH: Fbm = Fbm::new(2, 2.0, 0.5);
const BEACH_FREQUENCY: f64 = 1.0 / 600.0;
const BEACH_RANGE: (f64, f64) = (0.4, 2.6);
const BEACH_COLD: f64 = 0.7;
const BEACH_DRY: f64 = 0.4;
/// No beach reaches higher above the sea than this (m).
pub(crate) const BEACH_MAX: f64 = (BEACH_RANGE.0 + BEACH_RANGE.1) * (1.0 + BEACH_DRY);
/// The top of the far canopy: two octaves of 160 m break it into clumps.
const CANOPY: Fbm = Fbm::new(2, 2.0, 0.5);
const CANOPY_FREQUENCY: f64 = 1.0 / 160.0;

/// The evaluated height field of one configuration and seed.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CubeField {
    pub(crate) craters: Craters,
    pub(crate) dry_impacts: bool,
    pub(crate) continents: BandLimitedNoise3,
    pub(crate) hills: BandLimitedNoise3,
    pub(crate) mountains: BandLimitedNoise3,
    pub(crate) mask: BandLimitedNoise3,
    pub(crate) detail: BandLimitedNoise3,
    /// Amplitudes (m) after the relief scale.
    pub(crate) continents_m: f64,
    pub(crate) continent_offset_m: f64,
    pub(crate) hills_m: f64,
    pub(crate) mountains_m: f64,
    pub(crate) detail_m: f64,
    pub(crate) mask_from: f64,
    pub(crate) mask_to: f64,
    pub(crate) warp: Fbm,
    pub(crate) warp_seed: u64,
    pub(crate) warp_frequency: f64,
    pub(crate) warp_m: f64,
    pub(crate) bridge_inner: f64,
    pub(crate) bridge_outer: f64,
    /// The land bridge lifts the ground to this height: `max(0, sea level)` +
    /// [`BRIDGE_RISE`].
    pub(crate) bridge_floor: f64,
    /// `max(0, sea level)` + [`EDGE_DIKE`].
    dike: f64,
    edge_seed: u64,
    snow_seed: u64,
    snow_line: f64,
    snow_variation: f64,
    rock_seed: u64,
    forest_seed: u64,
    grove_seed: u64,
    dry_seed: u64,
    beach_seed: u64,
    canopy_seed: u64,
}

/// The climate of a place: how it shifts the generator's regional fields. An E3 stand-in for
/// the climate sides of the game plan ("Seite = Klima"), which E6's terrain replaces: with one
/// climate on all six faces every face showed the same temperate meadows, oak rows and coasts
/// (beauty review E3, round 2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Climate {
    /// Added to the dryness noise (the sum is clamped to `[−1, 1]`).
    pub dryness: f64,
    /// Factor of the configured snow line (> 0).
    pub snow: f64,
    /// Factor of the wood density (≥ 0; the product is capped at 1).
    pub wood: f64,
    /// The lowest height (m) the tree species count the ground at ([`CubeField::species_height`];
    /// spruce takes over between 220 m and 420 m): above 220 m a share of the trees is spruce
    /// from the coast on. The snow factor alone moved the spruce line down but left the
    /// coasts and lowlands of the boreal face oak and birch like the start face (beauty review
    /// E3, round 3).
    pub conifer_floor: f64,
    /// The least value of the ground map's alpine channel (0..1), which cools the green of
    /// the meadows and thins their flowers: the grass of a cold face is not the start face's.
    pub cold: f64,
}

impl Climate {
    /// The climate of the start face: the fields as configured.
    pub(crate) const TEMPERATE: Self = Self {
        dryness: 0.0,
        snow: 1.0,
        wood: 1.0,
        conifer_floor: 0.0,
        cold: 0.0,
    };
}

/// The climates of the six faces, `[axis][negative]`: +X boreal (half the snow line, three
/// trees in four spruce from the coast on, cool grass), −X lush (wet, dense wood), +Y cold
/// (snow from about 110 m, thin taiga of spruce, cold grass), −Y dry steppe (dry, sparse
/// birch), +Z temperate (the start face S, as configured), −Z mild and open (drier, thin wood
/// with a few spruce, a high snow line).
const FACE_CLIMATES: [[Climate; 2]; 3] = [
    [
        Climate {
            dryness: 0.0,
            snow: 0.5,
            wood: 1.0,
            // Spruce shares of 0.75, 0.9 and 0.15 (the heights at which the species ramp
            // reaches them).
            conifer_floor: 355.0,
            cold: 0.35,
        },
        Climate {
            dryness: -0.5,
            snow: 1.0,
            wood: 1.3,
            conifer_floor: 0.0,
            cold: 0.0,
        },
    ],
    [
        Climate {
            dryness: 0.1,
            snow: 0.21,
            wood: 0.6,
            conifer_floor: 381.0,
            cold: 0.6,
        },
        Climate {
            dryness: 0.6,
            snow: 1.0,
            wood: 0.35,
            conifer_floor: 0.0,
            cold: 0.0,
        },
    ],
    [
        Climate::TEMPERATE,
        Climate {
            dryness: 0.3,
            snow: 1.35,
            wood: 0.7,
            conifer_floor: 268.0,
            cold: 0.0,
        },
    ],
];

impl CubeField {
    /// The field of `config` (validated) for `seed` on a body with the sea level `sea_level`.
    pub(crate) fn new(seed: u64, config: &CubeHillsConfig, sea_level: f64) -> Self {
        let noise = |salt, c: &CubeChannel, shape| {
            BandLimitedNoise3::new(hash_combine(seed, salt), c.wavelength_m, c.octaves, shape)
        };
        let scale = config.relief_scale;
        let mask = &config.mountain_mask;
        Self {
            continents: noise(SALT_CONTINENTS, &config.continents, NoiseShape::Plain),
            hills: noise(SALT_HILLS, &config.hills, NoiseShape::Plain),
            mountains: noise(SALT_MOUNTAINS, &config.mountains, NoiseShape::Ridged),
            mask: BandLimitedNoise3::new(
                hash_combine(seed, SALT_MASK),
                mask.wavelength_m,
                mask.octaves,
                NoiseShape::Plain,
            ),
            detail: noise(SALT_DETAIL, &config.detail, NoiseShape::Plain),
            craters: Craters::new(seed, config.craters),
            dry_impacts: config.craters > 0.0 && sea_level <= MIN_LOW_BOUND,
            continents_m: config.continents.amplitude_m * scale,
            continent_offset_m: config.continent_offset_m * scale,
            hills_m: config.hills.amplitude_m * scale,
            mountains_m: config.mountains.amplitude_m * scale,
            detail_m: config.detail.amplitude_m * scale,
            mask_from: mask.from,
            mask_to: mask.to,
            warp: Fbm::new(config.warp.octaves, 2.0, 0.5),
            warp_seed: hash_combine(seed, SALT_WARP),
            warp_frequency: 1.0 / config.warp.wavelength_m,
            warp_m: config.warp.amplitude_m,
            bridge_inner: config.land_bridge_inner_m,
            bridge_outer: config.land_bridge_outer_m,
            bridge_floor: det::max(0.0, sea_level) + BRIDGE_RISE,
            dike: det::max(0.0, sea_level) + EDGE_DIKE,
            edge_seed: seed,
            snow_seed: hash_combine(seed, SALT_SNOW),
            snow_line: config.snow_line_m,
            snow_variation: config.snow_line_variation_m,
            rock_seed: hash_combine(seed, SALT_ROCK),
            forest_seed: hash_combine(seed, SALT_FOREST),
            grove_seed: hash_combine(seed, SALT_GROVE),
            dry_seed: hash_combine(seed, SALT_DRY),
            beach_seed: hash_combine(seed, SALT_BEACH),
            canopy_seed: hash_combine(seed, SALT_CANOPY),
        }
    }

    /// The domain-warped point of `p` for hills and mountains (identical on every level).
    #[inline]
    pub(crate) fn warped(&self, p: DVec3) -> DVec3 {
        self.warp
            .domain_warp3(self.warp_seed, p, self.warp_frequency, self.warp_m)
    }

    /// The mountain mask for the mask channel value `c`.
    #[inline]
    pub(crate) fn mask_value(&self, c: f64) -> f64 {
        smoothstep(self.mask_from, self.mask_to, c)
    }

    /// Height (m) before impacts and edge shaping at the reference-cube point `p`.
    /// A pure function of `(level, p)`; the mountains are evaluated only where the
    /// mask is positive (elsewhere they contribute exactly nothing).
    pub(crate) fn height(&self, level: u8, p: DVec3) -> f64 {
        let mut height =
            self.continents_m * self.continents.sample(level, p) - self.continent_offset_m;
        let mask = self.mask_value(self.mask.sample(level, p));
        let ridged = mask > 0.0 && self.mountains.kept(level) > 0;
        // The warp only matters where a warped channel keeps an octave.
        let warped = if self.hills.kept(level) > 0 || ridged {
            self.warped(p)
        } else {
            p
        };
        height += self.hills_m * self.hills.sample(level, warped);
        if mask > 0.0 {
            // Without a kept ridged octave the channel is 0 and `r = 1/2`.
            let ridge = if ridged {
                self.mountains.sample(level, warped)
            } else {
                0.0
            };
            let r = 0.5 * (ridge + 1.0);
            height += self.mountains_m * mask * r * r;
        }
        height + self.detail_m * self.detail.sample(level, p)
    }

    /// Give the low hills a skyline, compress the tall ridges of the continental field.
    /// Monotone, so the two endpoints also give the interval.
    pub(crate) fn dry_height(h: f64) -> f64 {
        if h <= 0.0 {
            h
        } else if h <= 25.0 {
            1.8 * h
        } else {
            45.0 + 0.2 * (h - 25.0)
        }
    }

    /// The land bridge weight at the edge distance `delta` (m) for the inner and outer
    /// distances `inner < outer`: 1 up to the inner distance, falling by smoothstep to 0 at the
    /// outer one.
    #[inline]
    pub(crate) fn bridge_weight(inner: f64, outer: f64, delta: f64) -> f64 {
        smoothstep(outer, inner, delta)
    }

    /// `H + w · max(0, floor − H)`: the height lifted towards `floor`. Non-decreasing in
    /// `height`, `weight` and `floor`.
    #[inline]
    pub(crate) fn bridged(height: f64, weight: f64, floor: f64) -> f64 {
        height + weight * det::max(0.0, floor - height)
    }

    /// The largest edge distance (m) at which the land bridge lifts anything.
    fn bridge_reach(&self) -> f64 {
        let inner = self.bridge_inner * (1.0 + EDGE_INNER_SPAN);
        inner + (self.bridge_outer - self.bridge_inner) * (EDGE_FADE.0 + EDGE_FADE.1) + EDGE_WOBBLE
    }

    /// A noise value of the edge shaping in `[−1, 1]`.
    #[inline]
    fn edge_noise(&self, noise: &Fbm, salt: u64, p: DVec3, frequency: f64) -> f64 {
        det::clamp(
            noise.sample3(hash_combine(self.edge_seed, salt), p * frequency),
            -1.0,
            1.0,
        )
    }

    /// `H'_L` from `H_L = height` at the column point `p` with the edge distance `delta`: the
    /// shaping of the ground near the cube's edges. A pure function of `(level, height, p,
    /// delta)` (the level only widens the dike's plateau),
    /// non-decreasing in `height`, and `height` itself wherever no rule applies (far from
    /// every edge: at no cost).
    ///
    /// 1. **Land bridge.** `H1 = H + w · max(0, floor − H)` with
    ///    `w = smoothstep(outer, inner, max(0, δ + wobble))`: the edge distance wanders by up
    ///    to [`EDGE_WOBBLE`] m, the inner distance varies along the edge between 0.3 and 1.7
    ///    times the configured one, and the fade varies as well. One bridge of one
    ///    width on all twelve edges read as a beige line on every edge from orbit and as a
    ///    runway from 300 m (beauty review E3, round 4).
    /// 2. **Dike.** `H2 = max(H1, sea + 1.5 m − max(0, δ − plateau_L))`: the crest of an edge
    ///    always stands above the sea (see [`EDGE_DIKE`]).
    /// 3. **Cap.** `H' = smooth_min(H2, floor + B + 0.8 · δ)`, `B` between 20 and 80 m along
    ///    the edge (see [`EDGE_CAP`]).
    ///
    /// Invariants: `H' > sea − δ` everywhere and `H' > sea` at `δ = 0` (no water at an edge
    /// or beyond it); `H'` is continuous in `p` and `δ`.
    pub(crate) fn edge_shaped(&self, level: u8, height: f64, p: DVec3, delta: f64) -> f64 {
        if self.dry_impacts {
            return det::max(height, dry_support(level, delta));
        }
        let mut out = height;
        if height < self.bridge_floor && delta < self.bridge_reach() {
            let wobble = EDGE_WOBBLE
                * self.edge_noise(&EDGE_NOISE, SALT_EDGE_WOBBLE, p, EDGE_WOBBLE_FREQUENCY);
            let along = self.edge_noise(&EDGE_NOISE, SALT_EDGE_INNER, p, EDGE_ALONG_FREQUENCY);
            let fade = self.edge_noise(&EDGE_NOISE, SALT_EDGE_FADE, p, EDGE_ALONG_FREQUENCY);
            let inner = self.bridge_inner * (1.0 + EDGE_INNER_SPAN * along);
            let outer = inner
                + (self.bridge_outer - self.bridge_inner) * (EDGE_FADE.0 + EDGE_FADE.1 * fade);
            let weight = Self::bridge_weight(inner, outer, det::max(0.0, delta + wobble));
            // The floor itself stays level: a floor that wandered by a few metres was almost
            // flat at heights where the coarse levels round a whole row differently (the LOD
            // consistency test of the edges), which exactly flat ground is known for.
            out = Self::bridged(height, weight, self.bridge_floor);
        }
        out = det::max(out, self.dike - det::max(0.0, delta - dike_plateau(level)));
        let cap_base = self.bridge_floor + EDGE_CAP_SLOPE * delta;
        if out > cap_base + EDGE_CAP.0 - EDGE_CAP.1 - EDGE_CAP_BLEND {
            let cap = cap_base
                + EDGE_CAP.0
                + EDGE_CAP.1 * self.edge_noise(&EDGE_NOISE, SALT_EDGE_CAP, p, EDGE_ALONG_FREQUENCY);
            out = smooth_min(out, cap, EDGE_CAP_BLEND);
        }
        out
    }

    /// The interval of [`Self::edge_shaped`] over every height in `[h_lo, h_hi]`, every point,
    /// every edge distance in `[delta_lo, delta_hi]` and every level in `finest..=coarsest`
    /// (conservative; `delta_hi` may be infinite).
    pub(crate) fn edge_interval(
        &self,
        (finest, coarsest): (u8, u8),
        (h_lo, h_hi): (f64, f64),
        delta_lo: f64,
        delta_hi: f64,
    ) -> (f64, f64) {
        if self.dry_impacts {
            return (
                det::max(h_lo, dry_support(finest, delta_hi)),
                det::max(h_hi, dry_support(coarsest, delta_lo)),
            );
        }
        let span = self.bridge_outer - self.bridge_inner;
        let inner_lo = self.bridge_inner * (1.0 - EDGE_INNER_SPAN);
        let inner_hi = self.bridge_inner * (1.0 + EDGE_INNER_SPAN);
        let outer_lo = inner_lo + span * (EDGE_FADE.0 - EDGE_FADE.1);
        let outer_hi = inner_hi + span * (EDGE_FADE.0 + EDGE_FADE.1);
        let w_lo = if delta_hi.is_finite() {
            Self::bridge_weight(inner_lo, outer_lo, delta_hi + EDGE_WOBBLE)
        } else {
            0.0
        };
        let w_hi = Self::bridge_weight(inner_hi, outer_hi, det::max(0.0, delta_lo - EDGE_WOBBLE));
        let mut lo = Self::bridged(h_lo, w_lo, self.bridge_floor);
        let mut hi = Self::bridged(h_hi, w_hi, self.bridge_floor);
        if delta_hi.is_finite() {
            lo = det::max(lo, self.dike - delta_hi);
        }
        hi = det::max(
            hi,
            self.dike - det::max(0.0, delta_lo - dike_plateau(coarsest)),
        );
        let cap_lo = self.bridge_floor + EDGE_CAP.0 - EDGE_CAP.1 + EDGE_CAP_SLOPE * delta_lo;
        let capped_hi = if delta_hi.is_finite() {
            det::min(
                hi,
                self.bridge_floor + EDGE_CAP.0 + EDGE_CAP.1 + EDGE_CAP_SLOPE * delta_hi,
            )
        } else {
            hi
        };
        (smooth_min(lo, cap_lo, EDGE_CAP_BLEND), capped_hi)
    }

    /// `H'_L` (m) at the column point `p` with the edge distance `delta`.
    #[inline]
    pub(crate) fn surface(&self, level: u8, p: DVec3, delta: f64) -> f64 {
        self.sample(level, p, delta, true).height
    }

    pub(crate) fn sample(&self, level: u8, p: DVec3, delta: f64, blocks: bool) -> Ground {
        let plain = self.height(level, p);
        let (base, relief) = if self.dry_impacts {
            (
                Self::dry_height(plain),
                self.craters.dry_sample(level, p, blocks),
            )
        } else {
            (
                plain,
                Relief {
                    height: self.craters.height(level, p),
                    ..Relief::default()
                },
            )
        };
        Ground {
            height: self.edge_shaped(level, base + relief.height, p, delta),
            plain,
            rock: relief.rock,
            boulder: relief.boulder,
        }
    }

    /// The climate at the body point `p` (see [`Climate`]): the six faces' climates weighted
    /// by `max(0, n_f · p / ‖p‖)^8`, normalised. A pure function of the place: one face's
    /// climate over the inner part of a face, half and half on an edge, a third each at a
    /// corner, with no seam anywhere.
    pub(crate) fn climate(&self, p: DVec3) -> Climate {
        let length = p.length();
        if length <= 0.0 {
            return Climate::TEMPERATE;
        }
        let n = p / length;
        let mut sum = Climate {
            dryness: 0.0,
            snow: 0.0,
            wood: 0.0,
            conifer_floor: 0.0,
            cold: 0.0,
        };
        let mut total = 0.0;
        for (axis, pair) in FACE_CLIMATES.iter().enumerate() {
            let along = n[axis];
            let face = &pair[usize::from(along < 0.0)];
            let w2 = along * along;
            let w4 = w2 * w2;
            let weight = w4 * w4;
            sum.dryness += weight * face.dryness;
            sum.snow += weight * face.snow;
            sum.wood += weight * face.wood;
            sum.conifer_floor += weight * face.conifer_floor;
            sum.cold += weight * face.cold;
            total += weight;
        }
        // The largest component of a unit vector is at least 1/√3: the total is at least 1/81.
        Climate {
            dryness: sum.dryness / total,
            snow: sum.snow / total,
            wood: sum.wood / total,
            conifer_floor: sum.conifer_floor / total,
            cold: sum.cold / total,
        }
    }

    /// The snow line (m above the reference surface) at `p`: the configured line times the
    /// climate's factor, plus its local variation.
    pub(crate) fn snow_line(&self, p: DVec3) -> f64 {
        self.snow_line * self.climate(p).snow
            + self.snow_variation * SNOW.sample3(self.snow_seed, p * SNOW_FREQUENCY)
    }

    /// The lowest the snow line gets anywhere.
    pub(crate) fn lowest_snow_line(&self) -> f64 {
        let factor = FACE_CLIMATES
            .iter()
            .flatten()
            .fold(f64::INFINITY, |least, face| det::min(least, face.snow));
        det::min(self.snow_line * factor, self.snow_line) - self.snow_variation
    }

    /// `height` (m above the reference surface) as the tree species count it at `p`: stretched
    /// by the climate's snow-line factor, so that spruce takes over as far below the snow line
    /// on a cold face as on the temperate one, and no lower than the climate's conifer floor.
    pub(crate) fn species_height(&self, p: DVec3, height: f64) -> f64 {
        let climate = self.climate(p);
        det::max(height / climate.snow, climate.conifer_floor)
    }

    /// True where bare rock is slate rather than stone.
    pub(crate) fn is_slate(&self, p: DVec3) -> bool {
        ROCK.sample3(self.rock_seed, p * ROCK_FREQUENCY) > SLATE_FROM
    }

    /// True where bare rock at `p` with its surface at `height` m lies in a slate stratum.
    ///
    /// The beds are about [`STRATA_PERIOD`] m thick: their coordinate is the height plus the
    /// dip along [`STRATA_DIP_AXIS`], two warps (40 m over 400 m, 8 m over 80 m) and a wander
    /// of the thickness, so that no two beds are equally thick and none runs level; the lower
    /// part of each bed is slate, a share between 20 % and 50 % drawn per bed. A rock face was
    /// one flat grey from foot to summit; the beds let its colour carry its shape (beauty
    /// review E3, round 3). With one thickness and a warp of 20 m they read as a zebra of
    /// level stripes (round 4).
    pub(crate) fn in_slate_stratum(&self, p: DVec3, height: f64) -> bool {
        let seed = self.rock_seed;
        let warp = STRATA_WARP.0 * ROCK.sample3(seed ^ STRATA_SALT, p * STRATA_WARP.1)
            + STRATA_WARP_FINE.0 * ROCK.sample3(seed ^ STRATA_SALT_FINE, p * STRATA_WARP_FINE.1);
        let level = height + STRATA_DIP * p.dot(STRATA_DIP_AXIS) + warp;
        let wander = STRATA_WANDER.0
            * ROCK.sample3(
                seed ^ STRATA_SALT_WANDER,
                DVec3::new(level / STRATA_WANDER.1, 0.5, 0.5),
            );
        let bed = (level + wander) / STRATA_PERIOD;
        let index = bed.floor();
        // The bed's index enters the hash as its two's complement bits.
        let draw = hash_combine(seed ^ STRATA_SALT_SHARE, index as i64 as u64) >> 40;
        let share =
            STRATA_SLATE.0 + (STRATA_SLATE.1 - STRATA_SLATE.0) * (draw as f64 / 16_777_216.0);
        bed - index < share
    }

    /// The dryness of the region around `p` in `[−1, 1]`: positive in dry, negative in lush land.
    pub(crate) fn dryness(&self, p: DVec3) -> f64 {
        det::clamp(
            DRY.sample3(self.dry_seed, p * DRY_FREQUENCY) + self.climate(p).dryness,
            -1.0,
            1.0,
        )
    }

    /// How high above the sea (m) the beach reaches at `p`, in `(0, BEACH_MAX]` (see
    /// [`BEACH`]). A pure, continuous function of the place.
    pub(crate) fn beach_height(&self, p: DVec3) -> f64 {
        let noise = BEACH.sample3(self.beach_seed, p * BEACH_FREQUENCY);
        // Squared: most shores keep a narrow beach, a few a broad one (about half the sand of
        // the constant 2.5 m).
        let share = det::clamp(0.5 + 0.8 * noise, 0.0, 1.0);
        let share = share * share;
        let climate = self.climate(p);
        let cold = 1.0 - BEACH_COLD * det::clamp(climate.cold, 0.0, 1.0);
        let dry = 1.0 + BEACH_DRY * det::clamp(self.dryness(p), 0.0, 1.0);
        (BEACH_RANGE.0 + BEACH_RANGE.1 * share) * cold * dry
    }

    /// How far the edge shaping reaches inland (m): beaches within it are gravel, not sand
    /// (`CubeSurface::of`).
    pub(crate) fn edge_reach(&self) -> f64 {
        self.bridge_outer
    }

    /// The share of the far canopy's rise that its top keeps at `p`, in `[0, 1]`: clumps of
    /// about 80 to 160 m.
    pub(crate) fn canopy_clump(&self, p: DVec3) -> f64 {
        det::clamp(
            0.5 + 0.9 * CANOPY.sample3(self.canopy_seed, p * CANOPY_FREQUENCY),
            0.0,
            1.0,
        )
    }

    /// The wood density at `p` in `[0, 1]`: forests with dense cores, groves and clearings,
    /// thinned in the dry regions. `dryness` is [`Self::dryness`] at `p`.
    pub(crate) fn wood(&self, p: DVec3, dryness: f64) -> f64 {
        let forest = FOREST.sample3(self.forest_seed, p * FOREST_FREQUENCY);
        let core = smoothstep(FOREST_RAMP.0, FOREST_RAMP.1, forest);
        if core <= 0.0 {
            return 0.0;
        }
        let grove = GROVE.sample3(self.grove_seed, p * GROVE_FREQUENCY);
        let groves = 0.6 + 0.4 * det::clamp(0.5 + 0.8 * grove, 0.0, 1.0);
        let thinned = 1.0 - DRY_THINNING * smoothstep(0.2, 0.7, dryness);
        det::min(core * groves * thinned * self.climate(p).wood, 1.0)
    }
}

/// The slope (rise over run) from the heights of the four neighbouring columns
/// `[−u, +u, −v, +v]`, `cell` m apart from the centre column.
#[inline]
pub(crate) fn slope(neighbours: [f64; 4], cell: f64) -> f64 {
    let gu = (neighbours[1] - neighbours[0]) / (2.0 * cell);
    let gv = (neighbours[3] - neighbours[2]) / (2.0 * cell);
    (gu * gu + gv * gv).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_core::coords::MAX_LOD_LEVEL;
    use cp_core::hash::Rng;

    #[test]
    fn default_config_is_valid_and_bad_values_are_rejected() {
        let config = CubeHillsConfig::default();
        assert!(config.validate().is_ok());
        let bad: [fn(&mut CubeHillsConfig); 9] = [
            |c| c.relief_scale = 0.0,
            |c| c.relief_scale = 1.5,
            |c| c.hills.wavelength_m = -1.0,
            |c| c.mountains.octaves = 40,
            |c| c.detail.amplitude_m = f64::NAN,
            |c| c.mountain_mask.to = c.mountain_mask.from,
            |c| c.land_bridge_outer_m = c.land_bridge_inner_m,
            |c| c.tree_density = 1.5,
            |c| c.tree_edge_margin_m = 8.0,
        ];
        for (i, change) in bad.iter().enumerate() {
            let mut config = CubeHillsConfig::default();
            change(&mut config);
            assert!(config.validate().is_err(), "case {i}");
        }
    }

    #[test]
    fn the_land_bridge_lifts_only_near_edges_and_only_up() {
        assert_eq!(CubeField::bridge_weight(128.0, 512.0, 0.0), 1.0);
        assert_eq!(CubeField::bridge_weight(128.0, 512.0, 128.0), 1.0);
        assert_eq!(CubeField::bridge_weight(128.0, 512.0, 512.0), 0.0);
        assert_eq!(CubeField::bridge_weight(128.0, 512.0, 9000.0), 0.0);
        assert!((CubeField::bridge_weight(128.0, 512.0, 320.0) - 0.5).abs() < 1.0e-12);
        let floor = BRIDGE_RISE;
        for height in [-70.0, -5.0, 0.0, 3.0, 800.0] {
            assert!(CubeField::bridged(height, 1.0, floor) >= BRIDGE_RISE);
            assert_eq!(CubeField::bridged(height, 0.0, floor), height);
            assert!(CubeField::bridged(height, 0.5, floor) >= height);
        }
        // Monotonic in the height and the weight.
        let mut previous = f64::NEG_INFINITY;
        for i in 0..200 {
            let value = CubeField::bridged(-80.0 + f64::from(i), 0.7, floor);
            assert!(value >= previous);
            previous = value;
        }
    }

    #[test]
    fn smooth_min_is_a_monotone_lower_bound_of_the_minimum() {
        let mut rng = Rng::new(3, 9);
        for _ in 0..5000 {
            let a = rng.range_f64(-100.0, 100.0);
            let b = rng.range_f64(-100.0, 100.0);
            let k = rng.range_f64(1.0, 60.0);
            let m = smooth_min(a, b, k);
            assert!(m <= det::min(a, b) && m >= det::min(a, b) - 0.25 * k - 1.0e-12);
            if (a - b).abs() >= k {
                assert_eq!(m, det::min(a, b));
            }
            let step = rng.range_f64(0.0, 20.0);
            assert!(smooth_min(a + step, b, k) >= m - 1.0e-12);
            assert!(smooth_min(a, b + step, k) >= m - 1.0e-12);
        }
    }

    #[test]
    fn the_edge_shaping_keeps_its_invariants() {
        let field = CubeField::new(14159, &CubeHillsConfig::default(), 0.0);
        let r = 20_480.0;
        let mut rng = Rng::new(77, 4);
        let (mut lifted, mut capped, mut open_sea) = (0, 0, 0);
        for i in 0..40_000 {
            // Points of the +X face at every edge distance, half of them near an edge.
            let delta = if i % 2 == 0 {
                rng.range_f64(0.0, 1500.0)
            } else {
                rng.range_f64(0.0, r)
            };
            let p = DVec3::new(r, r - delta, rng.range_f64(-r + delta, r - delta));
            let height = rng.range_f64(-74.0, 958.0);
            let level = (i % 11) as u8;
            let shaped = field.edge_shaped(level, height, p, delta);
            // Pure, above the sea at an edge and above the diagonal everywhere.
            assert_eq!(
                shaped.to_bits(),
                field.edge_shaped(level, height, p, delta).to_bits()
            );
            // The columns within a cell of an edge are land from level 2 on.
            if level >= 2 && delta <= dike_plateau(level) {
                assert!(shaped >= EDGE_DIKE, "{shaped} at {delta} on level {level}");
            }
            // A coarser level only lifts.
            assert!(shaped >= field.edge_shaped(0, height, p, delta));
            assert!(shaped > -delta, "{shaped} at {delta}");
            assert!(shaped >= det::min(height, field.bridge_floor - 7.5));
            // Monotone in the height.
            assert!(field.edge_shaped(level, height + 3.0, p, delta) >= shaped - 1.0e-9);
            // The cap: at most 85 m + 0.8 δ above the sea (the bridge floor is 5 m).
            assert!(shaped <= 85.0 + 0.8 * delta + 1.0e-9, "{shaped} at {delta}");
            // Inside every interval that holds its inputs.
            let (lo, hi) = field.edge_interval(
                (0, level),
                (height - 1.0, height + 1.0),
                det::max(0.0, delta - 5.0),
                delta + 5.0,
            );
            assert!(lo <= shaped && shaped <= hi, "{shaped} not in [{lo}, {hi}]");
            // Far from every edge nothing changes.
            if delta > 1300.0 {
                assert_eq!(shaped, height);
            }
            lifted += usize::from(shaped > height);
            capped += usize::from(shaped < height);
            open_sea += usize::from(delta < 300.0 && shaped < 0.0);
        }
        // At an edge itself the crest stands above the sea.
        for i in 0..2000 {
            let p = DVec3::new(r, r, -r + f64::from(i) * 20.0);
            assert!(field.edge_shaped(0, -60.0, p, 0.0) >= EDGE_DIKE);
        }
        // The bridge lifts, the cap lowers, and the sea reaches within 300 m of an edge
        // somewhere (the bridge is not one strip of one width).
        assert!(
            lifted > 200 && capped > 5000 && open_sea > 30,
            "{lifted} {capped} {open_sea}"
        );
    }

    #[test]
    fn strata_are_pure_and_both_rocks_occur() {
        let field = CubeField::new(14159, &CubeHillsConfig::default(), 0.0);
        let mut rng = Rng::new(8, 8);
        let mut slate = 0;
        for _ in 0..20_000 {
            let p = DVec3::new(
                20_480.0,
                rng.range_f64(-20_480.0, 20_480.0),
                rng.range_f64(-20_480.0, 20_480.0),
            );
            let height = rng.range_f64(0.0, 900.0);
            let value = field.in_slate_stratum(p, height);
            assert_eq!(value, field.in_slate_stratum(p, height));
            slate += usize::from(value);
        }
        // Slate takes 20 % to 50 % of a bed: about a third of the rock.
        assert!((5000..9000).contains(&slate), "{slate}");
    }

    #[test]
    fn heights_are_pure_and_mountains_only_under_the_mask() {
        let field = CubeField::new(14159, &CubeHillsConfig::default(), 0.0);
        let twin = CubeField::new(14159, &CubeHillsConfig::default(), 0.0);
        let mut rng = Rng::new(5, 5);
        let mut mountains = 0;
        for _ in 0..3000 {
            let p = DVec3::new(
                20_480.0,
                rng.range_f64(-20_480.0, 20_480.0),
                rng.range_f64(-20_480.0, 20_480.0),
            );
            for level in [0, 3, 7, 10, MAX_LOD_LEVEL] {
                let h = field.height(level, p);
                assert_eq!(h.to_bits(), twin.height(level, p).to_bits());
                assert!((-80.0..1000.0).contains(&h), "{h}");
            }
            if field.mask_value(field.mask.sample(0, p)) > 0.0 {
                mountains += 1;
            }
        }
        // About a quarter of the land lies under the mountain mask (A).
        assert!((300..1500).contains(&mountains), "{mountains}");
    }
}
