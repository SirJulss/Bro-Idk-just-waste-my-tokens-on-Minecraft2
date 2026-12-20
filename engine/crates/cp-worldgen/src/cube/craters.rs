//! Impact craters of an airless body: bowls with raised rims, scattered in 3D around the points
//! of the reference cube, so that no seam follows an edge.
//!
//! Each size has a grid of cubic cells. The original, sea-filled terrain cuts 3D bowls
//! anywhere in those cells. Dry impacts and their fragments lie on the reference shell.
//! Both use 3D distance across faces. Within a size the deepest bowl and highest rim count,
//! bounding the relief however many craters overlap. The sizes add up.

use cp_core::det;
use cp_core::face::Face;
use cp_core::hash::{hash_combine, hash_ivec3, mix64};
use cp_core::math::{DVec3, IVec3};

use super::bounds::Interval;
use crate::region::cell_size;

/// Largest rim radius of each size (m); the smallest is [`SMALLEST`] of it.
const SIZES: [f64; 4] = [460.0, 180.0, 72.0, 28.0];
const SMALLEST: f64 = 0.55;
/// Depth of the bowl below the rim's foot as a share of the rim radius: large craters are
/// shallower. Together at most 82 m, which a small body's root set holds.
const DEPTH: [f64; 4] = [0.08, 0.14, 0.2, 0.2];
/// Height of the rim as a share of the rim radius.
const RIM: f64 = 0.045;
/// The rim's outer slope ends at this many rim radii.
const REACH: f64 = 1.75;
/// Share of the cells that hold a crater.
const FILLED: f64 = 0.85;
/// A level keeps the sizes whose largest radius spans at least this many of its cells.
const KEPT_CELLS: f64 = 5.0;
/// An interval visits at most this many cells per axis; wider footprints take the full range.
const VISITED: i32 = 4;

const SALT: u64 = 0x4355_4245_4352_0017;

/// One dry impact. Its two profiles (metres) combine independently within a size class.
#[derive(Clone, Copy)]
struct Impact {
    size: usize,
    radius: f64,
    fresh: bool,
}

const FLOOR: f64 = 0.45;
const FRESH_RIM: f64 = 0.067;
const EJECTA: f64 = 1.55;

impl Impact {
    /// A size fades as its radius approaches two samples. The same weight applies to the
    /// entire size, so the extrema of overlapping bowls and rims stay in the same order.
    fn weight(size: usize, level: u8) -> f64 {
        det::clamp((SIZES[size] / cell_size(level) - 2.0) * 0.25, 0.0, 1.0)
    }

    /// The bowl decreases to its floor, then only rises. The rim only turns at x = 1.
    /// Keep these extrema in sync with `range`.
    fn profile(self, x: f64) -> (f64, f64) {
        let depth = DEPTH[self.size] * self.radius * if self.fresh { 1.0 } else { 0.72 };
        let rim = self.radius * if self.fresh { FRESH_RIM } else { 0.029 };
        if x >= 1.0 {
            let t = det::max(0.0, (REACH - x) / (REACH - 1.0));
            return (0.0, rim * t * t * if self.fresh { t } else { 1.0 });
        }
        if x <= FLOOR {
            let peak = if self.size == 0 && self.radius >= 240.0 {
                0.68 * det::max(0.0, 1.0 - x / 0.24)
            } else {
                0.0
            };
            return (-depth * (1.0 - peak), 0.0);
        }
        let t = (x - FLOOR) / (1.0 - FLOOR);
        let steps = [4.0, 3.0, 2.0, 1.0][self.size];
        let band = t * steps;
        let stair = (band.floor() + det::clamp((band.fract() - 0.26) / 0.48, 0.0, 1.0)) / steps;
        // Erosion softens both the scarps and the lip. Leave a slight slope on each bench.
        let rise = t + (stair - t) * if self.fresh { 0.90 } else { 0.40 };
        let lip = if self.fresh { t * t * t * t } else { t * t };
        (-depth * (1.0 - rise), rim * lip)
    }

