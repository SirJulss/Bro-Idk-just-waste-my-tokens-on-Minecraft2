//! A 3 by 3 table on two slow channels. The four bilinear coefficients are
//! shared by all landforms. Extrema over a rectangle are at its corners
//! and at intersections with the interior table seams.
use super::{
    ColumnGrid, LandDef, LandSource, Skin, Step,
    field::{Channels, Range},
    forms::{Footprint, Interval},
};
use crate::config_hash::ConfigHasher;
use cp_core::{
    det::{clamp, max},
    math::DVec3,
};

/// Offsets in table units `[-1,1]`, in Face::ALL order. They fade to zero
/// over the last eighth of the radius so both charts agree at the seam.
#[derive(Clone, Copy, Debug, Default)]
pub struct FaceClimate {
    pub select: f64,
    pub phase: f64,
}

/// The four macro wavelengths are base_m / 2^i. Nonnegative mixtures sum
/// to one. Each channel transform is `[gain, offset]`, clamped to `[0,1]`.
#[derive(Clone, Copy, Debug)]
pub struct NoiseDef {
    pub base_m: u32,
    pub octave: [f64; 4],
    pub cliff_mix: [f64; 4],
    pub fracture_m: [f64; 3],
    pub fracture_mix: [f64; 3],
    pub mask: [f64; 2],
    pub ridge_width: f64,
    pub spurs: [f64; 3],
    pub select: [f64; 2],
    pub phase: [f64; 2],
    pub block_share: f64,
    /// Smooth both sides of an edge over this distance (0 disables).
    pub edge_m: f64,
    /// Remaining height fractions at an edge and at a corner.
    pub edge_share: [f64; 2],
    /// Two basins per chart. Signed half-widths in radii, negative
    /// interchanges the chart axes. Zero leaves the chart uncut.
    pub sea_width: [f64; 6],
    pub sea_depth_m: f64,
    /// Full relief of the interrupted crest at a chart boundary.
    pub crest_m: f64,
    /// Maximum local cuts in rolling turf and along a cliff lip.
    pub tread_m: f64,
    pub lip_m: f64,
}

impl Default for NoiseDef {
    fn default() -> Self {
        Self {
            base_m: 2048,
            octave: [8., 4., 2., 1.].map(|x| x / 15.),
            cliff_mix: [0., 0.18, 0.55, 0.27],
            fracture_m: [64., 24., 8.],
            fracture_mix: [0.54, 0.30, 0.16],
            mask: [1.7, -0.09],
            ridge_width: 2.2,
            spurs: [0.58, 0.12, 0.30],
            select: [1., 0.5],
            phase: [1., 0.5],
            block_share: 0.06,
            edge_m: 0.,
            edge_share: [1., 1.],
            sea_width: [0.; 6],
            sea_depth_m: 0.,
            crest_m: 0.,
            tread_m: 0.,
            lip_m: 0.,
        }
    }
}
fn unit(v: f64) -> bool {
    (0.0..=1.).contains(&v)
}
fn mixture(v: &[f64]) -> bool {
    v.iter().copied().all(unit) && (v.iter().sum::<f64>() - 1.).abs() < 1e-12
}

impl NoiseDef {
    // These terms depend on the unsnapped chart coordinates. A block
    // centre alone cannot determine a column or certify a cover maximum.
    pub(super) fn varies_after_snap(&self) -> bool {
        self.edge_m > 0. || self.sea_depth_m > 0. || self.crest_m > 0.
    }

