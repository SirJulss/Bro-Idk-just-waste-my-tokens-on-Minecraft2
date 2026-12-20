//! Conservative bounds of the cube height field (STREAMING.md §4.6): the analytic range of every
//! level and the interval over a footprint of columns, both O(octaves).
//!
//! # The interval
//! A channel's value at level `L` over all points within `r` m of a centre `c` is bounded by the
//! value of its first `k` octaves at `c`, plus a Lipschitz bound `G_i · f_i · r` per evaluated
//! octave `i` (capped at its full swing), plus the full amplitude of the octaves it did not
//! evaluate; the split `k` is chosen per call to make the sum smallest. `G` is the gradient bound
//! of one octave ([`OCTAVE_LIPSCHITZ`]); the ridged octaves are bounded through their
//! construction (`2 w (1 − |n|)² − 1` with the weight `w` of the previous octave): `4 G` for the
//! first and `8 G` for every later octave. The warped channels are evaluated around the warped
//! centre with the radius grown by the warp's Lipschitz constant (or by twice its largest
//! displacement, whichever is smaller). The mask, the mountain product, the land bridge and the
//! sum are monotone, so they map the channel intervals onto the height interval directly.

use cp_core::coords::MAX_LOD_LEVEL;
use cp_core::det;
use cp_core::face::Face;
use cp_core::math::DVec3;

use super::field::CubeField;
use super::noise3::BandLimitedNoise3;
use super::shape::CubeFrame;
use crate::field::NoiseShape;

/// Levels `0..=MAX_LOD_LEVEL`.
pub(crate) const LEVELS: usize = MAX_LOD_LEVEL as usize + 1;

/// Bound on the gradient magnitude of one 3D octave of `cp_core::noise::Fbm` (value-gradient
/// noise through its contrast curve), per lattice unit.
///
/// Derived by sampling: the largest gradient found at 4,000,000 random points of 64 seeds was
/// 5.86 (central differences, 10⁻⁵ lattice units; the root mean square is 1.79), times the
/// safety factor 1.5 (A). The analytic worst case of the construction (every corner conspiring)
/// is about 31, but needs all eight corner hashes aligned. Re-measured by a test.
pub(crate) const OCTAVE_LIPSCHITZ: f64 = 8.8;

/// Absolute margin (m) added to every bound against rounding in the field's evaluation.
const ROUNDING_MARGIN: f64 = 1.0e-6;

/// Lipschitz constant per lattice unit of octave `i` of a channel of `shape`.
fn octave_lipschitz(shape: NoiseShape, i: u32) -> f64 {
    match shape {
        NoiseShape::Plain => OCTAVE_LIPSCHITZ,
        // `2 |n| − 1`.
        NoiseShape::Billow => 2.0 * OCTAVE_LIPSCHITZ,
        // `2 w ρ − 1` with `ρ = (1 − |n|)² ≤ 1`, `|∇ρ| ≤ 2 |∇n| ≤ 2 G f_i` and the weight
        // `w = min(2 ρ_prev, 1) ≤ 1` (1 for the first octave), `|∇w| ≤ 4 G f_{i−1} = 2 G f_i`:
        // `|∇(2 w ρ)| ≤ 2 (|∇w| ρ + w |∇ρ|) ≤ 8 G f_i`, and `4 G f_0` for the first octave.
        NoiseShape::Ridged => {
            if i == 0 {
                4.0 * OCTAVE_LIPSCHITZ
            } else {
                8.0 * OCTAVE_LIPSCHITZ
            }
        }
    }
}

/// An interval `[lo, hi]`.
pub(crate) type Interval = (f64, f64);

/// The interval of `noise`'s prefix sums of `kmin..=kmax` octaves over every point within
/// `radius` m of `centre` (levels with those kept counts; one level when `kmin == kmax`).
pub(crate) fn channel_interval(
    noise: &BandLimitedNoise3,
    centre: DVec3,
    radius: f64,
    kmin: u32,
    kmax: u32,
) -> Interval {
    let kmax = kmax.min(noise.octaves());
    let kmin = kmin.min(kmax);
    if kmax == 0 {
        return (0.0, 0.0);
    }
    let amplitude = |i: u32| noise.amplitude(i);
    let sum = |from: u32, to: u32| (from..to).map(amplitude).sum::<f64>();
    // bound(k) = Lipschitz part of octaves 0..k + amplitudes the centre value does not hold.
    let mut best = (f64::INFINITY, 0);
    let mut lipschitz = 0.0;
    for k in 0..=kmax {
        let tail = det::max(sum(k, kmax), sum(kmin, k));
        let bound = lipschitz + tail;
        if bound < best.0 {
            best = (bound, k);
        }
        if k < kmax {
            let swing =
                amplitude(k) * octave_lipschitz(noise.shape(), k) * noise.frequency(k) * radius;
            lipschitz += det::min(2.0 * amplitude(k), swing);
        }
    }
    let (bound, k) = best;
    let value = noise.prefix(k, centre);
    let share = noise.prefix_share(kmax);
    let margin = 1.0e-12 + 1.0e-9 * share;
    (
        det::max(value - bound, -share) - margin,
        det::min(value + bound, share) + margin,
    )
}

