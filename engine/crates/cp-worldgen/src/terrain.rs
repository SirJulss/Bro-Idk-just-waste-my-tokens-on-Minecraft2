//! The terrain of the hills test landscape: a band-limited height field, the surface kind of
//! each column and its layers.
//!
//! Height at `(x, z)` m as level `L` sees it:
//!
//! ```text
//! h_L = shelf(c_L + M * micro_mask_L * shore(c_L) * micro_L)
//! c_L = base + A * (wc * hills_L(bend_L(x, z)) + wf * fine_L(bend_L(x, z))) + r_L
//!       + s(r_L) * (D * detail_L(x, z) + G * rough_L(x, z))
//! r_L = R * mask_L * ((ridges_L(warp(x, z)) + 1) / 2)^2
//! ```
//!
//! - `hills_L`: fractal Brownian motion (`Fbm::sample2`), the rolling hills, its octaves from
//!   the hill wavelength down to [`FINE_BELOW`] m; `fine_L` the octaves below that, with
//!   [`FINE_WEIGHT`] of their natural amplitude (`wc`, `wf`: the octaves' shares of the
//!   amplitude of the whole sum). Ripples of a few metres made the height hover around a cell
//!   boundary on flat ground, which broke it into single pits and humps of one metre. Both are
//!   sampled at coordinates bent by a gentle domain warp ([`HILL_WARP`], the same on every
//!   level), so that the contour lines around a hill are not concentric rings, and by a fine
//!   warp of 40 m ([`FINE_WARP`], band-limited: levels 0–3 only), so that the one-metre steps
//!   of a smooth slope meander and break instead of running on as ruled lines;
//! - `ridges_L`: a ridged multifractal (`Fbm::ridged2`), sharp crests near +1, sampled at
//!   coordinates bent by a domain warp of [`RIDGE_WARP`] (the same on every level), so peaks
//!   are lopsided and their crests bend instead of forming round cones;
//! - `mask_L = smoothstep(RIDGE_MASK_LOW, RIDGE_MASK_HIGH, regions_L)`: ridges only rise in
//!   a few regions, elsewhere the term is zero;
//! - `micro_L`: the **micro relief**, billow noise (`Fbm::billow2`) of [`MICRO_NOISE`]: rounded
//!   hummocks and hollows between sharp creases, [`MICRO_AMPLITUDE`] m at most, in full in the
//!   regions a [`MICRO_REGION_NOISE`] mask picks (hummocky moraine and pasture there, gently
//!   undulating meadows with half of it elsewhere), faded out at the water's edge and kept at
//!   half its height on the low ground of a shore, so that shores keep their beaches but their
//!   slopes do not rise in parallel terraces. Without it the field had almost no height below 32 m of wavelength,
//!   and gentle slopes broke into long, evenly spaced, concentric one-metre terraces that read
//!   as a contour map from afar; with it the steps break into short, irregular pieces between
//!   bumps and dips;
//! - the **relief of the mountains** ([`MOUNTAIN_DETAIL`], [`MOUNTAIN_ROUGH`]): where the ridges
//!   rise (`s` grows from 0 at [`MOUNTAIN_RAMP`]`.0` m of ridge to 1 at `.1` m), spurs and
//!   gullies of a ridged noise of 128 and 64 m (±[`MOUNTAIN_DETAIL_AMPLITUDE`] m) and crags of
//!   16 m (±[`MOUNTAIN_ROUGH_AMPLITUDE`] m). Without it a mountain was a smooth cone
//!   whose flanks quantised into a perfectly regular staircase of one-metre steps; with it the
//!   flanks break into ribs, gullies, ledges and short cliffs, and the crests into a jagged
//!   line;
//! - `shelf`: the **shelf of the shores** ([`SHORE_SHELF`]), a smooth, monotonic map that pulls
//!   heights within about a metre of the water towards a quarter of a metre above it, so that
//!   the last metres of land before the water lie level with it instead of alternating between
//!   level and one block up (a crenellation of one-block humps along every shore);
//!
//! each channel band-limited per level ([`crate::field`]). The height therefore lies in
//! `[base - A - M - D - G, base + A + R + M + D + G]` on every level.
//!
//! # Settled columns
//! The cells of a column follow its **settled** height ([`Terrain::settle`]): two passes of a
//! 3 × 3 median filter over the columns of the level. Where a smooth field hovers around a
//! cell boundary, quantising it to whole cells leaves single pits, humps, notches and tiny
//! plateaus of one or two cells, which from afar read as dark fins and dotted contour lines;
//! the median removes them and keeps slopes, terraces and cliffs. The settled height of a
//! column is one of the heights within two columns of it, so every bound of the field holds.
//!
//! # Surfaces
//! What covers a column depends on its height, its **slope** (the gradient of the level's
//! height field from the neighbouring columns of the same level) and a few band-limited noise
//! fields, so that the land is not banded by height alone ([`Terrain::surface`]):
//!
//! - lake floors (the columns under water) are sand, with gravel in the deep, on steep floors
//!   and on stony stretches of shore, and clay on muddy ones;
//! - beaches are a strip 3 to 20 m wide along the water (the width wanders along the shore
//!   every 90 m or so, and its inner edge frays on the scale of 16 m): low ground within that
//!   distance of the water and below the rise of the coarse field across the strip; about a
//!   quarter of the shores have no beach, and where the shore is so flat that such a strip
//!   would rise less than [`BEACH_MIN_RISE`], the meadow reaches the water behind a fringe of
//!   mud (on muddy stretches) or gravel one to six metres wide;
//! - snow lies above a snow line that wanders by ±25 m, climbs on steep slopes and on crests
//!   and reaches down the gullies in tongues ([`Terrain::convexity`]), and not at all on the
//!   steepest slopes and on the ribs of rock between the gullies; its lower edge is a band of
//!   patches [`SNOW_FRINGE`] m deep, which fills the hollows first, and windows of rock and
//!   scree open in it on steep ground and here and there on flat ground, so that a snowfield
//!   is not one flawless sheet that ends in a hard line. These rules read the column's
//!   unsettled height, which varies smoothly from column to column (the settled height jumps
//!   between its neighbours' heights, which left dashed rows of single snow cells along steps);
//! - slopes steeper than about 45° (less on high ground, where soil is thin) are bare rock,
//!   stone or, by region, slate or limestone, laid down in tilted strata that bend
//!   ([`Terrain::rock_at`]), so that the border of two kinds of rock is a band of layers, not
//!   one straight line down a mountain face; a fringe of scree (gravel) lies around them; a band
//!   of scree and rock patches lies below the snow line, its depth wandering from 4 to 22 m,
//!   deeper down the gullies and shallower on the spurs, but never lower than
//!   [`ALPINE_FLOOR`] m below the mean snow line and with bare rock only on slopes, so that it
//!   does not lay flat carpets of rock on the meadows of the hills;
//! - in the driest regions ([`Terrain::dryness`]) a few long dunes of sand with a rim of
//!   gravel lie in the heath, stretched along the wind.

use cp_core::coords::VOXEL_LIMIT;
use cp_core::det;
use cp_core::hash::hash_combine;
use cp_core::math::{DVec2, smoothstep};
use cp_core::noise::Fbm;

use crate::config_hash::ConfigHasher;
use crate::error::WorldgenError;
use crate::field::{BandLimitedNoise, GAIN, LACUNARITY, MAX_OCTAVES, NoiseShape, amplitude_sum};
use crate::palette::TerrainPalette;
use crate::region::{cell_size, centre, first_centre_above, last_centre_below};
use crate::strata::Column;

/// Parameters of [`crate::HillsSource`]. All lengths in metres, heights along `+Y`.
///
/// The defaults give gently rolling grassland around `y = 8` with lakes and coasts at the sea
/// level 0, beaches, a few ridge ranges up to about 80 m with snow caps and bare rock, and
/// mixed forests.
#[derive(Clone, Debug, PartialEq)]
pub struct HillsConfig {
    /// Mean ground height.
    pub base_height: f64,
    /// The rolling hills stay within `base_height ± hill_amplitude` (>= 0).
    pub hill_amplitude: f64,
    /// Wavelength of the largest hills (> 0).
    pub hill_wavelength: f64,
    /// Octaves of the hills at level 0, each of half the wavelength and amplitude of the one
    /// before (<= 32).
    pub hill_octaves: u32,
    /// Height the ridges add on top of the hills at their crests (>= 0; 0 disables ridges).
    pub ridge_height: f64,
    /// Wavelength of the largest ridge features (> 0).
    pub ridge_wavelength: f64,
    /// Octaves of the ridges at level 0 (<= 32).
    pub ridge_octaves: u32,
    /// Wavelength of the noise that decides which regions carry ridges (> 0).
    pub ridge_region_wavelength: f64,
    /// Sea level (voxel y): open cells whose centre lies below it hold water.
    pub sea_level: i32,
    /// How wide the beaches are: 2.5 gives strips that wander between about 3 and 20 m along
    /// the shore; every metre more (or less) moves the wander a tenth of its range wider
    /// (narrower). (>= 0)
    pub beach_height: f64,
    /// Sea floors more than this below the sea level are gravel (>= 0).
    pub deep_water_depth: f64,
    /// Mean height of the snow line (m); it wanders by ±25 m, climbs on steep slopes and on
    /// crests and reaches down the gullies.
    pub snow_line: f64,
    /// Share of the tree grid cells in the densest forests that hold a tree, in `[0, 1]`; 0
    /// disables trees, bushes and boulders.
    pub tree_density: f64,
}

impl Default for HillsConfig {
    fn default() -> Self {
        Self {
            base_height: 8.0,
            hill_amplitude: 24.0,
            hill_wavelength: 512.0,
            hill_octaves: 7,
            ridge_height: 56.0,
            ridge_wavelength: 1024.0,
            ridge_octaves: 6,
            ridge_region_wavelength: 2048.0,
            sea_level: 0,
            beach_height: 2.5,
            deep_water_depth: 8.0,
            snow_line: 52.0,
            tree_density: 0.9,
        }
    }
}

/// Heights beyond this magnitude (m) are rejected: they would leave the voxel limits long
/// before, and keeping sums small keeps every bound comfortably exact.
const MAX_HEIGHT_MAGNITUDE: f64 = 1.0e6;

impl HillsConfig {
    /// Checks every documented range.
    pub(crate) fn validate(&self) -> Result<(), WorldgenError> {
        let invalid = |message: String| Err(WorldgenError::InvalidConfig(message));
        let values = [
            ("base_height", self.base_height),
            ("hill_amplitude", self.hill_amplitude),
            ("hill_wavelength", self.hill_wavelength),
            ("ridge_height", self.ridge_height),
            ("ridge_wavelength", self.ridge_wavelength),
            ("ridge_region_wavelength", self.ridge_region_wavelength),
            ("beach_height", self.beach_height),
            ("deep_water_depth", self.deep_water_depth),
            ("snow_line", self.snow_line),
            ("tree_density", self.tree_density),
        ];
        for (name, value) in values {
            if !value.is_finite() {
                return invalid(format!("{name} must be finite, got {value}"));
            }
        }
        for (name, value) in [
            ("hill_amplitude", self.hill_amplitude),
            ("ridge_height", self.ridge_height),
            ("beach_height", self.beach_height),
            ("deep_water_depth", self.deep_water_depth),
        ] {
            if value < 0.0 {
                return invalid(format!("{name} must not be negative, got {value}"));
            }
        }
        for (name, value) in [
            ("hill_wavelength", self.hill_wavelength),
            ("ridge_wavelength", self.ridge_wavelength),
            ("ridge_region_wavelength", self.ridge_region_wavelength),
        ] {
            if value <= 0.0 {
                return invalid(format!("{name} must be positive, got {value}"));
            }
        }
        for (name, value) in [
            ("hill_octaves", self.hill_octaves),
            ("ridge_octaves", self.ridge_octaves),
        ] {
            if value > MAX_OCTAVES {
                return invalid(format!("{name} must be at most {MAX_OCTAVES}, got {value}"));
            }
        }
        if !(0.0..=1.0).contains(&self.tree_density) {
            return invalid(format!(
                "tree_density must lie in [0, 1], got {}",
                self.tree_density
            ));
        }
        let extent = self.base_height.abs() + self.hill_amplitude + self.ridge_height;
        if extent > MAX_HEIGHT_MAGNITUDE
            || self.snow_line.abs() > MAX_HEIGHT_MAGNITUDE
            || self.beach_height > MAX_HEIGHT_MAGNITUDE
            || self.deep_water_depth > MAX_HEIGHT_MAGNITUDE
        {
            return invalid(format!(
                "heights must stay within ±{MAX_HEIGHT_MAGNITUDE} m"
            ));
        }
        if self.sea_level.unsigned_abs() >= VOXEL_LIMIT.unsigned_abs() {
            return invalid(format!(
                "sea_level must lie inside the voxel limits, got {}",
                self.sea_level
            ));
        }
        Ok(())
    }