    pub(super) fn valid(&self, tallest: u8) -> bool {
        (256..=65536).contains(&self.base_m)
            && self.base_m >= 32 * u32::from(tallest)
            && mixture(&self.octave)
            && mixture(&self.cliff_mix)
            && mixture(&self.fracture_mix)
            && mixture(&self.spurs)
            && self.spurs[0] >= self.spurs[1]
            && unit(self.block_share)
            && (0.0..=8192.).contains(&self.edge_m)
            && self.edge_share.iter().copied().all(unit)
            && self.edge_share[0] >= self.edge_share[1]
            && self.sea_width.iter().all(|w| w.abs() <= 1.)
            && (0.0..=4096.).contains(&self.sea_depth_m)
            && (0.0..=64.).contains(&self.crest_m)
            && (0.0..=4.).contains(&self.tread_m)
            && (0.0..=32.).contains(&self.lip_m)
            && self.fracture_m.iter().all(|v| (2.0..=1024.).contains(v))
            && self.fracture_m.windows(2).all(|p| p[0] > p[1])
            && self.ridge_width > 0.
            && self.ridge_width <= 16.
            && [self.mask, self.select, self.phase]
                .iter()
                .all(|&[a, b]| (0.0..=8.).contains(&a) && b.abs() <= 8.)
    }
    pub(super) fn hash_into(&self, h: &mut ConfigHasher) {
        h.u32(self.base_m)
            .f64(self.block_share)
            .f64(self.edge_m)
            .f64(self.edge_share[0])
            .f64(self.edge_share[1])
            .f64(self.sea_depth_m)
            .f64(self.crest_m)
            .f64(self.tread_m)
            .f64(self.lip_m)
            .f64(self.ridge_width);
        for values in [
            &self.sea_width[..],
            &self.octave[..],
            &self.cliff_mix,
            &self.fracture_m,
            &self.fracture_mix,
            &self.spurs,
            &self.mask,
            &self.select,
            &self.phase,
        ] {
            for &v in values {
                h.f64(v);
            }
        }
    }
    pub(super) fn mask(&self, s: f64) -> f64 {
        clamp(self.mask[0] * s + self.mask[1], 0., 1.)
    }
    pub(super) fn ridge(&self, r: f64) -> f64 {
        let x = max(0., 1. - self.ridge_width * r.abs());
        x * x
    }
}

/// A column has a convex mixture of up to sixteen named landforms.
/// Weights are row-major (select changes fastest), knots at 0, 1/2, 1.
#[derive(Clone, Debug)]
pub struct Landform {
    pub key: String,
    /// Contribution to sheltered woodland in a mixed column.
    pub woodland: f64,
    pub weights: [f64; 9],
    pub cliff_share: f64,
    pub step: Step,
    pub mountain_share: f64,
    pub grid: ColumnGrid,
    pub carve_m: f64,
    pub skin: Skin,
}
impl Default for Landform {
    fn default() -> Self {
        Self {
            key: "bedrock".into(),
            woodland: 0.,
            weights: [1.; 9],
            cliff_share: 1.,
            step: Step {
                height: 0,
                riser: 1.,
            },
            mountain_share: 1.,
            grid: ColumnGrid {
                width: 1,
                jitter_m: 0.,
            },
            carve_m: 0.,
            skin: Skin::default(),
        }
    }
}
impl Landform {
    pub(super) fn valid(&self) -> bool {
        !self.key.is_empty()
            && unit(self.woodland)
            && self.weights.into_iter().all(unit)
            && unit(self.cliff_share)
            && unit(self.mountain_share)
            && self.step.height <= 64
            && (0.01..=1.).contains(&self.step.riser)
            && matches!(self.grid.width, 1 | 2 | 4)
            && (0.0..=4096.).contains(&self.grid.jitter_m)
            && (0.0..=4096.).contains(&self.carve_m)
            && self.skin.valid()
    }
    pub(super) fn hash_into(&self, h: &mut ConfigHasher) {
        if self.woodland > 0. {
            h.str("woodland").f64(self.woodland);
        }
        h.str(&self.key)
            .f64(self.cliff_share)
            .u32(self.step.height.into())
            .f64(self.step.riser)
            .f64(self.mountain_share)
            .u32(self.grid.width.into())
            .f64(self.grid.jitter_m)
            .f64(self.carve_m);
        for w in self.weights {
            h.f64(w);
        }
        self.skin.hash_into(h);
    }
}

#[derive(Clone, Copy)]
pub(super) struct Blend {
    pub nodes: [usize; 4],
    pub w: [f64; 4],
}

