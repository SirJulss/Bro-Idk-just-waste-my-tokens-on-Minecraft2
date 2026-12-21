//! Drawn lattice and T3. The five samples can order work but cannot
//! certify a row. Even after subdivision only an interval may do that.
pub(super) mod support;
use super::{
    LandSource, Rim,
    forms::{Footprint, Interval},
};
use crate::region::cell_size;
use cp_core::det::{max, min};
use cp_core::face::Face;
use cp_core::math::DVec3;

#[derive(Default, Debug)]
pub(super) struct Estimate {
    pub row: i64,
    #[cfg(test)]
    pub half: i64,
    #[cfg(test)]
    pub samples: u32,
}

/// Two scan lines per face. The coordinates key each value, so a clipped
/// rectangle or a missing column cannot change any answer.
pub(super) struct Corners {
    rows: Vec<(DVec3, f64)>,
    first: i64,
}

impl Corners {
    pub fn new(first: i64, n: usize) -> Self {
        Self {
            first,
            rows: vec![(DVec3::NAN, 0.); 2 * (n + 1)],
        }
    }

    fn at(&mut self, x: i64, z: i64, p: DVec3, sample: impl FnOnce() -> f64) -> f64 {
        let i = 2 * (x - self.first) as usize + (z & 1) as usize;
        let entry = &mut self.rows[i];
        if entry.0 != p {
            *entry = (p, sample())
        }
        entry.1
    }
}

pub(super) fn guard<I: IntoIterator<Item = i64>>(
    likely: i64,
    upper: i64,
    split: impl FnOnce() -> I,
) -> i64 {
    if upper <= likely {
        return upper;
    }
    let mut best = i64::MIN;
    for row in split() {
        if row >= upper {
            return upper;
        }
        best = best.max(row);
    }
    best
}

impl LandSource {
    /// Body coordinate of a shared vertex plane. Mirror on L8+ as in L29.
    /// On wet bodies move the boundary between the last interior centre
    /// and first exterior centre to the datum, in all three axes. Move
    /// both sides of that joint, including any neighbouring land.
    #[must_use]
    pub fn plane(&self, l: u8, k: i64) -> f64 {
        let r = self.frame.half_edge_i();
        let o = self.frame.offset();
        let s = 1_i64 << l;
        let x = k * s - o;
        if (self.def.rim == Rim::Sea && l <= self.cube().root_level()) || self.covers(l) {
            if x - r >= -s / 2 && 2 * (x - r) < s {
                return r as f64;
            }
            if -x - r >= -s / 2 && 2 * (-x - r) < s {
                return -r as f64;
            }
        }
        let shift = if self.mirrors_planes() && l >= 8 && self.covers(l) && x <= -r {
            (2 * o).rem_euclid(s)
        } else {
            0
        };
        (x + shift) as f64
    }

    pub(super) fn altitude(&self, l: u8, face: Face, k: i64) -> f64 {
        let p = if face.is_negative() {
            -self.plane(l, -k)
        } else {
            self.plane(l, k)
        };
        p - self.frame.half_edge()
    }

    /// Outward row rounding in the actual mesh, including a moved joint.
    pub(super) fn row(&self, l: u8, face: Face, h: f64, up: bool) -> i64 {
        let mut k = ((self.frame.reference(face) as f64 + h) / cell_size(l)).floor() as i64;
        while self.altitude(l, face, k) > h {
            k -= 1
        }
        while self.altitude(l, face, k + 1) <= h {
            k += 1
        }
        k + i64::from(up && self.altitude(l, face, k) < h)
    }

    /// All L0 column centres inside the drawn cell, including partial
    /// blocks at both ends. The anchor map is monotone on each tangent.
    pub(super) fn foot(&self, l: u8, face: Face, x: i64, z: i64) -> Footprint {
        let [a, b] = [x, z].map(|i| {
            let Interval(lo, hi) = self.clipped(l, i);
            if lo == hi {
                (lo, hi)
            } else {
                (lo + 0.5, hi - 0.5)
            }
        });
        let point = |u, v| self.frame.column_point(face, u, v).0;
        Footprint {
            lo: point(a.0, b.0),
            hi: point(a.1, b.1),
        }
    }

    pub(super) fn covered_row(
        &self,
        l: u8,
        face: Face,
        f: Footprint,
        cache: Option<(&mut Corners, i64, i64)>,
    ) -> i64 {
        self.estimate_inner::<false>(l, face, f, cache).row
    }

    // The full-face scan measures the half-spread heuristic independently
    // of the guard, even for cells whose answer is already certain.
    #[cfg(test)]
    pub(super) fn estimate(
        &self,
        l: u8,
        face: Face,
        f: Footprint,
        cache: Option<(&mut Corners, i64, i64)>,
    ) -> Estimate {
        self.estimate_inner::<true>(l, face, f, cache)
    }