    fn range(self, near: f64, far: f64) -> (Interval, Interval) {
        let (a, b) = (self.profile(near), self.profile(far));
        let low = self.profile(det::clamp(FLOOR, near, far)).0;
        let high = self.profile(det::clamp(1.0, near, far)).1;
        ((low, det::max(a.0, b.0)), (det::min(a.1, b.1), high))
    }
}

/// Dry relief and exposed bedrock at a reference-cube point.
#[derive(Clone, Copy, Default)]
pub(crate) struct Relief {
    pub(crate) height: f64,
    pub(crate) rock: bool,
    pub(crate) boulder: bool,
}

/// The craters of one body.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Craters {
    seed: u64,
    /// Factor on depth and rim, 0 for none.
    scale: f64,
}

/// Height (shares of the rim radius, before the factor) at `x` rim radii from the centre of a bowl
/// with the depth share `depth`:
/// `(bowl ≤ 0, rim ≥ 0)`. The bowl rises and the rim falls with `x` beyond 1; inside, the rim's
/// share follows the bowl's wall.
fn profile(depth: f64, x: f64) -> (f64, f64) {
    if x < 1.0 {
        let wall = x * x;
        // A flat floor in the middle, as in the larger craters of the Moon.
        (
            -depth * det::min(1.0, 1.25 * (1.0 - wall)),
            RIM * wall * wall,
        )
    } else if x < REACH {
        let t = (REACH - x) / (REACH - 1.0);
        (0.0, RIM * t * t)
    } else {
        (0.0, 0.0)
    }
}

impl Craters {
    pub(crate) fn new(seed: u64, scale: f64) -> Self {
        Self {
            seed: hash_combine(seed, SALT),
            scale,
        }
    }

    fn kept(level: u8, size: f64) -> bool {
        size >= KEPT_CELLS * cell_size(level)
    }

    /// Calls `each` with the centre and the rim radius of every crater of `size` (its index `i`)
    /// in the cells that the box of half side `reach` around `p` touches.
    fn visit(&self, i: usize, p: DVec3, reach: f64, mut each: impl FnMut(DVec3, f64)) {
        let size = SIZES[i];
        let side = 2.0 * REACH * size;
        let cell = |v: f64| (v / side).floor() as i32;
        let (lo, hi) = (p - DVec3::splat(reach), p + DVec3::splat(reach));
        let seed = hash_combine(self.seed, i as u64);
        for z in cell(lo.z)..=cell(hi.z) {
            for y in cell(lo.y)..=cell(hi.y) {
                for x in cell(lo.x)..=cell(hi.x) {
                    let hash = hash_ivec3(seed, IVec3::new(x, y, z));
                    let unit = |k: u64| (mix64(hash ^ k) >> 11) as f64 / (1_u64 << 53) as f64;
                    if unit(1) >= FILLED {
                        continue;
                    }
                    let centre = DVec3::new(
                        (f64::from(x) + unit(2)) * side,
                        (f64::from(y) + unit(3)) * side,
                        (f64::from(z) + unit(4)) * side,
                    );
                    // More small ones than large ones.
                    let u = unit(5);
                    each(centre, size * (SMALLEST + (1.0 - SMALLEST) * u * u));
                }
            }
        }
    }

