//! The reference shell has one height even where three charts meet.
//! The ocean cut ends before the joint. The crest uses body coordinates.
use super::{
    field::{mix, patch_range},
    forms::{Interval, Query},
};
use cp_core::{
    det::{clamp, max, min},
    hash::hash_combine,
};

const SPINE: u64 = 0x5350_494e;
const PASS: u64 = 0x5041_5353;
const OUTCROP: u64 = 0x4f55_5443;
const SPUR: u64 = 0x5350_5552;

fn breadth(size: f64, a: f64) -> f64 {
    size * (0.25 + 1.25 * clamp(0.5 + 0.9 * a, 0., 1.))
}

fn exposure(a: f64, b: f64) -> f64 {
    clamp(1.35 + 2. * a + b, 0., 1.)
}

impl super::NoiseDef {
    pub(super) fn rim_profile(&self, seed: u64, p: cp_core::math::DVec3) -> (f64, f64) {
        let a = super::field::patch(hash_combine(seed, SPINE), self.fracture_m[0], p);
        let b = super::field::patch(hash_combine(seed, PASS), self.fracture_m[1], p);
        (breadth(self.crest_m, a), exposure(a, b))
    }
}

impl super::LandSource {
    // Sample exposure at the actual top of an outside column. A shared
    // edge projection alone would colour the whole wedge in straight bars.
    pub(super) fn edge_cap(
        &self,
        p: cp_core::math::DVec3,
        edge: cp_core::math::DVec3,
    ) -> crate::PaletteRole {
        let w = self.weights(edge);
        let mut best = 0.;
        let mut skin = super::Skin::default();
        for (f, v) in self.def.landforms.iter().zip(w) {
            if v > best {
                best = v;
                skin = f.skin;
            }
        }
        let seed = hash_combine(self.seed, OUTCROP);
        let [_, b, c] = self.def.noise.fracture_m;
        if super::field::patch(seed, b, p)
            + 0.4 * super::field::patch(hash_combine(seed, PASS), c, p)
            > 0.26
        {
            skin.rock
        } else {
            skin.top
        }
    }
}