    /// Feeds every parameter, in declaration order, into an identity hash.
    pub(crate) fn hash_into(&self, hasher: &mut ConfigHasher) {
        hasher
            .f64(self.base_height)
            .f64(self.hill_amplitude)
            .f64(self.hill_wavelength)
            .u32(self.hill_octaves)
            .f64(self.ridge_height)
            .f64(self.ridge_wavelength)
            .u32(self.ridge_octaves)
            .f64(self.ridge_region_wavelength)
            .i32(self.sea_level)
            .f64(self.beach_height)
            .f64(self.deep_water_depth)
            .f64(self.snow_line)
            .f64(self.tree_density);
    }
}

/// Region noise below this carries no ridges at all.
const RIDGE_MASK_LOW: f64 = 0.05;
/// Region noise above this carries ridges at full height.
const RIDGE_MASK_HIGH: f64 = 0.35;
/// Octaves of the ridge region noise.
const RIDGE_REGION_OCTAVES: u32 = 2;

// Salts that give each noise channel its own seed.
const SALT_HILLS: u64 = 0x4849_4C4C_5300_0001;
const SALT_RIDGES: u64 = 0x5249_4447_4500_0002;
const SALT_REGIONS: u64 = 0x5245_4749_4F4E_0003;
const SALT_SNOW: u64 = 0x534E_4F57_0000_0006;
const SALT_BEACH: u64 = 0x4245_4143_4800_0007;
const SALT_SHORE: u64 = 0x5348_4F52_4500_0008;
const SALT_PATCHES: u64 = 0x5041_5443_4800_0009;
const SALT_ROCK: u64 = 0x524F_434B_0000_000A;
const SALT_DRY: u64 = 0x4452_5900_0000_000B;
const SALT_DRY_WARP_X: u64 = 0x4452_5958_0000_000C;
const SALT_DRY_WARP_Z: u64 = 0x4452_595A_0000_000D;
const SALT_FINE: u64 = 0x4649_4E45_0000_000E;
const SALT_RIDGE_WARP: u64 = 0x5257_4152_5000_000F;
const SALT_DUNES: u64 = 0x4455_4E45_0000_0010;
const SALT_MICRO: u64 = 0x4D49_4352_4F00_0011;
const SALT_MICRO_REGIONS: u64 = 0x4D52_4547_0000_0012;
const SALT_HILL_WARP: u64 = 0x4857_4152_5000_0013;
const SALT_FINE_WARP_X: u64 = 0x4657_4152_5800_0014;
const SALT_FINE_WARP_Z: u64 = 0x4657_4152_5A00_0015;
const SALT_ALPINE: u64 = 0x414C_5049_4E00_0016;
const SALT_FRAY: u64 = 0x4652_4159_0000_0017;
const SALT_DETAIL: u64 = 0x4445_5441_494C_0018;
const SALT_ROUGH: u64 = 0x524F_5547_4800_0019;
const SALT_SNOW_PATCHES: u64 = 0x534E_5041_5400_001A;
const SALT_SNOW_WINDOWS: u64 = 0x534E_5749_4E00_001B;
const SALT_STRATA: u64 = 0x5354_5241_5441_001C;
const SALT_STRATA_FOLD: u64 = 0x464F_4C44_0000_001D;
const SALT_STRATA_KNOTS: u64 = 0x4B4E_4F54_0000_001E;

/// The relief of the mountains: spurs and gullies, a ridged noise of this wavelength (m) and
/// octaves (128 and 64 m: kept up to level 5 and 4, whose cells are a quarter of them) ...
const MOUNTAIN_DETAIL: (f64, u32) = (128.0, 2);
/// ... and of this amplitude (m) ...
const MOUNTAIN_DETAIL_AMPLITUDE: f64 = 12.0;
/// ... and crags, a ridged noise of 16 m (levels 0–2) of this amplitude (m): an octave of 8 m
/// made crests so sharp that their slope bared single cells in the snow, in dotted rows ...
const MOUNTAIN_ROUGH: (f64, u32) = (16.0, 1);
const MOUNTAIN_ROUGH_AMPLITUDE: f64 = 1.5;
/// ... both in full where the ridges rise at least `.1` m above the hills, none below `.0` m:
/// the lowlands, the foothills and the feet of the mountains keep their smooth hills. The
/// crags grow with the square of that strength: only the high mountains are craggy.
const MOUNTAIN_RAMP: (f64, f64) = (28.0, 68.0);
/// The shelf of the shores: heights from `.0` to `.1` m relative to the sea level are pulled
/// towards the middle of the two (a quarter of a metre above the water, where the top cell of
/// a column lies level with the water on every level) by a smooth, monotonic map with the
/// slope 1 at both ends and 0 in the middle. About twice as much land as before lies level
/// with the water along a shore.
const SHORE_SHELF: (f64, f64) = (-1.25, 1.75);
/// The lower edge of the snow: a band this deep (m) below the snow line holds patches of snow,
/// more of them higher up and in the hollows ...
const SNOW_FRINGE: f64 = 10.0;
/// ... by a noise of this wavelength (m) and octaves (kept up to level 3): patches of tens of
/// metres rather than single white spots in a meadow.
const SNOW_PATCH_NOISE: (f64, u32) = (36.0, 2);
/// Windows of rock and scree in the snow: wavelength (m) and octaves of their noise (kept up
/// to level 3), the stretched noise from which the snow opens, and how much a steep slope
/// (0.35 to 0.8) adds to the noise. About a fifth of a flat snowfield and most of its steep
/// slopes are bare.
const SNOW_WINDOW_NOISE: (f64, u32) = (40.0, 2);
const SNOW_WINDOW_FROM: f64 = 0.45;
const SNOW_WINDOW_SLOPE: f64 = 1.0;
/// The band of scree and rock patches below the snow line reaches no lower than this many
/// metres below the mean snow line ...
const ALPINE_FLOOR: f64 = 24.0;
/// ... and lays bare rock only on slopes steeper than this (scree on flatter ground).
const ALPINE_ROCK_SLOPE: f64 = 0.25;
/// Strata of rock ([`Terrain::rock_at`]): bands this thick (m) on average ...
const STRATA_PERIOD: f64 = 6.0;
/// ... thicker and thinner by a monotonic warp of the bedding through knots one period apart,
/// each moved by up to this many metres (bands of about 4 to 15 m) ...
const STRATA_WARP: f64 = 1.2;
/// ... that dip by this much (rise over run, about 3.5°) along this horizontal direction ...
const STRATA_DIP: f64 = 0.06;
const STRATA_DIRECTION: (f64, f64) = (0.8, 0.6);
/// ... and are folded by a noise of this wavelength (m) and octaves and amplitude (m), so that
/// the dip changes from massif to massif between level and about 20° (one dip for all of them
/// read as a layer cake, beauty review E2, round 6) ...
const STRATA_FOLD: (f64, u32) = (480.0, 2);
const STRATA_FOLD_AMPLITUDE: f64 = 30.0;
/// ... and bend by up to this many metres with the patch noise; each band shifts the kind of
/// rock by up to this much (the kinds lie 0.7 apart: a shift of 0.55 laid bands of every kind
/// across every face), on levels 0 and 1, half as much on level 2 and not at all above, whose
/// cells could not show the bands.
const STRATA_BEND: f64 = 3.0;
const STRATA_WEIGHT: f64 = 0.35;

/// The micro relief: wavelength (m) and octaves of its billow noise (64 and 32 m, both of them
/// up to level 3, none from level 5 on; shorter octaves broke slopes into so many short steps
/// that their ends stood on the meadows like fins) ...
const MICRO_NOISE: (f64, u32) = (64.0, 2);
/// ... its amplitude (m) ...
pub(crate) const MICRO_AMPLITUDE: f64 = 2.2;
/// ... the noise of the regions that carry it in full, wavelength (m) and octaves, the range of
/// that noise (stretched to about `[-1, 1]`) over which it grows to its full height from the
/// share it keeps elsewhere: about half the land is hummocky, the rest gently undulating (even
/// there the one-metre steps of a slope must not run on as long, even rings) ...
const MICRO_REGION_NOISE: (f64, u32) = (700.0, 1);
const MICRO_REGION_RAMP: (f64, f64) = (-0.2, 0.4);
const MICRO_FLOOR: f64 = 0.55;
/// ... and how it fades in above the sea level: half of it over the first metres above the
/// water (the meadows of a shore keep hummocks, so that its slope does not rise in even,
/// parallel terraces), the other half over the heights (m) of the second ramp.
const MICRO_SHORE_RAMP: (f64, f64) = (0.4, 1.6);
const MICRO_LAND_RAMP: (f64, f64) = (1.6, 6.0);
/// Domain warp of the hills: wavelength (m), octaves and how far (m) it moves a sample.
const HILL_WARP: (f64, u32, f64) = (220.0, 1, 50.0);
/// The fine warp of the hills: wavelength (m) and how far (m) it moves a sample at most. It
/// bends the contour lines of a smooth slope on the scale of 10 to 30 m, so that the one-metre
/// steps of a hillside meander and break instead of running as ruled lines for a hundred
/// metres. Band-limited like an octave (levels 0–3 keep it, coarser levels do not see it), and
/// on ground of slope `s` it moves the height by at most `s` times its reach.
const FINE_WARP: (f64, f64) = (40.0, 9.0);

/// Octaves of the hills shorter than this wavelength (m) are the fine channel ...
pub(crate) const FINE_BELOW: f64 = 32.0;
/// ... which keeps this share of its natural amplitude (it adds a little roughness to slopes
/// without breaking flat ground into single cells).
pub(crate) const FINE_WEIGHT: f64 = 0.3;
/// Domain warp of the ridges: wavelength (m), octaves and how far (m) it moves a sample.
const RIDGE_WARP: (f64, u32, f64) = (900.0, 3, 380.0);
/// A beach is a strip this many metres wide along the water, at least and at most (the width
/// wanders along the shore with the beach noise): a narrow rim on most shores, a wide strand on
/// a few, so that the lakes are not all framed by the same band of sand.
const BEACH_WIDTH: (f64, f64) = (3.0, 14.0);
/// The top of a beach lies at most this high above the water (m).
const BEACH_MAX_RISE: f64 = 3.0;
/// Shores flatter than this many metres of rise across the beach width get no sand.
pub(crate) const BEACH_MIN_RISE: f64 = 0.4;
/// The water a beach lies along is looked for this many metres beyond the beach's width.
const NEAR_WATER_MARGIN: f64 = 5.0;
/// The flattest slope a beach is measured with (rise over run).
const BEACH_MIN_SLOPE: f64 = 0.015;
/// Dunes in the driest heath: wavelength (m) and octaves of their noise, the stretch along the
/// wind (the noise is sampled this much faster across it), and where they and their rim of
/// gravel begin (stretched noise), how dry the land must be and how flat.
const DUNE_NOISE: (f64, u32) = (80.0, 2);
const DUNE_STRETCH: f64 = 2.8;
const DUNE_FROM: f64 = 0.9;
const DUNE_RIM_FROM: f64 = 0.82;
const DUNE_DRYNESS: f64 = 0.6;
const DUNE_MAX_SLOPE: f64 = 0.15;