    /// Visit just the 3D cells cut by the reference shell, including neighbouring faces
    /// within reach. Each cut can host a primary followed by two fragments. Their offsets
    /// plus reach fit inside the primary's search box (1.1 + 0.36 * 1.75 < 1.75).
    fn impacts(&self, i: usize, p: DVec3, extent: f64, mut each: impl FnMut(Impact, f64)) {
        let half = det::max(p.x.abs(), det::max(p.y.abs(), p.z.abs()));
        let reach = REACH * SIZES[i] + extent;
        let side = 2.0 * REACH * SIZES[i];
        let cell = |v: f64| (v / side).floor() as i32;
        for face in Face::ALL {
            let plane = if face.is_negative() { -half } else { half };
            let (n, u, v) = (face.axis(), face.u_axis(), face.v_axis());
            if (plane - p[n]).abs() > reach {
                continue;
            }
            let seed = hash_combine(self.seed, (6 * i + face.index()) as u64);
            let mut key = IVec3::ZERO;
            key[n] = cell(plane);
            for b in cell(p[v] - reach)..=cell(p[v] + reach) {
                key[v] = b;
                for a in cell(p[u] - reach)..=cell(p[u] + reach) {
                    key[u] = a;
                    let hash = hash_ivec3(seed, key);
                    if hash & 1 == 0 {
                        continue;
                    }
                    let fresh = hash & 14 < 6;
                    let unit = |shift: u32| ((hash >> shift) & 0xffff) as f64 / 65536.0;
                    let x = (f64::from(a) + unit(8)) * side;
                    let y = (f64::from(b) + unit(24)) * side;
                    let r = SIZES[i] * (SMALLEST + (1.0 - SMALLEST) * unit(40) * unit(40));
                    let mut cut = |x: f64, y: f64, radius: f64| {
                        if x.abs() > half || y.abs() > half {
                            return;
                        }
                        let mut at = DVec3::ZERO;
                        at[n] = plane;
                        at[u] = x;
                        at[v] = y;
                        let d2 = (p - at).length_squared();
                        let limit = radius * REACH + extent;
                        if d2 <= limit * limit {
                            each(
                                Impact {
                                    size: i,
                                    radius,
                                    fresh,
                                },
                                d2.sqrt(),
                            );
                        }
                    };
                    cut(x, y, r);
                    if hash & 16 != 0 {
                        let bits = mix64(hash);
                        let dx = ((bits & 255) as f64 / 127.5 - 1.0) * r;
                        let dy = (((bits >> 8) & 255) as f64 / 127.5 - 1.0) * r;
                        cut(x + dx * 1.1, y + dy * 1.1, r * 0.36);
                        cut(x - dx, y - dy, r * 0.24);
                    }
                }
            }
        }
    }

    /// Covered columns take fine crest probes but must not magnify a single block into
    /// a 16–64 m rise. These probes use only the relief of the impacts themselves.
    pub(crate) fn dry_sample(&self, level: u8, p: DVec3, blocks: bool) -> Relief {
        let mut sample = Relief::default();
        for i in 0..SIZES.len() {
            let weight = Impact::weight(i, level);
            if weight == 0.0 {
                break;
            }
            let (mut bowl, mut rim) = (0.0, 0.0);
            self.impacts(i, p, 0.0, |impact, distance| {
                let x = distance / impact.radius;
                let (b, r) = impact.profile(x);
                bowl = det::min(bowl, b);
                rim = det::max(rim, r);
                sample.rock |= x <= FLOOR && impact.radius >= cell_size(level) * 2.0;
            });
            sample.height += weight * (bowl + rim);
        }
        let block = if blocks {
            self.boulders(level, p, |anchor| {
                (0..SIZES.len()).any(|i| {
                    let mut fresh = false;
                    self.impacts(i, anchor, 0.0, |impact, distance| {
                        fresh |=
                            impact.fresh && (0.9..EJECTA).contains(&(distance / impact.radius));
                    });
                    fresh
                })
            })
        } else {
            0.0
        };
        sample.boulder = block >= 0.5;
        sample.height = self.scale * sample.height + block;
        sample
    }

