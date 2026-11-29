//! Ground-map channels of the cube hills (STREAMING.md §6.8): what kind of land lies at a place
//! of a face, as the four bytes of a `cp_render` ground-map texel.
//!
//! | channel | meaning |
//! |---|---|
//! | r | dryness of the region: 0 lush, 128 neither, 255 dry |
//! | g | canopy: the share of the ground under crowns (0 open land, 255 a forest's core) |
//! | b | how alpine the place is: 0 well below the snow line, 255 at or above it |
//! | a | 255 (the map holds data) |
//!
//! The values come from the field band-limited to [`TINT_LEVEL`] (64 m cells, the texel of the
//! face ground maps), so a texel shows what its area holds on average and a texel costs about
//! one column of that level.

use cp_core::det;
use cp_core::face::Face;
use cp_core::math::smoothstep;

use super::field::CubeField;
use super::shape::CubeFrame;
use super::trees::SHORE_CLEARANCE;

/// The level whose band-limited field the channels sample: 64 m cells.
pub(crate) const TINT_LEVEL: u8 = 6;
/// The canopy fades in over this many metres above the shore clearance ...
const SHORE_FADE: f64 = 2.5;
/// ... and out over this many metres below the snow line ...
const SNOW_FADE: f64 = 60.0;
/// ... and in over this many metres beyond the trees' edge margin.
const EDGE_FADE: f64 = 16.0;
/// The alpine channel rises over this many metres below the snow line.
const ALPINE_RANGE: f64 = 250.0;
/// Dryness is stretched by this factor before it is clamped to `[−1, 1]` (its noise rarely
/// leaves ±0.6).
const DRYNESS_STRETCH: f64 = 1.5;

/// `value` in `[0, 1]` as a byte, rounded.
fn byte(value: f64) -> u8 {
    // In [0.5, 255.5): the truncating cast rounds.
    (255.0 * det::clamp(value, 0.0, 1.0) + 0.5) as u8
}

/// The channels at the chart coordinates `(a, b)` (m) of `face`; `margin` is the trees' edge
/// margin (m).
pub(crate) fn tint(
    field: &CubeField,
    frame: &CubeFrame,
    margin: f64,
    face: Face,
    a: f64,
    b: f64,
) -> [u8; 4] {
    let (p, delta) = frame.column_point(face, a, b);
    let height = field.surface(TINT_LEVEL, p, delta);
    let dryness = field.dryness(p);
    let snow = field.snow_line(p);
    let sea = frame.sea_level();
    // A cold climate keeps the channel up down to the coast (`Climate::cold`).
    let alpine = det::max(
        smoothstep(snow - ALPINE_RANGE, snow, height),
        field.climate(p).cold,
    );
    let shore = smoothstep(
        sea + SHORE_CLEARANCE,
        sea + SHORE_CLEARANCE + SHORE_FADE,
        height,
    );
    let below_snow = 1.0 - smoothstep(snow - SNOW_FADE, snow, height);
    let off_edge = smoothstep(margin, margin + EDGE_FADE, delta);
    let canopy = if shore * below_snow * off_edge > 0.0 {
        field.wood(p, dryness) * shore * below_snow * off_edge
    } else {
        0.0
    };
    let dry = 0.5 + 0.5 * det::clamp(DRYNESS_STRETCH * dryness, -1.0, 1.0);
    [byte(dry), byte(canopy), byte(alpine), 255]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cube::field::CubeHillsConfig;
    use crate::cube::shape::CubeShape;
    use cp_core::hash::Rng;

    #[test]
    fn channels_use_their_ranges_and_agree_at_edges() {
        let frame = CubeFrame::new(&CubeShape {
            edge: 40_960,
            grid_offset: 1365,
            sea_level: 0.0,
        })
        .unwrap();
        let field = CubeField::new(14159, &CubeHillsConfig::default(), 0.0);
        let r = frame.half_edge();
        let mut rng = Rng::new(21, 1);
        let (mut dry, mut lush, mut forest, mut alpine) = (0, 0, 0, 0);
        for i in 0..4000 {
            let face = Face::ALL[i % 6];
            let (a, b) = (rng.range_f64(-r, r), rng.range_f64(-r, r));
            let texel = tint(&field, &frame, 32.0, face, a, b);
            assert_eq!(texel[3], 255);
            dry += usize::from(texel[0] > 160);
            lush += usize::from(texel[0] < 96);
            forest += usize::from(texel[1] > 128);
            alpine += usize::from(texel[2] > 200);
        }
        assert!(dry > 100 && lush > 100 && forest > 100 && alpine > 10);
        // Beyond an edge both faces see the same place; no canopy at the edge.
        for _ in 0..200 {
            let z = rng.range_f64(-r, r);
            let x = tint(&field, &frame, 32.0, Face::PosX, r + 5.0, z);
            let y = tint(&field, &frame, 32.0, Face::PosY, z, r + 5.0);
            assert_eq!(x, y);
            assert_eq!(x[1], 0);
        }
    }
}