impl Query<'_> {
    // Each chart has a pair of flooded basins separated by a winding
    // watershed. The slow channels are present at every level. Unlike a
    // uniform datum change this preserves the inland valley and lakes.
    fn basins(self, h: Interval) -> Interval {
        let n = &self.def.noise;
        if n.sea_depth_m == 0. {
            return h;
        }
        let f = self.foot;
        let r = self.radius;
        let d = f.delta(r);
        if d.1 <= 0. {
            return h;
        }
        let mut wet = Interval(0., 1.);
        // At an edge either projection must give the same uncut rock.
        // The global hull query can span all six charts.
        if let Some(i) = (0..3).find(|&i| f.lo[i] == f.hi[i] && f.lo[i].abs() == r) {
            let face = 2 * i + usize::from(f.lo[i] < 0.);
            let width = n.sea_width[face];
            if width == 0. {
                return h;
            }
            let axis = |k: usize| Interval(f.lo[k] / r, f.hi[k] / r);
            let mut u = axis((i + 1) % 3);
            let mut v = axis((i + 2) % 3);
            if width < 0. {
                std::mem::swap(&mut u, &mut v);
            }
            let c = self.channels;
            let x = |a, b, t| a + 0.16 * b + 0.10 * t;
            let x = Interval(x(u.0, v.0, c.select.0), x(u.1, v.1, c.select.1)).abs();
            let a = Interval(x.0 - 0.54, x.1 - 0.54).abs();
            let b = v.abs();
            // The distance from the centre line is nonnegative, so
            // squaring preserves the order of its endpoints.
            let weight = |a: f64, b: f64, phase: f64, edge: f64| {
                let x = a / width.abs();
                let y = b / 0.93;
                let t = clamp(0.5 + (1. - x * x - y * y + 0.36 * phase) / 0.6, 0., 1.);
                t * t * (3. - 2. * t) * clamp(12. * edge / r, 0., 1.)
            };
            wet = Interval(
                weight(a.1, b.1, c.phase.0, d.0),
                weight(a.0, b.0, c.phase.1, d.1),
            );
        }
        // Rock removal is monotone in height, antitone in wetness.
        // Submerged ranges still emerge as island chains.
        let bed = |z, w| z - w * max(0., 0.9 * z + n.sea_depth_m);
        Interval(bed(h.0, wet.1), bed(h.1, wet.0))
    }

    // Both distances and both blends are monotone. Fade the entire
    // continuous chart before applying the dry support floor. An exact
    // edge or corner thus has one value, regardless of incident face.
    pub(super) fn rolloff(self, h: Interval) -> Interval {
        let h = self.basins(h);
        let ridge = self.crest(self.shoulder(h));
        self.spurs(ridge)
    }

    // Broad mountain spurs beneath the fractured crest. Sample in body
    // space so the faces share a summit but their flanks can fall away
    // independently. Leave low passes between spurs and taper at corners.
    fn spurs(self, h: Interval) -> Interval {
        let n = &self.def.noise;
        let width = min(n.edge_m / 8., 16. * n.crest_m);
        let height = min(self.def.macro_form.mountains / 8., 0.45 * width);
        let f = self.foot;
        let d = f.delta(self.radius);
        if height == 0. || d.0 >= width {
            return h;
        }
        let field = patch_range(hash_combine(self.seed, SPUR), f64::from(n.base_m) / 8., f);
        let [a, b, c] = [0, 1, 2].map(|i| Interval(f.lo[i], f.hi[i]).abs());
        let taper = |x: f64| {
            let t = clamp(x / width, 0., 1.);
            t * t * (3. - 2. * t)
        };
        // The extra relief fades on high ground. The sum still increases
        // with the input height, the field and the distance from a corner.
        let rise = |h: f64, field: f64, edge: f64, corner: f64| {
            let lift = height * clamp(0.5 + field, 0., 1.) * taper(width - edge) * taper(corner);
            h + max(0., lift - 0.4 * max(0., h))
        };
        Interval(
            rise(h.0, field.0, d.1, self.radius - min(a.1, min(b.1, c.1))),
            rise(h.1, field.1, d.0, self.radius - min(a.0, min(b.0, c.0))),
        )
    }

    fn shoulder(self, h: Interval) -> Interval {
        let n = &self.def.noise;
        if n.edge_m == 0. {
            return h;
        }
        let r = self.radius;
        let fade = |d: f64| {
            let t = clamp(d / n.edge_m, 0., 1.);
            t * t * (3. - 2. * t)
        };
        let f = self.foot;
        let d = f.delta(r);
        if d.0 >= n.edge_m {
            return h;
        }
        let [a, b, c] = [0, 1, 2].map(|i| Interval(f.lo[i], f.hi[i]).abs());
        let [edge, corner] = n.edge_share;
        let factor = |e, k| mix(mix(corner, edge, fade(k)), 1., fade(e));
        let lo = factor(d.0, r - min(a.1, min(b.1, c.1)));
        let hi = factor(d.1, r - min(a.0, min(b.0, c.0)));
        Interval(
            h.0 * if h.0 < 0. { hi } else { lo },
            h.1 * if h.1 < 0. { lo } else { hi },
        )
    }

    fn crest(self, h: Interval) -> Interval {
        let n = &self.def.noise;
        let size = n.crest_m;
        let d = self.foot.delta(self.radius);
        if size == 0. || d.0 >= 16. * size {
            return h;
        }
        // Retain a fifth of the shoulder at the join and the full hills
        // inland. The convex blend also handles a submerged shoulder.
        let base = |h: f64, d: f64| {
            let x = clamp(d / (16. * size), 0., 1.);
            mix(max(0.15 * size, 0.2 * h), h, x * x * (3. - 2. * x))
        };
        let mut out = Interval(
            min(base(h.0, d.0), base(h.0, d.1)),
            max(base(h.1, d.0), base(h.1, d.1)),
        );
        if d.0 >= 1.5 * size {
            return out;
        }
        let channel =
            |stream, scale| patch_range(hash_combine(self.seed, stream), scale, self.foot);
        let a = channel(SPINE, n.fracture_m[0]);
        let b = channel(PASS, n.fracture_m[1]);
        // A 20 m ridge spans 10..60 m across the two faces. Low
        // saddles interrupt the crest. Each factor increases with its
        // channel and decreases with distance, so endpoints suffice.
        let lift = |a: f64, b: f64, d: f64| {
            let width = breadth(size, a);
            let height = size * (0.30 + 0.70 * clamp(0.5 + 0.85 * b, 0., 1.));
            let saddle = exposure(a, b);
            let t = clamp(1. - d / width, 0., 1.);
            height * saddle * t * t * (3. - 2. * t)
        };
        out.0 += lift(a.0, b.0, d.1);
        out.1 += lift(a.1, b.1, d.0);
        out
    }
}