    /// A block and sometimes two chips per 16 m patch. The patch and its footprints are
    /// fixed in body metres. Integrate their area over 2 m and 4 m cells, so small pieces
    /// subside into the ground. All columns are solid down to the local substrate.
    fn boulders(&self, level: u8, p: DVec3, ejecta: impl FnOnce(DVec3) -> bool) -> f64 {
        if level > 2 {
            return 0.0;
        }
        let face = Face::from_dominant_axis(p);
        let (a, b) = (p[face.u_axis()], p[face.v_axis()]);
        let patch = p.floor().as_ivec3() >> 4;
        let hash = hash_ivec3(self.seed, patch);
        if hash & 31 >= 26 {
            return 0.0;
        }
        let cell = cell_size(level);
        let offset =
            |v: f64, shift: u32| v - (v / 16.0).floor() * 16.0 - 6.0 - ((hash >> shift) & 3) as f64;
        let (x, y) = (offset(a, 5), offset(b, 7));
        let width = 1.0 + ((hash >> 9) & 3) as f64;
        let overlap = |v: f64, width: f64| {
            det::max(
                0.0,
                det::min(v + 0.5 * cell, width) - det::max(v - 0.5 * cell, 0.0),
            )
        };
        let block = |x: f64, y: f64, w: f64| overlap(x, w) * overlap(y, w) * w;
        let mut volume = block(x, y, width);
        if hash & 2048 != 0 {
            let (u, v) = if hash & 4096 == 0 { (x, y) } else { (y, x) };
            volume += block(u + 4.0, v - 1.0, 2.0) + block(u - 1.0, v + 3.0, 1.0);
        }
        if volume == 0.0 {
            return 0.0;
        }
        // Decide for the whole group at a common anchor, including across chunk and
        // LOD boundaries. Only patches that actually intersect a block need this query.
        let mut anchor = patch.as_dvec3() * 16.0 + DVec3::splat(8.0);
        anchor[face.axis()] = p[face.axis()];
        let edge = det::max(anchor[face.u_axis()].abs(), anchor[face.v_axis()].abs());
        if edge + 8.0 > p[face.axis()].abs() || (hash & 31 >= 2 && !ejecta(anchor)) {
            return 0.0;
        }
        volume / (cell * cell) * [1.0, 0.75, 0.375][usize::from(level)]
    }

    /// Bounds for a single face footprint, including any fades between the two levels.
    pub(crate) fn dry_interval(
        &self,
        (fine, coarse): (u8, u8),
        centre: DVec3,
        radius: f64,
    ) -> Interval {
        if radius == 0.0 && fine == coarse {
            let h = self.dry_sample(fine, centre, true).height;
            return (h, h);
        }
        let (mut lo, mut hi) = (0.0, 0.0);
        for (i, &size) in SIZES.iter().enumerate() {
            let max = Impact::weight(i, fine);
            if max == 0.0 {
                break;
            }
            let min = Impact::weight(i, coarse);
            let (mut bowl, mut rim) = ((0.0, 0.0), (0.0, 0.0));
            if radius > f64::from(VISITED - 2) * REACH * size {
                bowl.0 = -DEPTH[i] * size;
                rim.1 = FRESH_RIM * size;
            } else {
                self.impacts(i, centre, radius, |impact, distance| {
                    let near = det::max(0.0, distance - radius) / impact.radius;
                    let far = (distance + radius) / impact.radius;
                    let (b, r) = impact.range(near, far);
                    bowl = (det::min(bowl.0, b.0), det::min(bowl.1, b.1));
                    rim = (det::max(rim.0, r.0), det::max(rim.1, r.1));
                });
            }
            let (a, b) = (bowl.0 + rim.0, bowl.1 + rim.1);
            lo += det::min(min * a, max * a);
            hi += det::max(min * b, max * b);
        }
        let rocks = [4.0, 3.0, 1.5]
            .get(usize::from(fine))
            .copied()
            .unwrap_or(0.0);
        (self.scale * lo, self.scale * hi + rocks)
    }

    /// What the craters add to the height of `level` at the reference-cube point `p` (m).
    pub(crate) fn height(&self, level: u8, p: DVec3) -> f64 {
        if self.scale <= 0.0 {
            return 0.0;
        }
        let mut sum = 0.0;
        for (i, &size) in SIZES.iter().enumerate() {
            if !Self::kept(level, size) {
                continue;
            }
            let (mut bowl, mut rim) = (0.0, 0.0);
            self.visit(i, p, REACH * size, |centre, radius| {
                let (b, r) = profile(DEPTH[i], (p - centre).length() / radius);
                bowl = det::min(bowl, b * radius);
                rim = det::max(rim, r * radius);
            });
            sum += bowl + rim;
        }
        self.scale * sum
    }

