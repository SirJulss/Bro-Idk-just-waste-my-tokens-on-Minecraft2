//! Scalar forms. Positions are body metres, heights relative to the reference cube.
use super::{
    LandDef,
    field::{Channels, Range, fracture, mix},
    selection::corners,
};
use crate::region::cell_size;
use cp_core::coords::MAX_LOD_LEVEL;
use cp_core::det::{clamp, max, min};
use cp_core::hash::{hash_combine, hash_ivec3};
use cp_core::math::DVec3;

#[derive(Clone, Copy, Debug)]
pub(super) struct Interval(pub f64, pub f64);
impl Interval {
    pub fn include(&mut self, v: f64) {
        self.0 = min(self.0, v);
        self.1 = max(self.1, v);
    }
    pub fn abs(self) -> Self {
        Self(
            if self.0 <= 0. && self.1 >= 0. {
                0.
            } else {
                min(self.0.abs(), self.1.abs())
            },
            max(self.0.abs(), self.1.abs()),
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Footprint {
    pub lo: DVec3,
    pub hi: DVec3,
}
impl Footprint {
    pub fn point(p: DVec3) -> Self {
        Self { lo: p, hi: p }
    }
    pub fn delta(self, r: f64) -> Interval {
        // Distance to the second nearest cube side. Also defined on an edge.
        let second = |x, y, z| max(min(x, y), min(max(x, y), z));
        let [a, b, c] = [0, 1, 2].map(|i| Interval(self.lo[i], self.hi[i]).abs());
        Interval(r - second(a.1, b.1, c.1), r - second(a.0, b.0, c.0))
    }
}

/// Background altitude, signed hills and squared masked ridges (metres).
#[derive(Clone, Copy, Debug, Default)]
pub struct MacroForm {
    pub datum: f64,
    pub hills: f64,
    pub mountains: f64,
    /// Optional escarpment with a vertical drop at the two y limits (m).
    pub shelf: Option<Shelf>,
}

/// Plateau in a latitude band of the cube. It can cross edges.
#[derive(Clone, Copy, Debug)]
pub struct Shelf {
    pub from: f64,
    pub to: f64,
    pub rise: f64,
}

/// The valley follows y + slope * x = offset, displaced by the regional field (m).
#[derive(Clone, Copy, Debug)]
pub struct Valley {
    pub offset: f64,
    pub slope: f64,
    pub half_width: f64,
    pub depth: f64,
    pub meander_m: f64,
}

/// One landform's step in metres (0 for smooth) and the fraction occupied by the riser.
#[derive(Clone, Copy, Debug)]
pub struct Step {
    pub height: u8,
    pub riser: f64,
}

impl Step {
    pub(super) fn apply(self, u: f64) -> f64 {
        if self.height == 0 {
            return u;
        }
        let s = f64::from(self.height);
        let n = (u / s).floor();
        let f = u / s - n;
        let flat = 1. - self.riser;
        let g = if f < flat {
            0.12 * f
        } else {
            0.12 * flat + (1. - 0.12 * flat) * (f - flat) / self.riser
        };
        s * (n + g)
    }
}

/// A single retreating scarp. Each landform supplies its height and riser.
#[derive(Clone, Copy, Debug)]
pub struct Steps {
    pub phase_m: f64,
    pub threshold: f64,
    pub retreat_m: f64,
    /// Gain and offset of the phase channel controlling cliff presence.
    pub taper: [f64; 2],
    /// Fraction of the wall occupied by the linear rubble apron.
    pub apron: f64,
    /// Transition width in units of the shortest macro wavelength.
    pub width: f64,
}

const BLOCK: u64 = 0x424c_4f43;
const GULLY: u64 = 0x4755_4c4c;
const TALUS: u64 = 0x5441_4c55;
const TEETH: u64 = 0x5445_4554;
const GRID: u64 = 0x4752_4944;
const TREAD: u64 = 0x5452_4544;
const LIP: u64 = 0x4c49_5020;

impl Step {
    fn loss(self, l: u8, d: f64, rule: Steps) -> f64 {
        if u32::from(self.height) < 1u32 << l || d <= 0. {
            return 0.;
        }
        let h = f64::from(self.height);
        if d >= rule.width {
            return h;
        }
        let t = 1. - d / rule.width;
        (1. - rule.apron) * (h - self.apply(t * h)) + rule.apron * h * (1. - t)
    }
}

impl Steps {
    fn distance(self, q: Query, point: bool) -> Interval {
        let c = q.channels;
        let n = &q.def.noise;
        let scale = 8. / f64::from(n.base_m);
        let d = |x, phase| x - self.threshold + phase * (self.phase_m * scale);
        let mut a = d(c.cliff.0, c.phase.0);
        let retreat = self.retreat_m * scale;
        if !point {
            return Interval(a, d(c.cliff.1, c.phase.1) + retreat);
        }
        if a < self.width && a + retreat > 0. && retreat > 0. {
            let p = q.foot.lo;
            let block = if q.level <= 2 {
                random(hash_combine(q.seed, BLOCK), p)
            } else {
                0.
            };
            a += retreat * mix(fracture(n, q.seed, q.level, p), block, n.block_share);
        }
        Interval(a, a)
    }
}

// Evaluate a complete weighted sum at each *table* corner, never a sum
// of independent weight maxima. For a fixed corner the contributions are
// affine in the incoming height and all shares are nonnegative.
impl Query<'_> {
    // Wide, flat patches with broken lips. Keep the 24 m channel through
    // L3. Drop the additional 8 m wear first, so omission never digs down.
    fn treads(self, point: bool) -> Interval {
        let n = &self.def.noise;
        if self.level > 3 || n.tread_m == 0. {
            return Interval(0., 0.);
        }
        let seed = hash_combine(self.seed, TREAD);
        let f = self.foot;
        let p = f.lo;
        let amount = self.def.start.map_or(1., |[u, v, ..]| {
            let centre = DVec3::new(f64::from(u) + 0.5, f64::from(v) + 0.5, self.radius);
            let delta = centre - centre.clamp(p, f.hi);
            clamp((delta.abs().max_element() - 16.) / 24., 0., 1.)
        });
        if !point && amount < 1. {
            return Interval(0., n.tread_m);
        }
        let smooth = |x: f64| {
            let a = clamp(0.5 + x, 0., 1.);
            a * a * (3. - 2. * a)
        };
        let wide = super::field::patch_range(seed, n.fracture_m[1], f);
        let fine = n.fracture_m[2] >= 2. * cell_size(self.level) && self.level < 3;
        let wear = |w, small| n.tread_m * (0.74 * smooth(w) + 0.26 * small);
        if !point {
            return Interval(wear(wide.0, 0.), wear(wide.1, f64::from(fine)));
        }
        let small = if fine {
            smooth(1.25 * super::field::patch(hash_combine(seed, BLOCK), n.fracture_m[2], p))
        } else {
            0.
        };
        let mut cut = wear(wide.0, small);
        // Keep the broad bend in the reserved, twelve-metre start meadow.
        if amount < 1. {
            let broad = clamp(1.5 * fracture(n, seed, 3, p), 0., 1.);
            cut = mix(min(n.tread_m, 2.) * broad, cut, amount);
        }
        Interval(cut, cut)
    }

    #[inline]
    fn relief(self, point: bool) -> Interval {
        let d = self.def;
        let n = &d.noise;
        let c = self.channels;
        let l = self.level;
        let p = self.foot.lo;
        let [base, phase, cross] = n.spurs;
        let ridge = c.ridge.abs();
        let cr = c.cliff.abs();
        let relief = Interval(
            n.mask(c.select.0) * n.ridge(ridge.1),
            n.mask(c.select.1) * n.ridge(ridge.0),
        );
        let m = d.macro_form.mountains;
        let peak = Interval(
            m * relief.0 * (base + phase * c.phase.0 + cross * n.ridge(cr.1)),
            m * relief.1 * (base + phase * c.phase.1 + cross * n.ridge(cr.0)),
        );
        let dist = d
            .steps
            .map_or(Interval(0., 0.), |s| s.distance(self, point));
        // Slumps are confined to the lip. The upper endpoint can drop
        // the cut entirely, the lower one charges the full depth once.
        let lip = if let Some(s) = d.steps
            && n.lip_m > 0.
            && l <= 3
            && dist.0 < s.width
            && dist.1 > -s.width
        {
            if point {
                let noise = fracture(n, hash_combine(self.seed, LIP), l, p);
                n.lip_m * (1. - dist.0.abs() / s.width) * clamp(2.6 * noise - 0.8, 0., 1.)
            } else {
                n.lip_m
            }
        } else {
            0.
        };
        let tread = self.treads(point);
        let cut = |step: Step, t: f64, x: f64, extra: f64| {
            d.steps.map_or(0., |s| {
                if u32::from(step.height) < 1 << l {
                    return 0.;
                }
                clamp(s.taper[1] + s.taper[0] * t, 0., 1.)
                    * min(f64::from(step.height), step.loss(l, x, s) + extra)
            })
        };
        let carve = if l > 3 {
            Interval(0., 0.)
        } else if !point {
            Interval(0., relief.1)
        } else {
            let cut = if relief.0 > 0. {
                let x = 1. - (2. * fracture(n, hash_combine(self.seed, GULLY), l, p) - 1.).abs();
                x * x * relief.0
            } else {
                0.
            };
            Interval(cut, cut)
        };
        if peak.1 == 0.
            && lip == 0.
            && dist.1 <= 0.
            && carve.1 == 0.
            && (l > 2 || d.landforms.iter().all(|f| f.grid.jitter_m == 0.))
        {
            return Interval(-tread.1, -tread.0);
        }
        let mut lo = [0.; 16];
        let mut hi = [0.; 16];
        for (i, f) in d.landforms.iter().enumerate() {
            let depth = f.carve_m + d.carve_m;
            let jitter = if l <= f.grid.width.ilog2() as u8 {
                f.grid.jitter_m
            } else {
                0.
            };
            let top = peak.0 * f.mountain_share
                - depth * carve.1
                - f.cliff_share * cut(f.step, c.phase.1, dist.1, lip);
            lo[i] = top
                - if point && jitter > 0. {
                    jitter * random(hash_combine(self.seed, GRID), p)
                } else {
                    jitter
                };
            if !point {
                hi[i] = peak.1 * f.mountain_share
                    - depth * carve.0
                    - f.cliff_share * cut(f.step, c.phase.0, dist.0, 0.);
            }
        }
        let mut out = Interval(f64::INFINITY, f64::NEG_INFINITY);
        corners(d.table(self.radius, self.foot, c), |b| {
            let (mut a, mut z) = (0., 0.);
            for (i, f) in d.landforms.iter().enumerate() {
                let w = b.weight(f);
                a += w * lo[i];
                if !point {
                    z += w * hi[i];
                }
            }
            out.0 = min(out.0, a);
            out.1 = max(out.1, z);
        });
        Interval(
            out.0 - tread.1,
            if point {
                out.0 - tread.0
            } else {
                out.1 - tread.0
            },
        )
    }
}

/// Distance used by a profile in 3D, including across cube edges.
#[derive(Clone, Copy, Debug)]
pub enum Metric {
    Round,
    Square,
}

/// A centre on the reference shell and profile radius (m).
#[derive(Clone, Copy, Debug)]
pub struct Round {
    pub centre: DVec3,
    pub radius: f64,
    /// Scale of the class profile, in (0, 1].
    pub relief: f64,
}

/// Piecewise linear profile (distance / radius, height in m). The last height is zero.
#[derive(Clone, Debug)]
pub struct RoundClass {
    pub sites: Vec<Round>,
    pub knots: Vec<(f64, f64)>,
    pub metric: Metric,
    pub through: u8,
    /// Maximum radial offset of the profile in metres, per site.
    pub roughness_m: f64,
}

impl RoundClass {
    fn value(&self, d: f64) -> f64 {
        for pair in self.knots.windows(2) {
            let [(a, x), (b, y)] = [pair[0], pair[1]];
            if d <= b {
                return mix(x, y, (d - a) / (b - a));
            }
        }
        0.
    }
    fn range(&self, index: usize, q: Query, point: bool) -> Interval {
        let f = q.foot;
        let mut bowl = Interval(0., 0.);
        let mut rim = bowl;
        for site in super::spans::rounds(q.plan, index, self, q.foot, q.radius) {
            let [x, y, z] = [0, 1, 2]
                .map(|i| Interval(f.lo[i] - site.centre[i], f.hi[i] - site.centre[i]).abs());
            let norm = |a: f64, b: f64, c: f64| {
                let d = match self.metric {
                    Metric::Round => (a * a + b * b + c * c).sqrt(),
                    Metric::Square => max(a, max(b, c)),
                };
                d / site.radius
            };
            let roughness = min(self.roughness_m, site.radius * 0.16) / site.radius;
            let d = norm(x.0, y.0, z.0);
            let near = max(0., d - roughness);
            if near >= self.knots[self.knots.len() - 1].0 {
                continue;
            }
            let (near, far) = if point {
                let offset = if roughness > 0. {
                    roughness * (2. * fracture(&q.def.noise, q.seed, q.level, f.lo) - 1.)
                } else {
                    0.
                };
                let at = max(0., d + offset);
                (at, at)
            } else {
                (near, norm(x.1, y.1, z.1) + roughness)
            };
            let start = self.value(near);
            let mut range = Interval(start, start);
            if near != far {
                range.include(self.value(far));
                for &(d, h) in &self.knots {
                    if d >= near && d <= far {
                        range.include(h)
                    }
                }
            }
            if point && roughness > 0. {
                // A broken rim can only erode. A second independent
                // displacement breaks the concentric shelves into arcs.
                let nick = fracture(&q.def.noise, hash_combine(q.seed, TALUS), q.level, f.lo);
                let notch = max(0., d + roughness * (1. - 2. * nick));
                range.0 = min(range.0, min(self.value(d), self.value(notch)));
                range.1 = range.0;
            }
            let range = Interval(site.relief * range.0, site.relief * range.1);
            bowl = Interval(min(bowl.0, range.0), min(bowl.1, range.1));
            rim = Interval(max(rim.0, range.0), max(rim.1, range.1));
        }
        Interval(bowl.0 + rim.0, bowl.1 + rim.1)
    }
}

/// Lattice-aligned rock blocks (1, 2 or 4 m) and maximum downward shift (m).
#[derive(Clone, Copy, Debug)]
pub struct ColumnGrid {
    pub width: u8,
    pub jitter_m: f64,
}

/// Wet bodies carry a sea at zero. Dry ones need diagonal support instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rim {
    Dry,
    Sea,
}

/// Upright teeth in a square patch on +Z. Heights and spacing in metres.
#[derive(Clone, Copy, Debug)]
pub struct Blades {
    pub extent: f64,
    pub pitch: u8,
    pub height: f64,
}

/// Input shared by point evaluation and its interval on a single level.
/// Each form maps the incoming height monotonically. Nonlinear spatial
/// operations act on input ranges before the height is updated.
#[derive(Clone, Copy)]
pub(super) struct Query<'a> {
    pub def: &'a LandDef,
    pub plan: Option<&'a super::spans::SitePlan>,
    pub seed: u64,
    pub level: u8,
    pub radius: f64,
    pub foot: Footprint,
    pub channels: Range,
}