impl Blend {
    fn new(x: f64, y: f64) -> Self {
        let i = usize::from(x >= 0.5);
        let j = usize::from(y >= 0.5);
        let n = i + 3 * j;
        let (a, b) = (2. * x - i as f64, 2. * y - j as f64);
        Self {
            nodes: [n, n + 1, n + 3, n + 4],
            w: [(1. - a) * (1. - b), a * (1. - b), (1. - a) * b, a * b],
        }
    }
    #[inline]
    pub fn weight(self, f: &Landform) -> f64 {
        let t = &f.weights;
        let [a, b, c, d] = self.nodes;
        self.w[0] * t[a] + self.w[1] * t[b] + self.w[2] * t[c] + self.w[3] * t[d]
    }
}

impl LandDef {
    pub(super) fn valid_table(&self) -> bool {
        (1..=16).contains(&self.landforms.len())
            && self
                .landforms
                .iter()
                .enumerate()
                .all(|(i, f)| f.valid() && !self.landforms[..i].iter().any(|g| g.key == f.key))
            && (0..9).all(|j| {
                (self.landforms.iter().map(|f| f.weights[j]).sum::<f64>() - 1.).abs() < 1e-12
            })
            && self
                .climate
                .iter()
                .all(|c| c.select.abs() <= 1. && c.phase.abs() <= 1.)
            && self.noise.valid(
                self.landforms
                    .iter()
                    .map(|f| f.step.height)
                    .max()
                    .unwrap_or(0),
            )
    }

    pub(super) fn table(&self, r: f64, foot: Footprint, c: Range) -> [Interval; 2] {
        let scale = 8. / r;
        let d = foot.delta(r);
        let mut offsets = [Interval(0., 0.); 2];
        // Nonzero climate is possible only on a unique incident face.
        // On the whole-cube constructor box all six climates are possible.
        let mut found = false;
        for i in 0..3 {
            for (sign, v) in [(0, foot.hi[i]), (1, -foot.lo[i])] {
                if v < r {
                    continue;
                }
                let f = self.climate[2 * i + sign];
                for (offset, b) in offsets.iter_mut().zip([f.select, f.phase]) {
                    let a = b * clamp(scale * d.0, 0., 1.);
                    let z = b * clamp(scale * d.1, 0., 1.);
                    if !found {
                        *offset = Interval(a, a);
                    }
                    offset.include(a);
                    offset.include(z);
                }
                found = true;
            }
        }
        let limit = |Interval(lo, hi): Interval, [a, b]: [f64; 2], v: Interval| {
            Interval(
                clamp(a * lo + b + v.0, 0., 1.),
                clamp(a * hi + b + v.1, 0., 1.),
            )
        };
        [
            limit(c.select, self.noise.select, offsets[0]),
            limit(c.phase, self.noise.phase, offsets[1]),
        ]
    }
    pub(super) fn blend(&self, r: f64, p: DVec3, c: Channels) -> Blend {
        let [a, b] = self.table(r, Footprint::point(p), Range::new(c));
        Blend::new(a.0, b.0)
    }
}
pub(super) fn corners([a, b]: [Interval; 2], mut visit: impl FnMut(Blend)) {
    let knots = |i: Interval| {
        (
            [i.0, i.1, 0.5],
            if i.0 == i.1 {
                1
            } else if i.0 < 0.5 && i.1 > 0.5 {
                3
            } else {
                2
            },
        )
    };
    let (xs, n) = knots(a);
    let (ys, m) = knots(b);
    for &y in &ys[..m] {
        for &x in &xs[..n] {
            visit(Blend::new(x, y));
        }
    }
}
impl LandSource {
    /// The weights at a body point on the reference shell, in file order.
    /// Slots past the last landform are zero.
    #[must_use]
    pub fn weights(&self, p: DVec3) -> [f64; 16] {
        let blend = self.def.blend(
            self.frame.half_edge(),
            p,
            Channels::at(&self.def.noise, self.seed, 20, p),
        );
        let mut w = [0.; 16];
        for (v, f) in w.iter_mut().zip(&self.def.landforms) {
            *v = blend.weight(f);
        }
        w
    }
}