/// Wavelength (m) and octaves of the noise that moves the snow line.
const SNOW_NOISE: (f64, u32) = (220.0, 2);
/// The snow line wanders by this much (m) either way.
const SNOW_JITTER: f64 = 25.0;
/// Slope (rise over run) from which snow needs more height to stay, and how much more per unit
/// of slope (m).
const SNOW_SLOPE: (f64, f64) = (0.7, 12.0);
/// No snow stays on slopes steeper than this (the slope of [`SNOW_SLOPE_LEVEL`]) ...
const SNOW_MAX_SLOPE: f64 = 0.8;
/// ... nor on a column whose own slope is steeper than this (a cliff), whatever its
/// surroundings.
const SNOW_CLIFF_SLOPE: f64 = 2.0;
/// The relief of the mountains measures how convex a place is ([`Terrain::convexity`]): the
/// ridges of the level against the ridges of this level, which keeps only the features of 256 m
/// and more. Positive on crests and ribs, negative in gullies and hollows.
const CONVEX_LEVEL: u8 = 6;
/// The snow line climbs by this many metres per metre of convexity (and sinks in hollows), up
/// to [`CONVEX_MAX`] metres of convexity: wind strips the crests and the snow gathers in the
/// gullies, where it reaches down in tongues.
const CONVEX_GAIN: f64 = 1.4;
const CONVEX_MAX: f64 = 18.0;
/// Ribs of rock run through the snow where the relief is more convex than this (m): the crests
/// and spurs of the finer octaves of the ridges, between which the snow lies in gullies. The
/// patch noise moves the threshold by up to [`RIB_PATCH`] m either way, so that bare ribs come
/// in blobs instead of the thin lines a crest draws where it just reaches the threshold.
const RIB_FROM: f64 = 2.5;
const RIB_PATCH: f64 = 1.5;
/// Snow and rock in the snow band are decided by the slope of the field of this level (its
/// columns 8 m apart), which does not see the crags: the slope of the crags' sharp crests made
/// rows of single rock cells across snowfields and single snow cells on bare crests (beauty
/// review E2, round 6). Coarser levels use their own slope.
const SNOW_SLOPE_LEVEL: u8 = 3;
/// The band of scree and rock patches below the snow line: wavelength (m) and octaves of the
/// noise that sets its depth, the depths (m) it wanders between, how much deeper it reaches
/// down the gullies and how much higher the grass climbs on the spurs (m, at full convexity).
const ALPINE_NOISE: (f64, u32) = (128.0, 2);
const ALPINE_DEPTH: (f64, f64) = (4.0, 22.0);
const SCREE_TONGUE: f64 = 13.0;
const GRASS_TONGUE: f64 = 8.0;
/// Wavelength (m) and octaves of the noise that moves the width of the beaches.
const BEACH_NOISE: (f64, u32) = (90.0, 2);
/// Below this (stretched) beach noise a shore has no beach at all (about a quarter of them).
const NO_BEACH: f64 = -0.45;
/// Wavelength (m) and octaves of the noise that frays the inner edge of a beach, and how far
/// (m) it moves that edge either way.
const FRAY_NOISE: (f64, u32) = (16.0, 2);
const FRAY_REACH: f64 = 3.0;
/// The fringe of a flat shore without a beach: the columns level with the water whose
/// unsettled height lies less than `.0` to `.1` m above it (wandering along the shore with the
/// beach noise: a fringe one to six metres wide on the usual slopes of a shore) and that have
/// water within [`FRINGE_REACH`] m are mud or gravel, by the stretch of shore.
const FRINGE_HEIGHT: (f64, f64) = (0.05, 0.75);
const FRINGE_REACH: f64 = 6.0;
/// Wavelength (m) and octaves of the noise that makes stretches of shore stony or muddy.
const SHORE_NOISE: (f64, u32) = (384.0, 2);
/// Wavelength (m) and octaves of the patches: ragged edges, sand on dry meadows, scree.
const PATCH_NOISE: (f64, u32) = (32.0, 2);
/// Wavelength (m) and octaves of the noise that picks the kind of rock.
const ROCK_NOISE: (f64, u32) = (700.0, 1);
/// Wavelength (m) of the regions (the dryness field), and the size (m) and wavelength of its
/// warp, which keeps the regions from looking like a blurred grid.
const DRY_NOISE: (f64, u32) = (2600.0, 2);
const DRY_WARP: (f64, f64) = (1000.0, 400.0);
/// Rock shows on slopes steeper than this at low ground ...
const ROCK_SLOPE_LOW: f64 = 1.05;
/// ... and on slopes steeper than this from 60 m up, where the soil is thin.
const ROCK_SLOPE_HIGH: f64 = 0.7;
/// Scree lies on slopes this much less steep than rock, above this height (m).
const SCREE_MARGIN: (f64, f64) = (0.3, 12.0);
/// Beaches steeper than this are gravel.
const STEEP_SHORE: f64 = 0.45;
/// Stretches of shore whose (stretched) shore noise lies above this are stony ...
const STONY_SHORE: f64 = 0.6;
/// ... and below minus this muddy.
const MUDDY_SHORE: f64 = 0.75;

// Cumulative layer depths below the surface (m).
const GRASS_DEPTH: f64 = 1.0;
const DIRT_DEPTH: f64 = 4.0;
const SAND_DEPTH: f64 = 4.0;
const GRAVEL_DEPTH: f64 = 2.0;
const SNOW_DEPTH: f64 = 1.0;
const CLAY_DEPTH: f64 = 3.0;
const ROCK_DEPTH: f64 = 4.0;
/// The deepest of the layer depths above: no layer of any surface kind reaches further below
/// the surface (checked by a test).
const MAX_LAYER_DEPTH: f64 = 4.0;

/// What covers a column, decided by its height, slope and the noise fields of
/// [`Terrain::surface`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Surface {
    /// 1 m grass over 3 m dirt over stone.
    Grass,
    /// 4 m sand over stone: beaches, shallow lake floors and sandy patches.
    Sand,
    /// 2 m gravel over stone: deep floors, stony shores, scree.
    Gravel,
    /// 1 m snow over stone.
    Snow,
    /// 3 m clay over stone: muddy shores and floors.
    Clay,
    /// Bare stone.
    Stone,
    /// 4 m slate over stone: bare rock of the slate regions.
    Slate,
    /// 4 m limestone over stone: bare rock of the limestone regions.
    Limestone,
    /// Water in the top cell over 4 m sand: ground that the point rule puts level with the
    /// water's surface although it lies below the sea level (the shallows along a shore, on
    /// coarse levels a band of the lake), so that it shows as water, as on finer levels.
    Shallow,
}

impl Surface {
    /// Every surface kind.
    #[cfg(test)]
    pub(crate) const ALL: [Self; 9] = [
        Self::Grass,
        Self::Sand,
        Self::Gravel,
        Self::Snow,
        Self::Clay,
        Self::Stone,
        Self::Slate,
        Self::Limestone,
        Self::Shallow,
    ];
}

/// The height field and the column rules of one hills landscape.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Terrain {
    base: f64,
    hill_amplitude: f64,
    ridge_height: f64,
    /// The octaves of the hills from the hill wavelength down to [`FINE_BELOW`] m, and their
    /// share of the whole sum's amplitude.
    hills: BandLimitedNoise,
    hills_weight: f64,
    /// The octaves below [`FINE_BELOW`] m, and their share times [`FINE_WEIGHT`].
    fine: BandLimitedNoise,
    fine_weight: f64,
    hill_warp_seed: u64,
    /// The two channels of the fine warp of the hills ([`FINE_WARP`]).
    fine_warp: [BandLimitedNoise; 2],
    /// The micro relief and the regions that carry it.
    micro: BandLimitedNoise,
    micro_regions: BandLimitedNoise,
    ridges: BandLimitedNoise,
    ridge_warp_seed: u64,
    regions: BandLimitedNoise,
    /// The relief of the mountains: spurs and gullies, and crags.
    detail: BandLimitedNoise,
    rough: BandLimitedNoise,
    dunes: BandLimitedNoise,
    snow_noise: BandLimitedNoise,
    snow_patches: BandLimitedNoise,
    snow_windows: BandLimitedNoise,
    strata_seed: u64,
    strata_knots: u64,
    strata_fold: BandLimitedNoise,
    alpine_noise: BandLimitedNoise,
    beach_noise: BandLimitedNoise,
    fray_noise: BandLimitedNoise,
    shore_noise: BandLimitedNoise,
    patches: BandLimitedNoise,
    rock_noise: BandLimitedNoise,
    dry_noise: BandLimitedNoise,
    dry_warp: [BandLimitedNoise; 2],
    sea_level: f64,
    gravel_below: f64,
    /// Added to the beach noise: the configured beach height's offset from the default.
    beach_shift: f64,
    snow_from: f64,
    /// Added to the analytic height bounds to cover the rounding of the sum.
    bound_margin: f64,
}

impl Terrain {
    /// The terrain of `config` (already validated) for the world seed `seed`.
    pub(crate) fn new(seed: u64, config: &HillsConfig) -> Self {
        let sea_level = f64::from(config.sea_level);
        let channel = |salt: u64, (wavelength, octaves): (f64, u32)| {
            BandLimitedNoise::new(
                hash_combine(seed, salt),
                wavelength,
                octaves,
                NoiseShape::Plain,
            )
        };
        // The octaves of the hills down to FINE_BELOW m, and the finer ones.
        let mut coarse = 0;
        let mut wavelength = config.hill_wavelength;
        while coarse < config.hill_octaves && wavelength >= FINE_BELOW {
            coarse += 1;
            wavelength *= 1.0 / LACUNARITY;
        }
        let fine = config.hill_octaves - coarse;
        let total = amplitude_sum(config.hill_octaves);
        let shares = if total > 0.0 {
            let mut lead = 1.0;
            for _ in 0..coarse {
                lead *= GAIN;
            }
            (
                amplitude_sum(coarse) / total,
                FINE_WEIGHT * lead * amplitude_sum(fine) / total,
            )
        } else {
            (0.0, 0.0)
        };
        Self {
            base: config.base_height,
            hill_amplitude: config.hill_amplitude,
            ridge_height: config.ridge_height,
            hills: channel(SALT_HILLS, (config.hill_wavelength, coarse)),
            hills_weight: shares.0,
            fine: channel(SALT_FINE, (wavelength, fine)),
            fine_weight: shares.1,
            hill_warp_seed: hash_combine(seed, SALT_HILL_WARP),
            fine_warp: [
                channel(SALT_FINE_WARP_X, (FINE_WARP.0, 1)),
                channel(SALT_FINE_WARP_Z, (FINE_WARP.0, 1)),
            ],
            micro: BandLimitedNoise::new(
                hash_combine(seed, SALT_MICRO),
                MICRO_NOISE.0,
                MICRO_NOISE.1,
                NoiseShape::Billow,
            ),
            micro_regions: channel(SALT_MICRO_REGIONS, MICRO_REGION_NOISE),
            ridges: BandLimitedNoise::new(
                hash_combine(seed, SALT_RIDGES),
                config.ridge_wavelength,
                config.ridge_octaves,
                NoiseShape::Ridged,
            ),
            ridge_warp_seed: hash_combine(seed, SALT_RIDGE_WARP),
            regions: channel(
                SALT_REGIONS,
                (config.ridge_region_wavelength, RIDGE_REGION_OCTAVES),
            ),
            detail: BandLimitedNoise::new(
                hash_combine(seed, SALT_DETAIL),
                MOUNTAIN_DETAIL.0,
                MOUNTAIN_DETAIL.1,
                NoiseShape::Ridged,
            ),
            rough: BandLimitedNoise::new(
                hash_combine(seed, SALT_ROUGH),
                MOUNTAIN_ROUGH.0,
                MOUNTAIN_ROUGH.1,
                NoiseShape::Ridged,
            ),
            dunes: channel(SALT_DUNES, DUNE_NOISE),
            snow_noise: channel(SALT_SNOW, SNOW_NOISE),
            snow_patches: channel(SALT_SNOW_PATCHES, SNOW_PATCH_NOISE),
            snow_windows: channel(SALT_SNOW_WINDOWS, SNOW_WINDOW_NOISE),
            strata_seed: hash_combine(seed, SALT_STRATA),
            strata_knots: hash_combine(seed, SALT_STRATA_KNOTS),
            strata_fold: channel(SALT_STRATA_FOLD, STRATA_FOLD),
            alpine_noise: channel(SALT_ALPINE, ALPINE_NOISE),
            beach_noise: channel(SALT_BEACH, BEACH_NOISE),
            fray_noise: channel(SALT_FRAY, FRAY_NOISE),
            shore_noise: channel(SALT_SHORE, SHORE_NOISE),
            patches: channel(SALT_PATCHES, PATCH_NOISE),
            rock_noise: channel(SALT_ROCK, ROCK_NOISE),
            dry_noise: channel(SALT_DRY, DRY_NOISE),
            dry_warp: [
                channel(SALT_DRY_WARP_X, (DRY_WARP.0, 1)),
                channel(SALT_DRY_WARP_Z, (DRY_WARP.0, 1)),
            ],
            sea_level,
            gravel_below: sea_level - config.deep_water_depth,
            beach_shift: 0.1 * (config.beach_height - HillsConfig::default().beach_height),
            snow_from: config.snow_line,
            bound_margin: 1.0e-9
                * (1.0
                    + config.base_height.abs()
                    + config.hill_amplitude
                    + config.ridge_height
                    + MICRO_AMPLITUDE
                    + MOUNTAIN_DETAIL_AMPLITUDE
                    + MOUNTAIN_ROUGH_AMPLITUDE
                    + f64::from(config.sea_level).abs()),
        }
    }

    /// Surface height (m) at `(x, z)` m as level `level` sees it (band-limited), before the
    /// columns are settled ([`Terrain::settle`]).
    #[inline]
    pub(crate) fn height(&self, level: u8, x: f64, z: f64) -> f64 {
        let smooth = self.hill_height(level, x, z) + self.mountain_rise(level, x, z);
        self.shore_shelf(smooth + self.micro_relief(level, x, z, smooth))
    }

    /// The shelf of the shores ([`SHORE_SHELF`]): `height` pulled towards a quarter of a metre
    /// above the water when it lies near the water, unchanged elsewhere. Monotonic, continuous
    /// with a continuous slope, and every result lies between `height` and the middle of the
    /// shelf.
    #[inline]
    fn shore_shelf(&self, height: f64) -> f64 {
        let (low, high) = (
            self.sea_level + SHORE_SHELF.0,
            self.sea_level + SHORE_SHELF.1,
        );
        if height <= low || height >= high {
            return height;
        }
        let span = high - low;
        let t = (height - low) / span;
        // t + sin(2πt) / 4π - sin(4πt) / 8π: slope 1 at both ends, 0 in the middle.
        let turn = core::f64::consts::TAU * t;
        let shelf = t + det::sin(turn) * (0.5 / core::f64::consts::TAU)
            - det::sin(2.0 * turn) * (0.25 / core::f64::consts::TAU);
        low + span * shelf
    }