#[test]
fn near_edge_has_broad_summits_and_low_passes_on_both_faces() {
    use super::trials::heimat;
    use cp_core::math::DVec3;

    // Along the +X/+Z join, one kilometre either side of the equator.
    // A peak must carry relief well past the narrow, fractured crest.
    let land = heimat();
    let r = land.frame.half_edge();
    let mut peaks = 0;
    let mut passes = 0;
    for i in -16..=16 {
        let p = DVec3::new(r, 64. * f64::from(i), r);
        let height = land.height(0, p);
        let flanks = [DVec3::X, DVec3::Z].map(|axis| land.height(0, p - 96. * axis));
        if height > 90. && flanks.into_iter().all(|h| h > 45.) {
            peaks += 1;
        }
        passes += usize::from(height < 32.);
    }
    assert!(
        peaks >= 2 && passes >= 2,
        "{peaks} summits, {passes} passes"
    );
}

#[test]
fn all_twelve_crests_have_passes_turf_and_outcrops() {
    use super::{field::Range, forms::Footprint, trials::heimat};
    use cp_core::math::DVec3;
    let land = heimat();
    let r = land.frame.half_edge();
    for axis in 0..3 {
        for signs in 0..4 {
            let mut passes = 0;
            let mut peaks = 0;
            let mut turf = 0;
            let mut rock = 0;
            for i in 0..512 {
                let mut p = DVec3::splat(r);
                for j in 0..2 {
                    if signs & (1 << j) != 0 {
                        p[(axis + 1 + j) % 3] = -r;
                    }
                }
                p[axis] = 80. * f64::from(i) + 40. - r;
                let q = Query {
                    def: &land.def,
                    plan: None,
                    seed: land.seed,
                    level: 0,
                    radius: r,
                    foot: Footprint::point(p),
                    channels: Range::FULL,
                };
                // Zero substrate leaves the 3 m turf floor at the joint.
                let h = q.crest(Interval(0., 0.)).0 - 3.;
                assert!((-1e-8..=20. + 1e-8).contains(&h));
                passes += usize::from(h < 0.5);
                peaks += usize::from(h > 18.);
                match land.edge_cap(p, p) {
                    crate::PaletteRole::Grass => turf += 1,
                    crate::PaletteRole::Stone
                    | crate::PaletteRole::Slate
                    | crate::PaletteRole::Limestone => rock += 1,
                    _ => {}
                }
                let mut other = p;
                let a = (axis + 1) % 3;
                other[a] -= 30. * p[a].signum();
                let side = Query {
                    foot: Footprint::point(other),
                    ..q
                };
                let mut opposite = other;
                opposite[axis] += 12.;
                let envelope = land.interval(
                    0,
                    0,
                    Footprint {
                        lo: p.min(opposite),
                        hi: p.max(opposite),
                    },
                );
                for point in [p, other, opposite] {
                    let y = land.height(0, point);
                    assert!(envelope.0 <= y && y <= envelope.1);
                }
                // At 30 m from the joint only the base blend remains.
                assert_eq!(
                    side.crest(Interval(15., 15.)).0,
                    3. + 12. * (30. / 320.) * (30. / 320.) * (3. - 2. * 30. / 320.)
                );
            }
            assert!(
                passes > 5 && peaks > 5 && rock > 30 && turf > 30,
                "{axis} {signs} {passes} {peaks} {rock} {turf}"
            );
        }
    }
}