/// The analytic range of `H'_L` over the whole cube, per level.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LevelBounds {
    lo: [f64; LEVELS],
    hi: [f64; LEVELS],
}

impl LevelBounds {
    /// The ranges of `field`: every channel at its full kept range.
    pub(crate) fn new(field: &CubeField) -> Self {
        let mut lo = [0.0; LEVELS];
        let mut hi = [0.0; LEVELS];
        for level in 0..=MAX_LOD_LEVEL {
            let share = |noise: &BandLimitedNoise3| noise.share(level);
            let (h_lo, h_hi) = combine(
                field,
                (-share(&field.continents), share(&field.continents)),
                (-share(&field.hills), share(&field.hills)),
                (-share(&field.mask), share(&field.mask)),
                (-share(&field.mountains), share(&field.mountains)),
                (-share(&field.detail), share(&field.detail)),
            );
            let (h_lo, h_hi) = with_impacts(
                field,
                (level, level),
                DVec3::ZERO,
                f64::INFINITY,
                (h_lo, h_hi),
            );
            let index = usize::from(level);
            // Every edge distance occurs somewhere.
            let (s_lo, s_hi) =
                field.edge_interval((level, level), (h_lo, h_hi), 0.0, f64::INFINITY);
            lo[index] = s_lo - ROUNDING_MARGIN;
            hi[index] = s_hi + ROUNDING_MARGIN;
        }
        Self { lo, hi }
    }

    /// The lowest `H'` of `level` anywhere (m).
    pub(crate) fn lo(&self, level: u8) -> f64 {
        self.lo[usize::from(level)]
    }

    /// The highest `H'` of `level` anywhere (m).
    pub(crate) fn hi(&self, level: u8) -> f64 {
        self.hi[usize::from(level)]
    }

    /// The lowest `H'` of any level.
    pub(crate) fn lowest(&self) -> f64 {
        self.lo.iter().copied().fold(f64::INFINITY, det::min)
    }

    /// The highest `H'` of any level.
    pub(crate) fn highest(&self) -> f64 {
        self.hi.iter().copied().fold(f64::NEG_INFINITY, det::max)
    }
}

/// `H` from the channel intervals (continents, hills, mask channel, ridged, detail).
fn combine(
    field: &CubeField,
    continents: Interval,
    hills: Interval,
    mask: Interval,
    ridged: Interval,
    detail: Interval,
) -> Interval {
    let m = (field.mask_value(mask.0), field.mask_value(mask.1));
    let mountains = if m.1 > 0.0 {
        let r_lo = det::max(0.5 * (ridged.0 + 1.0), 0.0);
        let r_hi = det::max(0.5 * (ridged.1 + 1.0), 0.0);
        (
            field.mountains_m * m.0 * r_lo * r_lo,
            field.mountains_m * m.1 * r_hi * r_hi,
        )
    } else {
        (0.0, 0.0)
    };
    let lo = field.continents_m * continents.0 - field.continent_offset_m
        + field.hills_m * hills.0
        + mountains.0
        + field.detail_m * detail.0;
    let hi = field.continents_m * continents.1 - field.continent_offset_m
        + field.hills_m * hills.1
        + mountains.1
        + field.detail_m * detail.1;
    (lo, hi)
}