    /// How high the rims stand that can pass unseen between probes `spacing` m apart, if any
    /// crater lies within `radius` m of `centre`.
    pub(crate) fn hidden_rim(&self, centre: DVec3, radius: f64, spacing: f64) -> f64 {
        if self.scale <= 0.0 {
            return 0.0;
        }
        let mut sum = 0.0;
        for (i, &size) in SIZES.iter().enumerate() {
            // The top of a rim is about a third of its radius wide.
            if size * 0.33 >= spacing {
                continue;
            }
            let mut near = false;
            self.visit(i, centre, REACH * size + radius, |at, r| {
                near |= ((centre - at).length() - r).abs() <= radius;
            });
            if near {
                sum += RIM * size;
            }
        }
        self.scale * sum
    }

    /// The interval of [`Self::height`] over every point within `radius` m of `centre` and every
    /// level from `fine` to `coarse`.
    pub(crate) fn interval(&self, levels: (u8, u8), centre: DVec3, radius: f64) -> Interval {
        if self.scale <= 0.0 {
            return (0.0, 0.0);
        }
        let (fine, coarse) = levels;
        let (mut lo, mut hi) = (0.0, 0.0);
        for (i, &size) in SIZES.iter().enumerate() {
            if !Self::kept(fine, size) {
                continue;
            }
            let reach = REACH * size + radius;
            let (mut low, mut floor, mut high) = (0.0, f64::NEG_INFINITY, 0.0);
            if 2.0 * reach > f64::from(VISITED - 1) * 2.0 * REACH * size {
                (low, high) = (-DEPTH[i] * size, RIM * size);
            } else {
                self.visit(i, centre, reach, |at, r| {
                    let distance = (centre - at).length();
                    let near = det::max(0.0, distance - radius) / r;
                    let far = (distance + radius) / r;
                    low = det::min(low, profile(DEPTH[i], near).0 * r);
                    // The bowl of this crater is at least this deep everywhere.
                    floor = det::max(floor, -profile(DEPTH[i], far).0 * r);
                    let rim = if near <= 1.0 && far >= 1.0 {
                        RIM
                    } else {
                        det::max(profile(DEPTH[i], near).1, profile(DEPTH[i], far).1)
                    };
                    high = det::max(high, rim * r);
                });
                // Rims stand on top of the shallowest bowl.
                high -= det::max(floor, 0.0);
            }
            // A coarser level may drop this size altogether.
            if Self::kept(coarse, size) {
                lo += low;
                hi += high;
            } else {
                lo += det::min(low, 0.0);
                hi += det::max(high, 0.0);
            }
        }
        (self.scale * lo, self.scale * hi)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_core::hash::Rng;

    #[test]
    fn large_dry_impacts_have_a_peak_benches_and_a_worn_variant() {
        let fresh = Impact {
            size: 0,
            radius: 400.0,
            fresh: true,
        };
        let old = Impact {
            fresh: false,
            ..fresh
        };
        let h = |x| fresh.profile(x).0;
        assert!(h(0.0) - h(0.35) > 15.0);
        assert_eq!(h(0.35), h(0.45));
        assert!(h(0.55) - h(0.45) > 4.0);
        assert!(h(0.61) - h(0.59) < 0.5);
        assert!(fresh.profile(1.0).1 > 2.0 * old.profile(1.0).1);
        assert!(old.profile(0.35).0 > h(0.35));
    }

    #[test]
    fn block_groups_are_denser_on_fresh_rims_and_subside_with_cell_area() {
        let craters = Craters::new(14159, 1.0);
        let mut counts = [0; 5];
        let mut sparse = 0;
        let mut volume = [0.0; 4];
        for level in 0..=3 {
            let step = 1 << level;
            let cell = cell_size(level);
            for a in (0..256).step_by(step) {
                for b in (0..256).step_by(step) {
                    let p = DVec3::new(a as f64 + cell * 0.5, b as f64 + cell * 0.5, 2750.0);
                    let h = craters.boulders(level, p, |_| true);
                    volume[usize::from(level)] += h * cell * cell;
                    if level == 0 {
                        assert_eq!(h, h.floor());
                        counts[h as usize] += 1;
                        sparse += usize::from(craters.boulders(level, p, |_| false) > 0.0);
                    }
                }
            }
        }
        assert!(counts.iter().all(|&n| n > 0));
        assert!(sparse > 0 && sparse * 5 < counts[1..].iter().sum::<usize>());
        assert_eq!(volume[1], volume[0] * 0.75);
        assert_eq!(volume[2], volume[0] * 0.375);
        assert_eq!(volume[3], 0.0);
    }

    #[test]
    fn dry_intervals_cover_the_extrema_and_all_lod_fades() {
        let craters = Craters::new(7, 1.0);
        let mut rng = Rng::new(51, 2);
        for i in 0..5000 {
            let p = DVec3::new(
                rng.range_f64(-2750.0, 2750.0),
                rng.range_f64(-2750.0, 2750.0),
                2750.0,
            );
            let radius = if i % 4 == 0 {
                0.0
            } else {
                det::exp(rng.range_f64(-1.0, 8.0))
            };
            let fine = rng.range_u32(0, 6) as u8;
            let coarse = rng.range_u32(u32::from(fine), 9) as u8;
            let (lo, hi) = craters.dry_interval((fine, coarse), p, radius);
            for level in fine..=coarse {
                for step in [DVec3::ZERO, DVec3::X, DVec3::NEG_Y] {
                    let q = p + radius * step;
                    if q.x.abs() > 2750.0 || q.y.abs() > 2750.0 {
                        continue;
                    }
                    let h = craters.dry_sample(level, q, true).height;
                    assert!(lo - 1e-9 <= h && h <= hi + 1e-9, "{h} outside {lo}..{hi}");
                    if fine == coarse && radius == 0.0 {
                        assert!(hi - lo < 1e-8);
                    }
                }
            }
        }
    }

    #[test]
    fn craters_stay_in_their_interval_and_have_bowls_and_rims() {
        let craters = Craters::new(7, 1.0);
        let mut rng = Rng::new(3, 3);
        let half = 2750.0;
        let (mut lowest, mut highest): (f64, f64) = (0.0, 0.0);
        for _ in 0..4000 {
            let centre = DVec3::new(rng.range_f64(-half, half), rng.range_f64(-half, half), half);
            let radius = det::exp(rng.range_f64(0.0, 8.0));
            let (fine, coarse) = (rng.range_u32(0, 5) as u8, rng.range_u32(0, 9) as u8);
            let levels = (fine.min(coarse), fine.max(coarse));
            let (lo, hi) = craters.interval(levels, centre, radius);
            for _ in 0..8 {
                let step = DVec3::new(
                    rng.range_f64(-1.0, 1.0),
                    rng.range_f64(-1.0, 1.0),
                    rng.range_f64(-1.0, 1.0),
                );
                let p = centre + step * (radius / det::max(step.length(), 1.0));
                let level = rng.range_u32(u32::from(levels.0), u32::from(levels.1) + 1) as u8;
                let h = craters.height(level, p);
                assert!(
                    lo - 1e-9 <= h && h <= hi + 1e-9,
                    "{h} not in [{lo}, {hi}], level {level}, radius {radius}"
                );
                lowest = det::min(lowest, h);
                highest = det::max(highest, h);
            }
        }
        assert!(lowest < -35.0 && highest > 8.0, "{lowest} {highest}");
    }

    #[test]
    fn craters_have_no_cliffs_and_none_means_zero() {
        let craters = Craters::new(11, 1.0);
        let mut last = craters.height(0, DVec3::new(-2750.0, 300.0, 2750.0));
        for i in 1..=5500 {
            let p = DVec3::new(-2750.0 + f64::from(i), 300.0, 2750.0);
            let h = craters.height(0, p);
            assert!((h - last).abs() < 1.6, "a step of {} at {i}", h - last);
            last = h;
        }
        let none = Craters::new(11, 0.0);
        assert_eq!(none.height(0, DVec3::ONE), 0.0);
        assert_eq!(none.interval((0, 9), DVec3::ONE, 1e4), (0.0, 0.0));
    }
}