    /// What the ridges and the relief of the mountains add at `(x, z)` (m); zero outside the
    /// ridge regions.
    #[inline]
    fn mountain_rise(&self, level: u8, x: f64, z: f64) -> f64 {
        self.ridge_frame(level, x, z).map_or(0.0, |(mask, bent)| {
            let rise = self.ridge_of(level, mask, bent);
            rise + self.mountain_relief(level, x, z, rise, true)
        })
    }

    /// The relief of the mountains at `(x, z)` (m) on ground that the ridges raise by `rise` m:
    /// spurs and gullies, and with `crags` the crags as well; zero where the ridges rise less
    /// than [`MOUNTAIN_RAMP`]`.0` m and on the levels that see none of its octaves.
    #[inline]
    fn mountain_relief(&self, level: u8, x: f64, z: f64, rise: f64, crags: bool) -> f64 {
        let strength = smoothstep(MOUNTAIN_RAMP.0, MOUNTAIN_RAMP.1, rise);
        if strength <= 0.0 {
            return 0.0;
        }
        let mut relief = 0.0;
        if self.detail.share(level) > 0.0 {
            relief += MOUNTAIN_DETAIL_AMPLITUDE * self.detail.sample(level, x, z);
        }
        if crags && self.rough.share(level) > 0.0 {
            relief += strength * MOUNTAIN_ROUGH_AMPLITUDE * self.rough.sample(level, x, z);
        }
        strength * relief
    }

    /// The bound of `|relief of the mountains|` on `level` (m).
    fn relief_bound(&self, level: u8) -> f64 {
        MOUNTAIN_DETAIL_AMPLITUDE * self.detail.share(level)
            + MOUNTAIN_ROUGH_AMPLITUDE * self.rough.share(level)
    }

    /// The point at which the hill channels are sampled for `(x, z)`: bent by the hill warp
    /// (a coordinate transform, the same on every level; it adds no detail of its own).
    #[inline]
    fn hill_point(&self, x: f64, z: f64) -> DVec2 {
        let (wavelength, octaves, amplitude) = HILL_WARP;
        Fbm::new(octaves, LACUNARITY, GAIN).domain_warp2(
            self.hill_warp_seed,
            DVec2::new(x, z),
            1.0 / wavelength,
            amplitude,
        )
    }

    /// [`Self::hill_point`] bent further by the fine warp as `level` sees it ([`FINE_WARP`]):
    /// band-limited like an octave of its wavelength, so the coarse levels, whose cells could
    /// not show its bends, do not see it.
    #[inline]
    fn fine_point(&self, level: u8, x: f64, z: f64) -> DVec2 {
        let p = self.hill_point(x, z);
        if self.fine_warp[0].share(level) <= 0.0 {
            return p;
        }
        p + DVec2::new(
            self.fine_warp[0].sample(level, x, z),
            self.fine_warp[1].sample(level, x, z),
        ) * FINE_WARP.1
    }

    /// The rolling hills alone (m): the base height and both hill channels.
    #[inline]
    fn hill_height(&self, level: u8, x: f64, z: f64) -> f64 {
        let p = self.fine_point(level, x, z);
        let hills = self.hills_weight * self.hills.sample(level, p.x, p.y)
            + self.fine_weight * self.fine.sample(level, p.x, p.y);
        self.base + self.hill_amplitude * hills
    }

    /// What the micro relief adds at `(x, z)` (m) on ground whose height without it is
    /// `smooth`: zero from level 4 on, outside its regions and at the water's edge, half of it
    /// on the low ground of a shore.
    #[inline]
    fn micro_relief(&self, level: u8, x: f64, z: f64, smooth: f64) -> f64 {
        let above = smooth - self.sea_level;
        let shore = 0.5 * smoothstep(MICRO_SHORE_RAMP.0, MICRO_SHORE_RAMP.1, above)
            + 0.5 * smoothstep(MICRO_LAND_RAMP.0, MICRO_LAND_RAMP.1, above);
        if shore <= 0.0 || self.micro.share(level) <= 0.0 {
            return 0.0;
        }
        let region = MICRO_FLOOR
            + (1.0 - MICRO_FLOOR)
                * smoothstep(
                    MICRO_REGION_RAMP.0,
                    MICRO_REGION_RAMP.1,
                    1.6 * self.micro_regions.sample(level, x, z),
                );
        MICRO_AMPLITUDE * region * shore * self.micro.sample(level, x, z)
    }

    /// What the ridges add at `(x, z)` (m); zero outside the ridge regions.
    #[inline]
    fn ridge_rise(&self, level: u8, x: f64, z: f64) -> f64 {
        self.ridge_frame(level, x, z)
            .map_or(0.0, |(mask, bent)| self.ridge_of(level, mask, bent))
    }

    /// The ridge region mask at `(x, z)` on `level` and the bent point at which the ridges are
    /// sampled; `None` outside the ridge regions, where the ridge noise is not even evaluated.
    #[inline]
    fn ridge_frame(&self, level: u8, x: f64, z: f64) -> Option<(f64, DVec2)> {
        if self.ridge_height <= 0.0 {
            return None;
        }
        let mask = smoothstep(
            RIDGE_MASK_LOW,
            RIDGE_MASK_HIGH,
            self.regions.sample(level, x, z),
        );
        if mask <= 0.0 {
            return None;
        }
        // The warp is a coordinate transform, the same on every level (it adds no detail of
        // its own: the ridges sampled at the bent coordinates keep their band limit).
        let (wavelength, octaves, amplitude) = RIDGE_WARP;
        let bent = Fbm::new(octaves, LACUNARITY, GAIN).domain_warp2(
            self.ridge_warp_seed,
            DVec2::new(x, z),
            1.0 / wavelength,
            amplitude,
        );
        Some((mask, bent))
    }

    /// The rise of the ridges on `level` with the region mask `mask` at the bent point `bent`.
    #[inline]
    fn ridge_of(&self, level: u8, mask: f64, bent: DVec2) -> f64 {
        let ridge = 0.5 * (self.ridges.sample(level, bent.x, bent.y) + 1.0);
        self.ridge_height * mask * (ridge * ridge)
    }

    /// How convex the mountains are at `(x, z)` as `level` sees them (m): the rise of the
    /// ridges on `level` less their rise on [`CONVEX_LEVEL`], which keeps only their features
    /// of 256 m and more, plus the spurs and gullies of the relief of the mountains. Positive
    /// on crests and spurs, negative in gullies and hollows, zero outside the ridge regions and
    /// from [`CONVEX_LEVEL`] on.
    pub(crate) fn convexity(&self, level: u8, x: f64, z: f64) -> f64 {
        if level >= CONVEX_LEVEL {
            return 0.0;
        }
        self.ridge_frame(level, x, z).map_or(0.0, |(mask, bent)| {
            let rise = self.ridge_of(level, mask, bent);
            rise - self.ridge_of(CONVEX_LEVEL, mask, bent)
                + self.mountain_relief(level, x, z, rise, false)
        })
    }

    /// The bound of `|hills|` on `level`: the kept shares of both channels.
    fn hill_share(&self, level: u8) -> f64 {
        self.hills_weight * self.hills.share(level) + self.fine_weight * self.fine.share(level)
    }

    /// The bound of `|micro relief|` on `level` (m).
    fn micro_bound(&self, level: u8) -> f64 {
        MICRO_AMPLITUDE * self.micro.share(level)
    }

    /// The bounds `(low, high)` of heights before the shelf of the shores widened by what the
    /// shelf can do: it moves a height towards the middle of the shelf, so the bounds only grow
    /// where the shelf lies outside them while it can reach heights inside them.
    fn shelf_bounds(&self, low: f64, high: f64) -> (f64, f64) {
        let middle = self.sea_level + 0.5 * (SHORE_SHELF.0 + SHORE_SHELF.1);
        let reached = high > self.sea_level + SHORE_SHELF.0 && low < self.sea_level + SHORE_SHELF.1;
        if reached {
            (det::min(low, middle), det::max(high, middle))
        } else {
            (low, high)
        }
    }

    /// The bounds `(low, high)` of the heights of level `level` before the shelf.
    fn raw_bounds(&self, level: u8) -> (f64, f64) {
        let ridge = 0.5 * (1.0 + self.ridges.share(level));
        let spread = self.hill_amplitude * self.hill_share(level)
            + self.micro_bound(level)
            + self.relief_bound(level);
        (
            self.base - spread,
            self.base + spread + self.ridge_height * ridge * ridge,
        )
    }

    /// A bound below every height of level `level` (m), settled or not.
    pub(crate) fn min_height(&self, level: u8) -> f64 {
        let (low, high) = self.raw_bounds(level);
        self.shelf_bounds(low, high).0 - self.bound_margin
    }

    /// A bound above every height of level `level` (m), settled or not.
    pub(crate) fn max_height(&self, level: u8) -> f64 {
        let (low, high) = self.raw_bounds(level);
        self.shelf_bounds(low, high).1 + self.bound_margin
    }

    /// One pass of the settling filter on a column of `level`: `window` holds the heights of
    /// the 3 × 3 columns around it (x fastest, the column itself in the middle). The column
    /// takes the median of the nine heights when that ends in another top cell than its own
    /// (a median of heights is the height of the median top cell: the top cell grows with the
    /// height), and keeps its own height otherwise. A median of 3 × 3 keeps planes, slopes and
    /// straight steps of any height, and removes everything less than two cells across: single
    /// pits and humps, notches, and plateaus of two by two cells. The result is one of the
    /// window's heights, so it never leaves their range.
    pub(crate) fn settle_once(level: u8, window: [f64; 9]) -> f64 {
        let own = window[4];
        let mut sorted = window;
        sorted.sort_by(f64::total_cmp);
        let median = sorted[4];
        if last_centre_below(level, median) == last_centre_below(level, own) {
            own
        } else {
            median
        }
    }

    /// Two passes of [`Terrain::settle_once`] over a grid of `width` × `depth` column heights
    /// (x fastest): the settled heights of the inner `(width - 4)` × `(depth - 4)` columns,
    /// x fastest. Every column's result depends only on the heights within two columns of it
    /// (the 5 × 5 square around it) and lies within their range.
    ///
    /// # Panics
    /// If the grid is smaller than 5 × 5 or `heights` does not hold `width * depth` values.
    pub(crate) fn settle(level: u8, heights: &[f64], width: usize, depth: usize) -> Vec<f64> {
        assert!(width >= 5 && depth >= 5 && heights.len() == width * depth);
        let pass = |input: &[f64], w: usize, d: usize| -> Vec<f64> {
            let mut out = Vec::with_capacity((w - 2) * (d - 2));
            for j in 1..d - 1 {
                for i in 1..w - 1 {
                    let window =
                        core::array::from_fn(|k| input[(j + k / 3 - 1) * w + i + k % 3 - 1]);
                    out.push(Self::settle_once(level, window));
                }
            }
            out
        };
        let first = pass(heights, width, depth);
        pass(&first, width - 2, depth - 2)
    }

    /// The settled height (m) of the column `(cx, cz)` of `level` (cell coordinates): the
    /// evaluation of [`Terrain::settle`] for one column, from the 25 heights within two
    /// columns of it.
    ///
    /// Where the 3 × 3 columns around it share one top cell the column keeps its own height
    /// (a first pass leaves the middle column and the four beside it as they are, and changes
    /// at most the four corners, too few to move a median of nine), so the outer ring is only
    /// evaluated near a step.
    pub(crate) fn settled_height(&self, level: u8, cx: i64, cz: i64) -> f64 {
        let inner: [f64; 9] = core::array::from_fn(|k| {
            let (dx, dz) = ((k % 3) as i64 - 1, (k / 3) as i64 - 1);
            self.height(level, centre(level, cx + dx), centre(level, cz + dz))
        });
        self.settled_with(level, cx, cz, inner)
    }

    /// [`Self::settled_height`] of a column whose 3 × 3 unsettled heights `inner` (x fastest,
    /// the column in the middle, as [`Self::height`] gives them at the column centres) are
    /// known already.
    pub(crate) fn settled_with(&self, level: u8, cx: i64, cz: i64, inner: [f64; 9]) -> f64 {
        let raw =
            |dx: i64, dz: i64| self.height(level, centre(level, cx + dx), centre(level, cz + dz));
        let top = last_centre_below(level, inner[4]);
        if inner
            .iter()
            .all(|&height| last_centre_below(level, height) == top)
        {
            return inner[4];
        }
        let grid: [f64; 25] = core::array::from_fn(|k| {
            let (dx, dz) = ((k % 5) as i64 - 2, (k / 5) as i64 - 2);
            if dx.abs() <= 1 && dz.abs() <= 1 {
                inner[((dz + 1) * 3 + dx + 1) as usize]
            } else {
                raw(dx, dz)
            }
        });
        let first: [f64; 9] = core::array::from_fn(|k| {
            let (i, j) = (k % 3 + 1, k / 3 + 1);
            Self::settle_once(
                level,
                core::array::from_fn(|w| grid[(j + w / 3 - 1) * 5 + i + w % 3 - 1]),
            )
        });
        Self::settle_once(level, first)
    }