/// The same monotone shaping and additive displacement as `CubeField::sample`.
fn with_impacts(
    field: &CubeField,
    levels: (u8, u8),
    centre: DVec3,
    radius: f64,
    (lo, hi): Interval,
) -> Interval {
    if field.dry_impacts {
        let (a, b) = field.craters.dry_interval(levels, centre, radius);
        (CubeField::dry_height(lo) + a, CubeField::dry_height(hi) + b)
    } else {
        let (a, b) = field.craters.interval(levels, centre, radius);
        (lo + a, hi + b)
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

/// The interval of the land-bridged surface `H'_l` over the chart rectangle `a × b` (m) of
/// `face`, for every level `l` in `levels` (inclusive, finest first): conservative, O(octaves).
pub(crate) fn surface_interval(
    field: &CubeField,
    frame: &CubeFrame,
    face: Face,
    levels: (u8, u8),
    a: [f64; 2],
    b: [f64; 2],
) -> Interval {
    let r = frame.half_edge();
    let clamp = |v: f64| det::clamp(v, -r, r);
    let (a0, a1) = (clamp(det::min(a[0], a[1])), clamp(det::max(a[0], a[1])));
    let (b0, b1) = (clamp(det::min(b[0], b[1])), clamp(det::max(b[0], b[1])));
    let (centre, _) = frame.column_point(face, 0.5 * (a0 + a1), 0.5 * (b0 + b1));
    let radius = 0.5 * ((a1 - a0) * (a1 - a0) + (b1 - b0) * (b1 - b0)).sqrt();
    let delta_lo = r - det::max(det::max(a0.abs(), a1.abs()), det::max(b0.abs(), b1.abs()));
    let delta_hi = r - det::max(min_abs(a0, a1), min_abs(b0, b1));
    let (fine, coarse) = levels;
    // Kept octave counts fall with the level: the coarsest level keeps the fewest.
    let kept = |noise: &BandLimitedNoise3| (noise.kept(coarse), noise.kept(fine));
    let interval = |noise: &BandLimitedNoise3, at: DVec3, radius: f64| {
        let (kmin, kmax) = kept(noise);
        channel_interval(noise, at, radius, kmin, kmax)
    };
    let continents = interval(&field.continents, centre, radius);
    let mask = interval(&field.mask, centre, radius);
    let detail = interval(&field.detail, centre, radius);
    let needs_ridged = field.mask_value(mask.1) > 0.0;
    let warped_kept = kept(&field.hills).1 > 0 || (needs_ridged && kept(&field.mountains).1 > 0);
    let (hills, ridged) = if warped_kept {
        let warped = field.warped(centre);
        let grown = warp_radius(field, radius);
        let hills = interval(&field.hills, warped, grown);
        let ridged = if needs_ridged {
            interval(&field.mountains, warped, grown)
        } else {
            (0.0, 0.0)
        };
        (hills, ridged)
    } else {
        ((0.0, 0.0), (0.0, 0.0))
    };
    let (h_lo, h_hi) = combine(field, continents, hills, mask, ridged, detail);
    let (h_lo, h_hi) = with_impacts(field, levels, centre, radius, (h_lo, h_hi));
    let (lo, hi) = field.edge_interval(levels, (h_lo, h_hi), delta_lo, delta_hi);
    (lo - ROUNDING_MARGIN, hi + ROUNDING_MARGIN)
}

/// Radius (m) around the warped centre that holds the warped images of every point within
/// `radius` m of the centre: the warp moves each axis by at most its amplitude and stretches
/// distances by at most `1 + amplitude · √3 · |∇n|`.
fn warp_radius(field: &CubeField, radius: f64) -> f64 {
    let octaves = field.warp.octaves.min(32);
    let mut weighted = 0.0;
    let mut total = 0.0;
    let mut amplitude = 1.0;
    let mut frequency = field.warp_frequency;
    for _ in 0..octaves {
        weighted += amplitude * OCTAVE_LIPSCHITZ * frequency;
        total += amplitude;
        amplitude *= 0.5;
        frequency *= 2.0;
    }
    let gradient = if total > 0.0 { weighted / total } else { 0.0 };
    let sqrt3 = 3.0_f64.sqrt();
    let stretch = 1.0 + field.warp_m * sqrt3 * gradient;
    det::min(radius * stretch, radius + 2.0 * sqrt3 * field.warp_m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cube::field::CubeHillsConfig;
    use crate::cube::shape::CubeShape;
    use cp_core::hash::Rng;
    use cp_core::noise::Fbm;

    #[test]
    fn octave_lipschitz_bound_holds_with_its_safety_factor() {
        // The measurement behind OCTAVE_LIPSCHITZ, on fewer points: the largest sampled gradient
        // times 1.5 stays below the constant.
        let one = Fbm::new(1, 2.0, 0.5);
        let mut rng = Rng::new(99, 7);
        let h = 1.0e-5;
        let mut largest: f64 = 0.0;
        for i in 0..200_000_u64 {
            let p = DVec3::new(
                rng.range_f64(-5000.0, 5000.0),
                rng.range_f64(-5000.0, 5000.0),
                rng.range_f64(-5000.0, 5000.0),
            );
            let f = |q: DVec3| one.sample3(i % 64, q);
            let g = DVec3::new(
                f(p + DVec3::X * h) - f(p - DVec3::X * h),
                f(p + DVec3::Y * h) - f(p - DVec3::Y * h),
                f(p + DVec3::Z * h) - f(p - DVec3::Z * h),
            ) / (2.0 * h);
            largest = det::max(largest, g.length());
        }
        assert!(largest > 3.0, "{largest}");
        assert!(1.5 * largest <= OCTAVE_LIPSCHITZ, "{largest}");
    }

    fn heimat() -> (CubeField, CubeFrame) {
        let frame = CubeFrame::new(&CubeShape {
            edge: 40_960,
            grid_offset: 1365,
            sea_level: 0.0,
        })
        .unwrap();
        (
            CubeField::new(14159, &CubeHillsConfig::default(), 0.0),
            frame,
        )
    }

    #[test]
    fn channel_intervals_hold_every_sample() {
        let (field, _) = heimat();
        let mut rng = Rng::new(8, 8);
        for noise in [
            &field.hills,
            &field.mountains,
            &field.continents,
            &field.detail,
        ] {
            for _ in 0..300 {
                let centre = DVec3::new(
                    rng.range_f64(-2.0e4, 2.0e4),
                    rng.range_f64(-2.0e4, 2.0e4),
                    20_480.0,
                );
                let radius = det::max(rng.range_f64(-50.0, 2000.0), 0.0);
                let (fine, coarse) = (rng.range_u32(0, 6) as u8, rng.range_u32(0, 11) as u8);
                let (fine, coarse) = (fine.min(coarse), fine.max(coarse));
                let (lo, hi) =
                    channel_interval(noise, centre, radius, noise.kept(coarse), noise.kept(fine));
                for _ in 0..40 {
                    let offset = DVec3::new(
                        rng.range_f64(-1.0, 1.0),
                        rng.range_f64(-1.0, 1.0),
                        rng.range_f64(-1.0, 1.0),
                    );
                    let p = centre + offset.normalize_or_zero() * radius * rng.f64();
                    let level = fine + rng.range_u32(0, u32::from(coarse - fine) + 1) as u8;
                    let value = noise.sample(level, p);
                    assert!(lo <= value && value <= hi, "{value} not in [{lo}, {hi}]");
                }
            }
        }
    }

    #[test]
    fn surface_intervals_and_level_bounds_hold_every_sample() {
        let (field, frame) = heimat();
        let bounds = LevelBounds::new(&field);
        let r = frame.half_edge();
        let mut rng = Rng::new(9, 9);
        let mut widths = 0.0;
        for i in 0..600 {
            let face = Face::ALL[i % 6];
            let level = rng.range_u32(0, 11) as u8;
            let size = f64::from(32_u32 << level);
            // Rectangles in the face, at edges and beyond them.
            let a0 = rng.range_f64(-r - 600.0, r + 200.0);
            let b0 = rng.range_f64(-r - 600.0, r + 200.0);
            let (a, b) = ([a0, a0 + size], [b0, b0 + size]);
            let (lo, hi) = surface_interval(&field, &frame, face, (level, level), a, b);
            widths += hi - lo;
            assert!(bounds.lo(level) <= lo + 1.0e-6 && hi <= bounds.hi(level) + 1.0e-6);
            for _ in 0..30 {
                let (x, y) = (rng.range_f64(a[0], a[1]), rng.range_f64(b[0], b[1]));
                let (p, delta) = frame.column_point(face, x, y);
                let value = field.surface(level, p, delta);
                assert!(lo <= value && value <= hi, "{value} not in [{lo}, {hi}]");
                assert!(bounds.lo(level) <= value && value <= bounds.hi(level));
            }
            // All levels from 0 to `level` at once (the subtree bound).
            let (lo, hi) = surface_interval(&field, &frame, face, (0, level), a, b);
            for _ in 0..30 {
                let (x, y) = (rng.range_f64(a[0], a[1]), rng.range_f64(b[0], b[1]));
                let (p, delta) = frame.column_point(face, x, y);
                let l = rng.range_u32(0, u32::from(level) + 1) as u8;
                let value = field.surface(l, p, delta);
                assert!(lo <= value && value <= hi, "{value} not in [{lo}, {hi}]");
            }
        }
        assert!(widths / 600.0 < 1500.0, "{}", widths / 600.0);
        // The analytic range at relief 1: about −74 m to +958 m (A).
        assert!((-75.0..-72.0).contains(&bounds.lo(0)), "{}", bounds.lo(0));
        assert!((955.0..960.0).contains(&bounds.hi(0)), "{}", bounds.hi(0));
        assert!(bounds.lowest() <= bounds.lo(5) && bounds.highest() >= bounds.hi(5));
    }
}