#[derive(Clone, Copy)]
pub(super) enum Form<'a> {
    Macro(MacroForm),
    Valley(Valley),
    Relief,
    Rounds(usize, &'a RoundClass),
    Grid(ColumnGrid),
    Edge(Rim),
    Blades(Blades),
}

impl Form<'_> {
    #[inline]
    pub fn last_level(self) -> u8 {
        match self {
            Self::Relief => MAX_LOD_LEVEL,
            Self::Grid(g) => g.width.ilog2() as u8,
            Self::Rounds(_, r) => r.through,
            Self::Blades(_) => 3,
            Self::Edge(_) | Self::Macro(_) | Self::Valley(_) => MAX_LOD_LEVEL,
        }
    }

    /// Maximum lift above the sampled operation from details it omits.
    /// Steps, carving and grid jitter only lower. Anchor motion belongs
    /// to the footprint, not to this pointwise residual.
    #[inline]
    pub fn rest(self, q: Query, c: Channels) -> f64 {
        let l = q.level;
        let n = &q.def.noise;
        match self {
            Self::Macro(m) => {
                let t = Channels::tail(n, l);
                // A zero amplitude in the ridge channel need not imply
                // zero cliff mix. Both channels feed the mountain spurs.
                if n.base_m >> 3 >= 4_u32 << l {
                    return 0.;
                }
                let [base, phase, cross] = n.spurs;
                let spurs = base + phase * c.phase;
                let full = (spurs + cross) * n.ridge(max(0., c.ridge.abs() - t));
                let kept = (spurs + cross * n.ridge(c.cliff)) * n.ridge(c.ridge);
                let b = q.def.blend(q.radius, q.foot.lo, c);
                let share = q
                    .def
                    .landforms
                    .iter()
                    .map(|f| b.weight(f) * f.mountain_share)
                    .sum::<f64>();
                m.hills * t + m.mountains * share * n.mask(c.select) * (full - kept)
            }
            Self::Rounds(_, r) if l > self.last_level() => {
                r.knots.iter().map(|k| k.1).fold(0., max)
            }
            // A rough profile samples the lower of two heights. Its
            // remaining radius displacement may cross a knot. The full
            // relief brackets both the bowl and the rim, even in overlap.
            Self::Rounds(_, r) if r.roughness_m > 0. && l > 0 => {
                let top = r.knots.iter().map(|k| k.1).fold(0., max);
                let bottom = r.knots.iter().map(|k| k.1).fold(0., min);
                top - bottom
            }
            Self::Valley(v) => v.depth * min(1., v.meander_m * Channels::tail(n, l) / v.half_width),
            Self::Blades(b) if l > self.last_level() => b.height,
            Self::Relief if l <= 3 && n.fracture_m[2] < 2. * cell_size(l) => {
                q.def.carve_m + q.def.landforms.iter().map(|f| f.carve_m).fold(0., max)
            }
            Self::Edge(_) | Self::Relief | Self::Grid(_) | Self::Rounds(..) | Self::Blades(_) => 0.,
        }
    }

    #[inline]
    pub fn eval(self, q: Query, h: f64) -> f64 {
        if q.level > self.last_level() {
            return h;
        }
        let p = q.foot.lo;
        match self {
            Self::Relief => h + q.relief(true).0,
            Self::Rounds(i, r) => h + r.range(i, q, true).0,
            Self::Grid(g) => h - g.jitter_m * random(hash_combine(q.seed, GRID), p),
            Self::Blades(b) => {
                let pitch = f64::from(b.pitch);
                if p.z == q.radius && max(p.x.abs(), p.y.abs()) < b.extent {
                    let x = p.x / pitch;
                    let tooth = x - x.floor();
                    h + b.height
                        * tooth
                        * (0.6 + 0.4 * random(hash_combine(q.seed, TEETH), p / pitch))
                } else {
                    h
                }
            }
            Self::Macro(_) | Self::Valley(_) | Self::Edge(_) => self.interval(q, Interval(h, h)).0,
        }
    }

    #[inline]
    pub fn interval(self, q: Query, h: Interval) -> Interval {
        if q.level > self.last_level() {
            return h;
        }
        let c = q.channels;
        let f = q.foot;
        match self {
            Self::Macro(m) => {
                let mut a = m.datum + m.hills * c.plain.0;
                let mut b = m.datum + m.hills * c.plain.1;
                if let Some(s) = m.shelf {
                    if f.lo.y >= s.from && f.hi.y < s.to {
                        a += s.rise
                    }
                    if f.hi.y >= s.from && f.lo.y < s.to {
                        b += s.rise
                    }
                }
                Interval(a, b)
            }
            Self::Valley(v) => {
                let (a, b) = (v.slope * f.lo.x, v.slope * f.hi.x);
                let d = Interval(
                    f.lo.y + min(a, b) - v.offset - v.meander_m * c.plain.1,
                    f.hi.y + max(a, b) - v.offset - v.meander_m * c.plain.0,
                )
                .abs();
                let cut = |x| v.depth * clamp(1. - x / v.half_width, 0., 1.);
                Interval(h.0 - cut(d.0), h.1 - cut(d.1))
            }
            Self::Relief => {
                let d = q.relief(false);
                Interval(h.0 + d.0, h.1 + d.1)
            }
            Self::Rounds(i, r) => {
                let d = r.range(i, q, false);
                Interval(h.0 + d.0, h.1 + d.1)
            }
            Self::Grid(g) => Interval(h.0 - g.jitter_m, h.1),
            Self::Edge(Rim::Sea) => q.rolloff(h),
            Self::Edge(Rim::Dry) => {
                let h = q.rolloff(h);
                let d = f.delta(q.radius);
                let support = |delta| min(0., 1.5 * cell_size(q.level) - delta);
                Interval(max(h.0, support(d.1)), max(h.1, support(d.0)))
            }
            Self::Blades(b) => {
                if f.hi.z == q.radius
                    && f.lo.x < b.extent
                    && f.lo.y < b.extent
                    && f.hi.x > -b.extent
                    && f.hi.y > -b.extent
                {
                    Interval(h.0, h.1 + b.height)
                } else {
                    h
                }
            }
        }
    }
}

fn random(seed: u64, p: DVec3) -> f64 {
    f64::from(hash_ivec3(seed, p.floor().as_ivec3()) as u32) / 4294967296.
}