    /// A bound above every height of every level (m).
    pub(crate) fn max_height_all_levels(&self) -> f64 {
        // Level 0 keeps every octave, and the bounds only shrink with fewer octaves.
        self.max_height(0)
    }

    /// The highest cell row of `level` that holds the base state (stone) in every column,
    /// whatever the column's height: the cell above it is ground as well, so it is not the top
    /// ground cell, and it lies at least [`MAX_LAYER_DEPTH`] below every possible surface, so no
    /// layer reaches it. Rows at or below it need no column evaluation.
    pub(crate) fn base_top(&self, level: u8) -> i64 {
        let low = self.min_height(level);
        // centre(c + 1) < low <= every height: the cell above c is ground in every column.
        let under_top_cell = last_centre_below(level, low) - 1;
        // centre(c) <= low - MAX_LAYER_DEPTH <= height - depth for every layer depth, with the
        // subtraction rounded as `Column::new` rounds it (rounding is monotonic).
        let under_layers = first_centre_above(level, low - MAX_LAYER_DEPTH) - 1;
        under_top_cell.min(under_layers)
    }

    /// Sea level (m).
    pub(crate) fn sea_level(&self) -> f64 {
        self.sea_level
    }

    /// Mean height of the snow line (m).
    pub(crate) fn snow_line(&self) -> f64 {
        self.snow_from
    }

    /// The dryness of the region around `(x, z)` m as `level` sees it, in `[-1, 1]`: positive
    /// in the dry heaths (sparse trees, mostly birch, sand in the meadows), negative in the
    /// lush lowlands (dense mixed woods, cherry by the water). Regions are about 1.3 km
    /// across, with bent borders.
    pub(crate) fn dryness(&self, level: u8, x: f64, z: f64) -> f64 {
        let amplitude = DRY_WARP.1;
        let wx = x + amplitude * self.dry_warp[0].sample(level, x, z);
        let wz = z + amplitude * self.dry_warp[1].sample(level, x, z);
        // Fbm rarely leaves ±0.6: stretch it to use the range.
        det::clamp(1.6 * self.dry_noise.sample(level, wx, wz), -1.0, 1.0)
    }

    /// The slope (rise over run) of the field of `level` at a column whose neighbours along x
    /// and z, `cell` metres away on each side, have the heights `[x-, x+, z-, z+]`.
    pub(crate) fn slope(neighbours: [f64; 4], cell: f64) -> f64 {
        let gx = (neighbours[1] - neighbours[0]) / (2.0 * cell);
        let gz = (neighbours[3] - neighbours[2]) / (2.0 * cell);
        (gx * gx + gz * gz).sqrt()
    }

    /// The slope of level `level` at the column centre `(x, z)` m, from the heights of the
    /// four neighbouring column centres of the level.
    pub(crate) fn slope_at(&self, level: u8, x: f64, z: f64) -> f64 {
        let cell = f64::from(1_u32 << level);
        Self::slope(
            [
                self.height(level, x - cell, z),
                self.height(level, x + cell, z),
                self.height(level, x, z - cell),
                self.height(level, x, z + cell),
            ],
            cell,
        )
    }

    /// The slope of the coarse field at `(x, z)` on `level`: the hills without their fine
    /// channel, and the ridges, from points `max(cell, 2 m)` to each side. Beaches are measured
    /// with it, so that their edge follows the shore instead of every ripple.
    fn shore_slope(&self, level: u8, x: f64, z: f64) -> f64 {
        let step = det::max(cell_size(level), 2.0);
        Self::slope(
            [
                self.coarse_height(level, x - step, z),
                self.coarse_height(level, x + step, z),
                self.coarse_height(level, x, z - step),
                self.coarse_height(level, x, z + step),
            ],
            step,
        )
    }

    /// The coarse field at `(x, z)` on `level` (m): the hills without their fine channel (and
    /// without the micro relief), and the ridges.
    fn coarse_height(&self, level: u8, x: f64, z: f64) -> f64 {
        let p = self.hill_point(x, z);
        self.base
            + self.hill_amplitude * self.hills_weight * self.hills.sample(level, p.x, p.y)
            + self.ridge_rise(level, x, z)
    }

    /// Whether the coarse field lies under the water somewhere within `reach` metres of
    /// `(x, z)` on `level`: at half and the full reach in eight directions. A beach is a
    /// strip along the water; low, flat land farther from it is meadow, however low it lies.
    fn near_water(&self, level: u8, x: f64, z: f64, reach: f64) -> bool {
        const DIRECTIONS: [(f64, f64); 8] = [
            (1.0, 0.0),
            (0.707, 0.707),
            (0.0, 1.0),
            (-0.707, 0.707),
            (-1.0, 0.0),
            (-0.707, -0.707),
            (0.0, -1.0),
            (0.707, -0.707),
        ];
        [0.5 * reach, reach].iter().any(|&distance| {
            DIRECTIONS.iter().any(|&(dx, dz)| {
                self.coarse_height(level, x + dx * distance, z + dz * distance) < self.sea_level
            })
        })
    }

    /// Whether the field of `level` itself (not the coarse one of [`Self::near_water`]) lies
    /// under the water within `reach` metres of `(x, z)`: at half and the full reach in eight
    /// directions. The fringe of a shore is a few metres wide, less than the coarse field's
    /// shoreline differs from the real one.
    fn water_within(&self, level: u8, x: f64, z: f64, reach: f64) -> bool {
        const DIRECTIONS: [(f64, f64); 8] = [
            (1.0, 0.0),
            (0.707, 0.707),
            (0.0, 1.0),
            (-0.707, 0.707),
            (-1.0, 0.0),
            (-0.707, -0.707),
            (0.0, -1.0),
            (0.707, -0.707),
        ];
        [0.5 * reach, reach].iter().any(|&distance| {
            DIRECTIONS.iter().any(|&(dx, dz)| {
                self.height(level, x + dx * distance, z + dz * distance) < self.sea_level
            })
        })
    }

    /// A bound above the height of every column whose surface is grass (m): grass only grows
    /// below the local snow line ([`Self::local_snow_line`]), and that line, even where it wanders
    /// and climbs on slopes and crests, stays below this (steeper ground is rock).
    pub(crate) fn grass_top(&self) -> f64 {
        det::min(
            self.snow_from
                + SNOW_JITTER
                + SNOW_SLOPE.1 * (ROCK_SLOPE_LOW - SNOW_SLOPE.0)
                + CONVEX_GAIN * CONVEX_MAX
                + 1.0,
            self.max_height(0),
        )
    }

    /// The snow noise of a column of `level` at `(x, z)`, in `[-1, 1]`: it moves the snow line
    /// by up to [`SNOW_JITTER`] either way ([`Self::local_snow_line`], [`Self::grass_top`]).
    fn snow_jitter(&self, level: u8, x: f64, z: f64) -> f64 {
        det::clamp(1.6 * self.snow_noise.sample(level, x, z), -1.0, 1.0)
    }

    /// What the convexity `convex` ([`Self::convexity`]) adds to the snow line (m): it climbs
    /// on crests and sinks in gullies, by at most [`CONVEX_GAIN`] times [`CONVEX_MAX`].
    fn convex_rise(convex: f64) -> f64 {
        CONVEX_GAIN * det::clamp(convex, -CONVEX_MAX, CONVEX_MAX)
    }

    /// The snow line (m) of a column with the snow noise `jitter` ([`Self::snow_jitter`]), the
    /// slope `slope` and the rise `rise` of its convexity ([`Self::convex_rise`]): the mean
    /// line, moved by the snow noise, higher on steep slopes, higher on crests and lower in
    /// gullies.
    fn local_snow_line(&self, jitter: f64, slope: f64, rise: f64) -> f64 {
        self.snow_from - SNOW_JITTER * jitter
            + SNOW_SLOPE.1 * det::max(slope - SNOW_SLOPE.0, 0.0)
            + rise
    }

    /// A bound below [`Self::local_snow_line`] of the same `jitter` and `rise` for every slope:
    /// the slope only raises the line, and rounding is monotonic, so the bound holds exactly in
    /// floating point.
    fn local_snow_line_floor(&self, jitter: f64, rise: f64) -> f64 {
        self.snow_from - SNOW_JITTER * jitter + rise
    }

    /// The kind of rock of the region around `(x, z)`, without its strata: stone, or slate or
    /// limestone in their regions (the boulders of the region are of it).
    pub(crate) fn rock_kind(&self, level: u8, x: f64, z: f64) -> Surface {
        Self::rock_of(1.6 * self.rock_noise.sample(level, x, z))
    }

    /// The kind of rock of the stretched kind value `kind`.
    fn rock_of(kind: f64) -> Surface {
        if kind > 0.35 {
            Surface::Limestone
        } else if kind < -0.35 {
            Surface::Slate
        } else {
            Surface::Stone
        }
    }

    /// The kind of bare rock of a column of `level` at `(x, z)` whose ground lies at `height`
    /// m: the region's kind ([`Self::rock_kind`]) shifted by its stratum. The strata are bands
    /// of about [`STRATA_PERIOD`] m, some thinner, some thicker, that dip gently, fold from
    /// massif to massif and bend; each band shifts the kind by its own amount (a hash of the
    /// band), so that a mountain face near the border of two kinds of rock shows layers of
    /// both, and a face inside a region of one kind the odd band of another, instead of one
    /// straight border down the face.
    pub(crate) fn rock_at(&self, level: u8, x: f64, z: f64, height: f64) -> Surface {
        let region = 1.6 * self.rock_noise.sample(level, x, z);
        let weight = match level {
            0 | 1 => STRATA_WEIGHT,
            2 => 0.5 * STRATA_WEIGHT,
            _ => 0.0,
        };
        if weight <= 0.0 {
            return Self::rock_of(region);
        }
        let bedding = height
            + STRATA_DIP * (STRATA_DIRECTION.0 * x + STRATA_DIRECTION.1 * z)
            + STRATA_FOLD_AMPLITUDE * self.strata_fold.sample(level, x, z)
            + STRATA_BEND * self.patches.sample(level, x, z);
        // The monotonic warp of the bedding: knots one period apart, each moved by a hash, with
        // a smooth step between them (its slope stays above 1 - 1.5 * 2 * STRATA_WARP / PERIOD).
        let knots = bedding / STRATA_PERIOD;
        let first = knots.floor();
        let knot = |k: f64| {
            // Knot indices fit in i64 for every height and coordinate inside the voxel limits.
            let draw = hash_combine(self.strata_knots, k as i64 as u64);
            (draw >> 11) as f64 * (2.0 / (1_u64 << 53) as f64) - 1.0
        };
        let t = smoothstep(0.0, 1.0, knots - first);
        let warped = bedding + STRATA_WARP * (knot(first) * (1.0 - t) + knot(first + 1.0) * t);
        let band = (warped / STRATA_PERIOD).floor() as i64;
        let draw = hash_combine(self.strata_seed, band as u64);
        // One of four shifts, -1, -1/3, 1/3 or 1, times the weight.
        let shift = (f64::from((draw >> 62) as u32) * 2.0 - 3.0) / 3.0;
        Self::rock_of(region + weight * shift)
    }

    /// Whether the column at `(x, z)` of `level`, `cover` of the way up the band of patches
    /// below the snow line (0 at its foot, 1 at the line), with the convexity `convex`, holds
    /// snow: always from the line up, below it where the patch noise, lowered in hollows, lies
    /// below `cover`.
    fn snowy(&self, level: u8, x: f64, z: f64, cover: f64, convex: f64) -> bool {
        if cover >= 1.0 {
            return true;
        }
        let patch = 1.6 * self.snow_patches.sample(level, x, z) + 0.08 * convex;
        0.5 + 0.5 * det::clamp(patch, -1.0, 1.0) < cover
    }