    fn estimate_inner<const MEASURE: bool>(
        &self,
        l: u8,
        face: Face,
        f: Footprint,
        mut cache: Option<(&mut Corners, i64, i64)>,
    ) -> Estimate {
        // Even a covered dry column needs K2 at its own scale. The
        // reference for support is the centre of the drawn footprint.
        let support = if self.def.rim == Rim::Dry {
            let centre = Footprint::point((f.lo + f.hi) * 0.5);
            min(
                0.,
                1.5 * cell_size(l) - centre.delta(self.frame.half_edge()).0,
            )
        } else {
            f64::NEG_INFINITY
        };
        let row = |h| self.row(l, face, max(h, support), true);
        if !self.def.needs_noise() && self.def.rounds.is_empty() {
            let top = row(self.interval(0, 0, f).1 - 1e-7);
            return Estimate {
                row: top,
                #[cfg(test)]
                half: top,
                #[cfg(test)]
                samples: 0,
            };
        }
        let [a, b] = [face.u_axis(), face.v_axis()];
        let Interval(low, high) = self.interval(0, 0, f);
        let upper = row(high);
        let previous = self.altitude(l, face, upper - 1);
        // On resolved ridges an overestimate of the spread can hide
        // a loose upper bound. Spend the same single subdivision there
        // even if the heuristic agrees. A fading ridge can still span
        // several rows, including on the highest covered levels.
        // The extra erosion in grass is below L4. A coarse probe can
        // miss it even on a gentle slope. Use the same single split for
        // ambiguous rows when the L0 interval is half a cell wide.
        let detailed = l <= 4 && self.def.noise.tread_m > 0.;
        // A single row here decides between blue water and a dry,
        // potentially 512 m high shelf. Use the same one split as on
        // cliffs if the coarse interval straddles the shore.
        let shore = l >= 6 && self.def.noise.sea_depth_m > 0. && low <= 0. && high > 0.;
        let wide = shore || high - low > cell_size(l) * if detailed { 0.5 } else { 1. };
        let certain = || Estimate {
            row: upper,
            #[cfg(test)]
            half: upper,
            #[cfg(test)]
            samples: 0,
        };
        // Even a split must cover the low end of the interval. Any single
        // probe above the preceding plane also suffices to decide the
        // branch of the guard: max + half-spread can only be greater.
        if !MEASURE && max(low, support) > previous {
            return certain();
        }
        // Report the equivalent fine knot-grid cost for comparison with
        // the original trial. Full intervals can share work across knots.
        let cost = |foot: Footprint| {
            if !MEASURE {
                return 0;
            }
            let lo = self.anchor(0, foot.lo);
            let hi = self.anchor(0, foot.hi);
            let span = |i: usize| {
                if lo[i] == hi[i] {
                    1
                } else {
                    let shortest = f64::from(self.def.noise.base_m) / 8.;
                    1 + ((hi[i] / shortest).ceil() - (lo[i] / shortest).floor()) as u32
                }
            };
            span(a) * span(b)
        };
        let mut samples = cost(f);
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for i in [4, 0, 1, 2, 3] {
            if wide && !MEASURE {
                break;
            }
            let mut p = f.lo;
            if i == 4 {
                p = (f.lo + f.hi) * 0.5
            } else {
                for (j, axis) in [a, b].into_iter().enumerate() {
                    p[axis] = if i & (1 << j) == 0 {
                        f.lo[axis] - 0.5
                    } else {
                        f.hi[axis] + 0.5
                    };
                }
            }
            let mut probe = || {
                samples += 1;
                self.evaluate(l, p, p, self.channels(l, p), true)
            };
            let h = if i < 4
                && let Some((memo, x, z)) = &mut cache
            {
                memo.at(*x + (i & 1), *z + (i >> 1), p, probe)
            } else {
                probe()
            };
            if !MEASURE && h > previous {
                return certain();
            }
            lo = min(lo, h);
            hi = max(hi, h);
        }
        let half = if wide && !MEASURE {
            upper
        } else {
            row(hi + 0.5 * (hi - lo))
        };
        let counter = &mut samples;
        let top = guard(if wide { upper - 1 } else { half }, upper, move || {
            let mid = (f.lo + f.hi) * 0.5;
            (0..4).map(move |i| {
                let mut part = f;
                for (j, axis) in [a, b].into_iter().enumerate() {
                    if f.lo[axis] == f.hi[axis] {
                        continue;
                    }
                    let cut = mid[axis].floor();
                    if i & (1 << j) == 0 {
                        part.hi[axis] = cut - 0.5
                    } else {
                        part.lo[axis] = cut + 0.5
                    }
                }
                // Tight leaves at the first covered level. When at most
                // two blocks meet along either tangent, all L0 anchors
                // occur at corners. So does the largest dry-edge floor.
                let width = f64::from(self.def.grid.width);
                let block = |v: f64| ((v + self.frame.offset() as f64) / width).floor();
                if l <= 4
                    && !self.def.noise.varies_after_snap()
                    && high - low > 2. * cell_size(l)
                    && [a, b]
                        .iter()
                        .all(|&j| block(part.hi[j]) - block(part.lo[j]) <= 1.)
                {
                    let mut high = f64::NEG_INFINITY;
                    for x in [part.lo[a], part.hi[a]] {
                        for y in [part.lo[b], part.hi[b]] {
                            let mut p = part.lo;
                            p[a] = x;
                            p[b] = y;
                            high = max(high, self.height(0, p));
                        }
                    }
                    *counter += 4;
                    return row(high);
                }
                *counter += cost(part);
                row(self.interval(0, 0, part).1)
            })
        });
        Estimate {
            row: top,
            #[cfg(test)]
            half,
            #[cfg(test)]
            samples,
        }
    }
}

#[test]
fn short_circuit_matches_the_full_five_probe_decision() {
    use super::trials;
    for src in [
        trials::heimat().render_cover(),
        trials::kiesel().render_cover(),
    ] {
        for l in 4..=9 {
            for face in Face::ALL {
                let mut corners = Corners::new(-4, 8);
                for z in -2..2 {
                    for x in -4..4 {
                        let f = src.foot(l, face, x, z);
                        if f.lo == f.hi {
                            continue;
                        }
                        assert_eq!(
                            src.covered_row(l, face, f, Some((&mut corners, x, z))),
                            src.estimate(l, face, f, None).row,
                            "{face:?} L{l} ({x}, {z})"
                        );
                    }
                }
            }
        }
    }
}