    /// The surface kind of the column of `level` at `(x, z)` m whose settled surface lies at
    /// `height` m, whose unsettled height (the field's value at its centre) is `smooth` m and
    /// whose slope is `slope` (see the module documentation). Water, shallows and shores follow
    /// the settled height, the cells the column really has; snow, rock, scree and the alpine
    /// band the unsettled height, which varies smoothly from column to column.
    pub(crate) fn surface(
        &self,
        level: u8,
        x: f64,
        z: f64,
        height: f64,
        smooth: f64,
        slope: f64,
    ) -> Surface {
        let sea = self.sea_level;
        // A lake floor lies under water: the cell above its top ground cell holds water. A
        // column whose top cell is level with the water although its surface lies below it
        // (by less than half a cell) is the shallows: its top cell holds water. Counted as
        // floor, such columns made sand flats of a hundred metres on flat shores and sand
        // rings around the lakes of the coarse levels.
        let submerged = centre(level, last_centre_below(level, height) + 1) < sea;
        if !submerged && height < sea {
            return Surface::Shallow;
        }
        if submerged {
            if height < self.gravel_below {
                return Surface::Gravel;
            }
            let shore = 1.6 * self.shore_noise.sample(level, x, z);
            return if shore < -MUDDY_SHORE && height > sea - 2.0 {
                Surface::Clay
            } else if shore > STONY_SHORE || slope > 0.8 {
                Surface::Gravel
            } else {
                Surface::Sand
            };
        }
        let patch = 1.6 * self.patches.sample(level, x, z);
        if height < sea + BEACH_MAX_RISE + 0.5
            && let Some(surface) = self.shore_surface(level, (x, z), (height, smooth), slope, patch)
        {
            return surface;
        }
        // Only the mountains reach the snow and the band of scree below it, and the convexity
        // (which samples the ridges twice) and the slope of SNOW_SLOPE_LEVEL (four heights of
        // that level) decide nothing but those two. The band never reaches below ALPINE_FLOOR
        // m under the mean snow line; the snow (cover > 0) never below SNOW_FRINGE m under the
        // lowest line that the column's snow noise and convexity allow, whatever its slope
        // ([`Self::local_snow_line_floor`]; the convexity's rise is at least -CONVEX_GAIN *
        // CONVEX_MAX before it is known). Below both the two are not evaluated: they would
        // change no decision, so the cells are the same.
        let jitter = self.snow_jitter(level, x, z);
        let in_band = smooth > self.snow_from - ALPINE_FLOOR;
        let may_snow = |rise: f64| smooth > self.local_snow_line_floor(jitter, rise) - SNOW_FRINGE;
        let (convex, snow_slope) = if in_band || may_snow(CONVEX_GAIN * -CONVEX_MAX) {
            let convex = self.convexity(level, x, z);
            let snow_slope =
                if level < SNOW_SLOPE_LEVEL && (in_band || may_snow(Self::convex_rise(convex))) {
                    self.slope_at(SNOW_SLOPE_LEVEL, x, z)
                } else {
                    slope
                };
            (convex, snow_slope)
        } else {
            (0.0, slope)
        };
        // Clamped to the steepest slope grass grows on, so that the line stays below
        // `grass_top` wherever a column can be grass.
        let line = self.local_snow_line(
            jitter,
            det::min(snow_slope, ROCK_SLOPE_LOW),
            Self::convex_rise(convex),
        );
        let rock_slope =
            ROCK_SLOPE_LOW - (ROCK_SLOPE_LOW - ROCK_SLOPE_HIGH) * smoothstep(20.0, 60.0, smooth);
        let cover = (smooth - (line - SNOW_FRINGE)) / SNOW_FRINGE;
        if cover > 0.0 && self.snowy(level, x, z, cover, convex) {
            // Snow, except on the steepest slopes, on the ribs and crests of rock between the
            // gullies, which the wind keeps bare, and in the windows of rock and scree that open
            // on steep ground and here and there on flat ground.
            let window = 1.6 * self.snow_windows.sample(level, x, z)
                + SNOW_WINDOW_SLOPE * smoothstep(0.35, 0.8, snow_slope);
            let rib = convex + RIB_PATCH * det::clamp(patch, -1.0, 1.0);
            if snow_slope < SNOW_MAX_SLOPE
                && slope < SNOW_CLIFF_SLOPE
                && rib < RIB_FROM
                && window < SNOW_WINDOW_FROM
            {
                return Surface::Snow;
            }
            // Scree at the rim of a window on gentle ground, rock inside it and on steep ground.
            return if window < SNOW_WINDOW_FROM + 0.2 && snow_slope < rock_slope {
                Surface::Gravel
            } else {
                self.rock_at(level, x, z, smooth)
            };
        }
        if slope > rock_slope {
            return self.rock_at(level, x, z, smooth);
        }
        if slope > rock_slope - SCREE_MARGIN.0 && smooth > SCREE_MARGIN.1 {
            return Surface::Gravel;
        }
        // The band of scree and rock below the snow line: its depth wanders, it reaches down
        // the gullies in tongues of scree, and the grass climbs higher on the spurs; it never
        // reaches below ALPINE_FLOOR m under the mean snow line (`in_band`), and lays bare rock
        // only on slopes.
        if in_band {
            let gully = smoothstep(2.0, 10.0, -convex);
            let spur = smoothstep(2.0, 10.0, convex);
            let depth = ALPINE_DEPTH.0
                + (ALPINE_DEPTH.1 - ALPINE_DEPTH.0)
                    * det::clamp(0.5 + 0.8 * self.alpine_noise.sample(level, x, z), 0.0, 1.0)
                + SCREE_TONGUE * gully
                - GRASS_TONGUE * spur;
            if smooth > det::max(line - depth, self.snow_from - ALPINE_FLOOR) {
                if patch > 0.3 - 0.6 * gully {
                    return Surface::Gravel;
                }
                if patch < -0.5 {
                    return if slope > ALPINE_ROCK_SLOPE {
                        self.rock_at(level, x, z, smooth)
                    } else {
                        Surface::Gravel
                    };
                }
            }
        }
        if slope < DUNE_MAX_SLOPE {
            let dry = self.dryness(level, x, z);
            if dry > DUNE_DRYNESS {
                // Dunes stretched along the wind (the diagonal): the noise runs DUNE_STRETCH
                // times faster across it than along it.
                let along = 0.5 * (x + z);
                let across = 0.5 * (x - z) * DUNE_STRETCH;
                let dune = 1.6 * self.dunes.sample(level, along, across);
                if dune > DUNE_FROM {
                    return Surface::Sand;
                }
                if dune > DUNE_RIM_FROM {
                    return Surface::Gravel;
                }
            }
        }
        Surface::Grass
    }

    /// The surface of a column of `level` at `(x, z)` on the low ground of a shore (at most
    /// [`BEACH_MAX_RISE`] above the water), or `None` where the shore leaves it to the rest of
    /// the rules (the meadow):
    ///
    /// - a beach is a strip `width` m wide along the water: the height a column of it may
    ///   reach is the rise of the coarse ground across the strip, rounded to whole cells. The
    ///   configured beach height shifts the wandering width, and about a quarter of the shores
    ///   have no beach at all. A column is measured by the top face of its top cell, so that
    ///   all the columns of one step of the shore belong to the beach or none of them does (by
    ///   their exact heights the columns of a step alternated between sand and grass where the
    ///   field hovered around the beach's top), and the water is looked for a little beyond the
    ///   strip (NEAR_WATER_MARGIN m), for the same reason: a row of columns at the reach's
    ///   distance flickered in and out. The fray noise moves the inner edge of the strip and
    ///   the height of its top, so that it does not run parallel to the water;
    /// - a shore without a beach: the columns level with the water whose unsettled height
    ///   (`smooth`) lies less than [`FRINGE_HEIGHT`] above it, near the water, are a fringe of
    ///   mud on muddy stretches and of gravel elsewhere, one to six metres wide by a slow
    ///   noise, so that a flat meadow does not run into the lake like a flooded lawn; the first
    ///   step above the water of a stony stretch is gravel.
    fn shore_surface(
        &self,
        level: u8,
        (x, z): (f64, f64),
        (height, smooth): (f64, f64),
        slope: f64,
        patch: f64,
    ) -> Option<Surface> {
        let sea = self.sea_level;
        let cell = cell_size(level);
        let face = centre(level, last_centre_below(level, height)) + 0.5 * cell;
        let wander = 1.6 * self.beach_noise.sample(level, x, z) + self.beach_shift;
        let shore = 1.6 * self.shore_noise.sample(level, x, z);
        let fray = det::clamp(1.6 * self.fray_noise.sample(level, x, z), -1.0, 1.0);
        let width = BEACH_WIDTH.0 + (BEACH_WIDTH.1 - BEACH_WIDTH.0) * smoothstep(-0.2, 0.8, wander);
        // The height of the beach's top cell: `rise` enters only as `min(BEACH_MAX_RISE,
        // rise)`, so the shelf of BEACH_MAX_RISE bounds every other (rounding is monotonic). A
        // column above it, or on a shore without a beach, needs no coarse slope (four samples of
        // the coarse field) and lies on no beach.
        let shelf = |rise: f64| {
            let top = det::min(BEACH_MAX_RISE, rise) + 0.15 * patch + 0.35 * fray;
            (top / cell + 0.5).floor() * cell
        };
        if wander > NO_BEACH && face <= sea + shelf(BEACH_MAX_RISE) {
            let coarse_slope = self.shore_slope(level, x, z);
            let rise = width * det::max(coarse_slope, BEACH_MIN_SLOPE);
            let reach = width + 2.0 * patch + FRAY_REACH * fray + NEAR_WATER_MARGIN;
            if rise >= BEACH_MIN_RISE
                && face <= sea + shelf(rise)
                && self.near_water(level, x, z, reach)
            {
                // Mud only on the first step above the water. A beach is steep by the coarse
                // field: the slope of single columns made single cells of gravel in the sand.
                let muddy = shore < -MUDDY_SHORE && face <= sea + cell && slope < 0.3;
                return Some(if coarse_slope > STEEP_SHORE || shore > STONY_SHORE {
                    Surface::Gravel
                } else if muddy {
                    Surface::Clay
                } else {
                    Surface::Sand
                });
            }
        }
        let level_with_water = face <= sea + 0.25 * cell;
        let first_step = face <= sea + cell;
        if !first_step {
            return None;
        }
        // The fray noise (16 m) moves the width a lot along a shore, so that the fringe is not
        // a strip of one width with parallel edges, a road along the water (beauty review E2,
        // round 6).
        let fringe_top = FRINGE_HEIGHT.0
            + (FRINGE_HEIGHT.1 - FRINGE_HEIGHT.0) * smoothstep(-0.8, 0.8, wander + 0.9 * fray);
        let fringe = level_with_water
            && smooth < sea + fringe_top
            && self.water_within(level, x, z, FRINGE_REACH);
        if fringe {
            return Some(if shore < -0.25 {
                Surface::Clay
            } else {
                Surface::Gravel
            });
        }
        (shore > STONY_SHORE && !level_with_water).then_some(Surface::Gravel)
    }

    /// The column of `level` at `(x, z)` m with its settled surface at `height` m, its
    /// unsettled height `smooth` m and the slope `slope`.
    pub(crate) fn column(
        &self,
        level: u8,
        (x, z): (f64, f64),
        (height, smooth): (f64, f64),
        slope: f64,
        palette: &TerrainPalette,
    ) -> Column {
        let layers = self.layers(self.surface(level, x, z, height, smooth, slope), palette);
        Column::new(
            level,
            height,
            layers,
            palette.stone,
            (palette.water, self.sea_level),
        )
    }

    /// Whether the surface kind of a column of `level` whose settled surface lies at `height` m
    /// decides any of the cell rows `rows` (half-open, `rows[0] < rows[1]`). The kinds differ
    /// only from the deepest layer up to the top ground cell: the cells above are water or air,
    /// the cells below it the base state, whatever the kind ([`MAX_LAYER_DEPTH`]; the layer
    /// starts round `height - depth` monotonically, as [`Column::new`] does).
    pub(crate) fn surface_decides(level: u8, height: f64, rows: [i64; 2]) -> bool {
        let top = last_centre_below(level, height);
        let deepest = first_centre_above(level, height - MAX_LAYER_DEPTH).min(top);
        rows[0] <= top && rows[1] > deepest
    }

    /// A column of `level` with its settled surface at `height` m whose cells, in the rows that
    /// are asked for, do not depend on its surface kind ([`Self::surface_decides`] is false for
    /// them): the base state below the top ground cell, water and air above it. Its open cells
    /// are those of every kind.
    pub(crate) fn bare_column(&self, level: u8, height: f64, palette: &TerrainPalette) -> Column {
        Column::new(
            level,
            height,
            [(palette.stone, 0.0); 2],
            palette.stone,
            (palette.water, self.sea_level),
        )
    }

    /// The two `(state, cumulative depth)` layers of a surface kind.
    pub(crate) fn layers(
        &self,
        surface: Surface,
        palette: &TerrainPalette,
    ) -> [(cp_core::ids::BlockStateId, f64); 2] {
        let single = |state, depth| [(state, depth), (state, depth)];
        match surface {
            Surface::Grass => [(palette.grass, GRASS_DEPTH), (palette.dirt, DIRT_DEPTH)],
            Surface::Sand => single(palette.sand, SAND_DEPTH),
            Surface::Gravel => single(palette.gravel, GRAVEL_DEPTH),
            Surface::Snow => [(palette.snow, SNOW_DEPTH), (palette.stone, SNOW_DEPTH)],
            Surface::Clay => single(palette.clay, CLAY_DEPTH),
            Surface::Stone => single(palette.stone, ROCK_DEPTH),
            Surface::Slate => single(palette.slate, ROCK_DEPTH),
            Surface::Limestone => single(palette.limestone, ROCK_DEPTH),
            // The top cell is always the first layer's; the water reaches no deeper.
            Surface::Shallow => [(palette.water, 0.0), (palette.sand, SAND_DEPTH)],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::numbered_palette;
    use cp_core::coords::MAX_LOD_LEVEL;
    use cp_core::hash::Rng;

    #[test]
    fn default_config_is_valid_and_bad_values_are_rejected() {
        assert_eq!(HillsConfig::default().validate(), Ok(()));
        let cases: [fn(&mut HillsConfig); 9] = [
            |c| c.base_height = f64::NAN,
            |c| c.hill_amplitude = -1.0,
            |c| c.hill_wavelength = 0.0,
            |c| c.ridge_region_wavelength = f64::INFINITY,
            |c| c.ridge_octaves = 33,
            |c| c.tree_density = 1.5,
            |c| c.base_height = 2.0e6,
            |c| c.sea_level = i32::MIN,
            |c| c.deep_water_depth = -0.5,
        ];
        for (index, case) in cases.iter().enumerate() {
            let mut config = HillsConfig::default();
            case(&mut config);
            assert!(
                matches!(config.validate(), Err(WorldgenError::InvalidConfig(_))),
                "case {index}"
            );
        }
    }

    #[test]
    fn heights_stay_inside_the_bounds_on_every_level() {
        let config = HillsConfig::default();
        let terrain = Terrain::new(42, &config);
        let mut rng = Rng::new(42, 9);
        let mut lowest = f64::INFINITY;
        let mut highest = f64::NEG_INFINITY;
        for _ in 0..20_000 {
            let (x, z) = (rng.range_f64(-2.0e5, 2.0e5), rng.range_f64(-2.0e5, 2.0e5));
            for level in 0..=MAX_LOD_LEVEL {
                let h = terrain.height(level, x, z);
                assert!(h >= terrain.min_height(level) && h <= terrain.max_height(level));
                assert!(h <= terrain.max_height_all_levels());
                if level == 0 {
                    lowest = cp_core::det::min(lowest, h);
                    highest = cp_core::det::max(highest, h);
                }
            }
        }
        // The landscape uses its range: lakes below the sea, ridges well above the hills.
        assert!(lowest < 0.0, "{lowest}");
        assert!(
            highest > config.base_height + config.hill_amplitude,
            "{highest}"
        );
        // Fully band-limited levels are flat at the base height.
        assert_eq!(
            terrain.height(MAX_LOD_LEVEL, 1234.5, -77.0),
            config.base_height
        );
    }

    #[test]
    fn neighbouring_levels_differ_by_little() {
        // The point rule plus band limiting keep the surface of level L+1 within a fraction of
        // its cell of level L, column for column.
        let terrain = Terrain::new(7, &HillsConfig::default());
        let mut rng = Rng::new(7, 7);
        for _ in 0..5000 {
            let (x, z) = (rng.range_f64(-1.0e4, 1.0e4), rng.range_f64(-1.0e4, 1.0e4));
            for level in 0..10_u8 {
                let fine = terrain.height(level, x, z);
                let coarse = terrain.height(level + 1, x, z);
                let cell = f64::from(1_u32 << (level + 1));
                assert!(
                    (fine - coarse).abs() <= 0.25 * cell,
                    "{level}: {fine} {coarse}"
                );
            }
        }
    }

    #[test]
    fn no_layer_reaches_below_the_deepest_layer_depth() {
        let terrain = Terrain::new(1, &HillsConfig::default());
        let palette = numbered_palette();
        let depths: Vec<f64> = Surface::ALL
            .iter()
            .flat_map(|&surface| terrain.layers(surface, &palette).map(|layer| layer.1))
            .collect();
        assert!(depths.iter().all(|&depth| depth <= MAX_LAYER_DEPTH));
        // Tight: some layer reaches it.
        assert!(depths.contains(&MAX_LAYER_DEPTH));
    }

    #[test]
    fn rows_up_to_the_base_top_are_stone_in_every_column() {
        let config = HillsConfig::default();
        let palette = numbered_palette();
        let mut rng = Rng::new(5, 1);
        for seed in [1, 42] {
            let terrain = Terrain::new(seed, &config);
            for level in 0..=MAX_LOD_LEVEL {
                let top = terrain.base_top(level);
                let low = terrain.min_height(level);
                // The worst case is the lowest possible surface; then real heights of the field.
                let mut heights = vec![low, low + 1.0e-9, low + 0.5, terrain.max_height(level)];
                for _ in 0..300 {
                    let (x, z) = (rng.range_f64(-2.0e4, 2.0e4), rng.range_f64(-2.0e4, 2.0e4));
                    heights.push(terrain.height(level, x, z));
                }
                for &height in &heights {
                    // Every surface kind's layers, whatever kind the height would choose.
                    for surface in Surface::ALL {
                        let column = Column::new(
                            level,
                            height,
                            terrain.layers(surface, &palette),
                            palette.stone,
                            (palette.water, terrain.sea_level()),
                        );
                        for cy in top - 4..=top {
                            assert_eq!(
                                column.state(cy),
                                palette.stone,
                                "level {level} height {height} {surface:?} row {cy}"
                            );
                        }
                    }
                }
                // Not wastefully low: within two cells and the deepest layer of the bound.
                let cell = f64::from(1_u32 << level);
                assert!(
                    (top as f64 + 0.5) * cell > low - MAX_LAYER_DEPTH - 3.0 * cell,
                    "level {level}: {top} {low}"
                );
            }
        }
    }

    /// Counts the surface kinds of level 0 over a lattice of columns.
    fn census(terrain: &Terrain, half: f64, step: f64) -> Vec<(Surface, usize)> {
        let mut counts: Vec<(Surface, usize)> = Surface::ALL.iter().map(|&s| (s, 0)).collect();
        let mut x = -half;
        while x < half {
            let mut z = -half;
            while z < half {
                let height = terrain.height(0, x, z);
                let slope = terrain.slope_at(0, x, z);
                let surface = terrain.surface(0, x, z, height, height, slope);
                if let Some(entry) = counts.iter_mut().find(|(s, _)| *s == surface) {
                    entry.1 += 1;
                }
                z += step;
            }
            x += step;
        }
        counts
    }

    #[test]
    fn the_surfaces_follow_height_slope_and_place() {
        let config = HillsConfig {
            ridge_height: 96.0,
            snow_line: 64.0,
            hill_amplitude: 26.0,
            ..HillsConfig::default()
        };
        let terrain = Terrain::new(0x00C0_FFEE_2026, &config);
        // Fixed cases: deep water, flat meadow far from the water, a cliff.
        assert_eq!(
            terrain.surface(0, 10.5, 20.5, -9.0, -9.0, 0.0),
            Surface::Gravel
        );
        assert_eq!(
            terrain.surface(0, 10.5, 20.5, 200.0, 200.0, 0.0),
            Surface::Snow
        );
        let cliff = terrain.surface(0, 10.5, 20.5, 30.0, 30.0, 3.0);
        assert!(
            matches!(cliff, Surface::Stone | Surface::Slate | Surface::Limestone),
            "{cliff:?}"
        );
        // Snow never lies on the steepest slopes, whatever the height.
        assert_ne!(
            terrain.surface(0, 10.5, 20.5, 200.0, 200.0, 5.0),
            Surface::Snow
        );
        // Over a large area every kind occurs, and grass covers most of the land.
        let counts = census(&terrain, 3000.0, 6.0);
        let total: usize = counts.iter().map(|(_, n)| n).sum();
        for (surface, count) in &counts {
            assert!(*count > 0, "{surface:?} never occurs: {counts:?}");
        }
        let grass = counts[0].1;
        assert!(grass * 2 > total, "{counts:?}");
        // The snow line is not a contour: on the snowiest heights some columns are bare, and
        // some below the mean line are white.
        let mut white_below = 0;
        let mut bare_above = 0;
        let mut rng = Rng::new(3, 3);
        for _ in 0..40_000 {
            let (x, z) = (
                rng.range_f64(-6000.0, 6000.0),
                rng.range_f64(-6000.0, 6000.0),
            );
            let height = terrain.height(0, x, z);
            if (height - config.snow_line).abs() > 8.0 {
                continue;
            }
            let snow = terrain.surface(0, x, z, height, height, terrain.slope_at(0, x, z))
                == Surface::Snow;
            if snow && height < config.snow_line {
                white_below += 1;
            }
            if !snow && height >= config.snow_line {
                bare_above += 1;
            }
        }
        assert!(
            white_below > 20 && bare_above > 20,
            "{white_below} {bare_above}"
        );
    }

    /// The surface rules as they were before their shortcuts (version 7): every column
    /// evaluates the coarse slope of the shore, the convexity, the slope of
    /// [`SNOW_SLOPE_LEVEL`] and the depth of the alpine band. The reference of
    /// [`Terrain::surface`], whose shortcuts must not change a single surface.
    fn surface_without_shortcuts(
        t: &Terrain,
        level: u8,
        (x, z): (f64, f64),
        (height, smooth, slope): (f64, f64, f64),
    ) -> Surface {
        let sea = t.sea_level;
        let submerged = centre(level, last_centre_below(level, height) + 1) < sea;
        if !submerged && height < sea {
            return Surface::Shallow;
        }
        if submerged {
            if height < t.gravel_below {
                return Surface::Gravel;
            }
            let shore = 1.6 * t.shore_noise.sample(level, x, z);
            return if shore < -MUDDY_SHORE && height > sea - 2.0 {
                Surface::Clay
            } else if shore > STONY_SHORE || slope > 0.8 {
                Surface::Gravel
            } else {
                Surface::Sand
            };
        }
        let patch = 1.6 * t.patches.sample(level, x, z);
        if height < sea + BEACH_MAX_RISE + 0.5 {
            let cell = cell_size(level);
            let face = centre(level, last_centre_below(level, height)) + 0.5 * cell;
            let wander = 1.6 * t.beach_noise.sample(level, x, z) + t.beach_shift;
            let shore = 1.6 * t.shore_noise.sample(level, x, z);
            let fray = det::clamp(1.6 * t.fray_noise.sample(level, x, z), -1.0, 1.0);
            let width =
                BEACH_WIDTH.0 + (BEACH_WIDTH.1 - BEACH_WIDTH.0) * smoothstep(-0.2, 0.8, wander);
            let coarse_slope = t.shore_slope(level, x, z);
            let rise = width * det::max(coarse_slope, BEACH_MIN_SLOPE);
            let mut found = None;
            if wander > NO_BEACH && rise >= BEACH_MIN_RISE {
                let top = det::min(BEACH_MAX_RISE, rise) + 0.15 * patch + 0.35 * fray;
                let shelf = (top / cell + 0.5).floor() * cell;
                let reach = width + 2.0 * patch + FRAY_REACH * fray + NEAR_WATER_MARGIN;
                if face <= sea + shelf && t.near_water(level, x, z, reach) {
                    let muddy = shore < -MUDDY_SHORE && face <= sea + cell && slope < 0.3;
                    found = Some(if coarse_slope > STEEP_SHORE || shore > STONY_SHORE {
                        Surface::Gravel
                    } else if muddy {
                        Surface::Clay
                    } else {
                        Surface::Sand
                    });
                }
            }
            if found.is_none() {
                let level_with_water = face <= sea + 0.25 * cell;
                if face <= sea + cell {
                    let fringe_top = FRINGE_HEIGHT.0
                        + (FRINGE_HEIGHT.1 - FRINGE_HEIGHT.0)
                            * smoothstep(-0.8, 0.8, wander + 0.9 * fray);
                    if level_with_water
                        && smooth < sea + fringe_top
                        && t.water_within(level, x, z, FRINGE_REACH)
                    {
                        found = Some(if shore < -0.25 {
                            Surface::Clay
                        } else {
                            Surface::Gravel
                        });
                    } else if shore > STONY_SHORE && !level_with_water {
                        found = Some(Surface::Gravel);
                    }
                }
            }
            if let Some(surface) = found {
                return surface;
            }
        }
        let lowest_band = t.snow_from
            - SNOW_JITTER
            - CONVEX_GAIN * CONVEX_MAX
            - det::max(ALPINE_DEPTH.1 + SCREE_TONGUE, SNOW_FRINGE);
        let (convex, snow_slope) = if smooth >= lowest_band {
            let snow_slope = if level < SNOW_SLOPE_LEVEL {
                t.slope_at(SNOW_SLOPE_LEVEL, x, z)
            } else {
                slope
            };
            (t.convexity(level, x, z), snow_slope)
        } else {
            (0.0, slope)
        };
        let jitter = det::clamp(1.6 * t.snow_noise.sample(level, x, z), -1.0, 1.0);
        let line = t.snow_from - SNOW_JITTER * jitter
            + SNOW_SLOPE.1 * det::max(det::min(snow_slope, ROCK_SLOPE_LOW) - SNOW_SLOPE.0, 0.0)
            + CONVEX_GAIN * det::clamp(convex, -CONVEX_MAX, CONVEX_MAX);
        let rock_slope =
            ROCK_SLOPE_LOW - (ROCK_SLOPE_LOW - ROCK_SLOPE_HIGH) * smoothstep(20.0, 60.0, smooth);
        let cover = (smooth - (line - SNOW_FRINGE)) / SNOW_FRINGE;
        if cover > 0.0 && t.snowy(level, x, z, cover, convex) {
            let window = 1.6 * t.snow_windows.sample(level, x, z)
                + SNOW_WINDOW_SLOPE * smoothstep(0.35, 0.8, snow_slope);
            let rib = convex + RIB_PATCH * det::clamp(patch, -1.0, 1.0);
            if snow_slope < SNOW_MAX_SLOPE
                && slope < SNOW_CLIFF_SLOPE
                && rib < RIB_FROM
                && window < SNOW_WINDOW_FROM
            {
                return Surface::Snow;
            }
            return if window < SNOW_WINDOW_FROM + 0.2 && snow_slope < rock_slope {
                Surface::Gravel
            } else {
                t.rock_at(level, x, z, smooth)
            };
        }
        if slope > rock_slope {
            return t.rock_at(level, x, z, smooth);
        }
        if slope > rock_slope - SCREE_MARGIN.0 && smooth > SCREE_MARGIN.1 {
            return Surface::Gravel;
        }
        let gully = smoothstep(2.0, 10.0, -convex);
        let spur = smoothstep(2.0, 10.0, convex);
        let depth = ALPINE_DEPTH.0
            + (ALPINE_DEPTH.1 - ALPINE_DEPTH.0)
                * det::clamp(0.5 + 0.8 * t.alpine_noise.sample(level, x, z), 0.0, 1.0)
            + SCREE_TONGUE * gully
            - GRASS_TONGUE * spur;
        if smooth > det::max(line - depth, t.snow_from - ALPINE_FLOOR) {
            if patch > 0.3 - 0.6 * gully {
                return Surface::Gravel;
            }
            if patch < -0.5 {
                return if slope > ALPINE_ROCK_SLOPE {
                    t.rock_at(level, x, z, smooth)
                } else {
                    Surface::Gravel
                };
            }
        }
        if slope < DUNE_MAX_SLOPE {
            let dry = t.dryness(level, x, z);
            if dry > DUNE_DRYNESS {
                let along = 0.5 * (x + z);
                let across = 0.5 * (x - z) * DUNE_STRETCH;
                let dune = 1.6 * t.dunes.sample(level, along, across);
                if dune > DUNE_FROM {
                    return Surface::Sand;
                }
                if dune > DUNE_RIM_FROM {
                    return Surface::Gravel;
                }
            }
        }
        Surface::Grass
    }

    #[test]
    fn the_shortcuts_of_the_surface_rules_change_no_surface() {
        // The landscape of cp-app's hills scene (tall ridges, snow) and the default one, on the
        // levels that sample the slope of SNOW_SLOPE_LEVEL and those that do not: random
        // columns with their real heights and slopes, and columns whose height is pushed into
        // the snow band and onto the shores.
        let scene = HillsConfig {
            hill_amplitude: 26.0,
            ridge_height: 96.0,
            snow_line: 64.0,
            ..HillsConfig::default()
        };
        let mut rng = Rng::new(77, 3);
        let mut kinds = std::collections::BTreeSet::new();
        for (seed, config) in [(0x00C0_FFEE_2026, scene), (42, HillsConfig::default())] {
            let terrain = Terrain::new(seed, &config);
            for _ in 0..6000 {
                let level = rng.range_u32(0, 5) as u8;
                let (x, z) = (
                    centre(level, i64::from(rng.range_u32(0, 4000)) - 2000),
                    centre(level, i64::from(rng.range_u32(0, 4000)) - 2000),
                );
                let real = terrain.height(level, x, z);
                let slope = terrain.slope_at(level, x, z);
                let pushed = [
                    real,
                    config.snow_line + rng.range_f64(-70.0, 20.0),
                    rng.range_f64(-2.0, 4.0),
                ];
                for smooth in pushed {
                    for height in [smooth, smooth + rng.range_f64(-1.5, 1.5)] {
                        let fast = terrain.surface(level, x, z, height, smooth, slope);
                        let full = surface_without_shortcuts(
                            &terrain,
                            level,
                            (x, z),
                            (height, smooth, slope),
                        );
                        assert_eq!(fast, full, "{level} {x} {z} {height} {smooth} {slope}");
                        kinds.insert(format!("{fast:?}"));
                    }
                }
            }
        }
        // Every kind occurred, the snow band and the shores were reached.
        assert_eq!(kinds.len(), Surface::ALL.len(), "{kinds:?}");
    }

    #[test]
    fn snowfields_hold_no_single_cells_of_rock_and_bare_crests_no_single_cells_of_snow() {
        // The surfaces of level-0 columns in windows around snowy places of the ridges: a cell
        // whose four neighbours all differ from it in being snow is a single cell (a row of
        // them drew a fence of rock cubes across a snowfield, beauty review E2, round 6).
        let config = HillsConfig {
            ridge_height: 96.0,
            snow_line: 64.0,
            hill_amplitude: 26.0,
            ..HillsConfig::default()
        };
        let terrain = Terrain::new(0x00C0_FFEE_2026, &config);
        let snowy = |x: f64, z: f64| {
            let height = terrain.height(0, x, z);
            let slope = terrain.slope_at(0, x, z);
            terrain.surface(0, x, z, height, height, slope) == Surface::Snow
        };
        let (mut windows, mut cells, mut single) = (0, 0, 0);
        let mut x = -6000.5;
        while x < 6000.0 && windows < 24 {
            let mut z = -6000.5;
            while z < 6000.0 && windows < 24 {
                if terrain.height(0, x, z) > config.snow_line - 10.0 && snowy(x, z) {
                    windows += 1;
                    const SIDE: usize = 24;
                    let mut grid = [[false; SIDE]; SIDE];
                    for (i, row) in grid.iter_mut().enumerate() {
                        for (j, cell) in row.iter_mut().enumerate() {
                            *cell = snowy(x + i as f64, z + j as f64);
                        }
                    }
                    for i in 1..SIDE - 1 {
                        for j in 1..SIDE - 1 {
                            let here = grid[i][j];
                            cells += 1;
                            if [
                                grid[i - 1][j],
                                grid[i + 1][j],
                                grid[i][j - 1],
                                grid[i][j + 1],
                            ]
                            .iter()
                            .all(|&next| next != here)
                            {
                                single += 1;
                            }
                        }
                    }
                }
                z += 131.0;
            }
            x += 131.0;
        }
        assert!(windows >= 12, "too few snowy places: {windows}");
        // With the slope of the columns themselves there were 16 in 11,616 cells, now 1.
        assert!(
            single * 2000 <= cells,
            "{single} single cells of {cells} in {windows} windows"
        );
    }

    #[test]
    fn beaches_are_narrow_strips_that_vary_along_the_shore() {
        // Walk lines across the land and measure, wherever they come out of the water, how much
        // sand follows before the meadow (or anything else) begins.
        let terrain = Terrain::new(42, &HillsConfig::default());
        let sea = terrain.sea_level();
        let (mut widths, mut bare) = (Vec::new(), 0);
        for line in 0..160 {
            let z = f64::from(line) * 47.0 - 3760.5;
            let mut wet = true;
            let mut x = -4000.5;
            while x < 4000.0 {
                let height = terrain.height(0, x, z);
                let surface = terrain.surface(0, x, z, height, height, terrain.slope_at(0, x, z));
                let water = height < sea || surface == Surface::Shallow;
                if wet && !water {
                    let mut width = 0.0;
                    let mut ahead = x;
                    while width < 80.0 {
                        let h = terrain.height(0, ahead, z);
                        let kind =
                            terrain.surface(0, ahead, z, h, h, terrain.slope_at(0, ahead, z));
                        if kind != Surface::Sand {
                            break;
                        }
                        width += 1.0;
                        ahead += 1.0;
                    }
                    if width == 0.0 {
                        bare += 1;
                    } else {
                        widths.push(width);
                    }
                }
                wet = water;
                x += 1.0;
            }
        }
        let shores = widths.len() + bare;
        assert!(shores > 100, "{shores} shores");
        // Many stretches of shore have no sand at all; where there is a beach it is a strip a
        // few to about twenty metres wide, not a plain of a hundred.
        assert!(bare * 5 > shores, "{bare} of {shores} without sand");
        widths.sort_by(f64::total_cmp);
        let median = widths[widths.len() / 2];
        let wide = widths[widths.len() * 9 / 10];
        assert!(
            (3.0..=20.0).contains(&median),
            "median {median}: {widths:?}"
        );
        assert!(wide <= 45.0, "90th percentile {wide}");
        // And the width varies along the shore.
        assert!(widths[widths.len() / 10] < 0.6 * wide, "{widths:?}");
    }

    #[test]
    fn settling_removes_small_blobs_and_keeps_slopes() {
        let level = 0;
        // A plain at 5.7 m (top cell 5) with a hump of one column and a plateau of two by two.
        let mut grid = vec![5.7_f64; 9 * 9];
        grid[2 * 9 + 2] = 6.7;
        for (i, j) in [(5, 5), (6, 5), (5, 6), (6, 6)] {
            grid[j * 9 + i] = 6.6;
        }
        let settled = Terrain::settle(level, &grid, 9, 9);
        assert!(
            settled.iter().all(|&h| (h - 5.7).abs() < 1e-12),
            "{settled:?}"
        );
        // A slope of one cell per column along x keeps every column.
        let slope: Vec<f64> = (0..81).map(|k| f64::from(k % 9) + 0.3).collect();
        let settled = Terrain::settle(level, &slope, 9, 9);
        for (k, &h) in settled.iter().enumerate() {
            assert_eq!(h, f64::from((k % 5) as u32 + 2) + 0.3);
        }
        // A wall three cells high stays a wall.
        let wall: Vec<f64> = (0..81).map(|k| if k % 9 < 4 { 2.5 } else { 5.5 }).collect();
        let settled = Terrain::settle(level, &wall, 9, 9);
        for (k, &h) in settled.iter().enumerate() {
            assert_eq!(h, if k % 5 + 2 < 4 { 2.5 } else { 5.5 });
        }
    }

    #[test]
    fn one_settled_column_equals_the_settled_grid() {
        // The single-column evaluation (with its shortcut on flat ground) and the batch over a
        // grid agree on every level, near steps and far from them.
        let terrain = Terrain::new(0x00C0_FFEE_2026, &HillsConfig::default());
        let mut rng = Rng::new(8, 1);
        let mut shortcuts = 0;
        for _ in 0..3000 {
            let level = rng.range_u32(0, 4) as u8;
            let cx = i64::from(rng.range_u32(0, 8000)) - 4000;
            let cz = i64::from(rng.range_u32(0, 8000)) - 4000;
            let grid: Vec<f64> = (0..25)
                .map(|k| {
                    let (dx, dz) = (k % 5 - 2, k / 5 - 2);
                    terrain.height(level, centre(level, cx + dx), centre(level, cz + dz))
                })
                .collect();
            let batch = Terrain::settle(level, &grid, 5, 5);
            assert_eq!(
                terrain.settled_height(level, cx, cz),
                batch[0],
                "{level} {cx} {cz}"
            );
            shortcuts += usize::from(batch[0] == grid[12]);
        }
        assert!(shortcuts > 1000, "{shortcuts}");
    }

    #[test]
    fn slopes_come_from_the_neighbours() {
        assert_eq!(Terrain::slope([1.0, 1.0, 1.0, 1.0], 1.0), 0.0);
        // Rising 1 m per metre along x and 0 along z: 45 degrees.
        assert!((Terrain::slope([0.0, 2.0, 5.0, 5.0], 1.0) - 1.0).abs() < 1e-12);
        // The same rise over twice the distance on level 1.
        assert!((Terrain::slope([0.0, 2.0, 5.0, 5.0], 2.0) - 0.5).abs() < 1e-12);
        let terrain = Terrain::new(9, &HillsConfig::default());
        let at = terrain.slope_at(0, 100.5, -40.5);
        let by_hand = Terrain::slope(
            [
                terrain.height(0, 99.5, -40.5),
                terrain.height(0, 101.5, -40.5),
                terrain.height(0, 100.5, -41.5),
                terrain.height(0, 100.5, -39.5),
            ],
            1.0,
        );
        assert_eq!(at, by_hand);
    }

    #[test]
    fn dryness_uses_its_range_in_regions() {
        let terrain = Terrain::new(42, &HillsConfig::default());
        let mut rng = Rng::new(1, 2);
        let (mut dry, mut wet) = (0, 0);
        for _ in 0..4000 {
            let (x, z) = (rng.range_f64(-2.0e4, 2.0e4), rng.range_f64(-2.0e4, 2.0e4));
            let d = terrain.dryness(0, x, z);
            assert!((-1.0..=1.0).contains(&d));
            dry += usize::from(d > 0.3);
            wet += usize::from(d < -0.3);
            // Smooth at the scale of a chunk.
            assert!((terrain.dryness(0, x + 8.0, z) - d).abs() < 0.05);
        }
        assert!(dry > 400 && wet > 400, "{dry} {wet}");
    }

    #[test]
    fn seeds_change_the_field() {
        let a = Terrain::new(1, &HillsConfig::default());
        let b = Terrain::new(2, &HillsConfig::default());
        let differs = (0..64).any(|i| {
            let x = f64::from(i) * 37.0;
            a.height(0, x, 11.0) != b.height(0, x, 11.0)
        });
        assert!(differs);
        assert_eq!(a.height(0, 12.5, 7.5), a.clone().height(0, 12.5, 7.5));
    }
}
