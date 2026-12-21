use super::{
    field::{self, Channels, Range},
    forms::{Footprint, Form, Interval, Query},
    *,
};
use crate::config_hash::ConfigHasher;
use cp_core::det::{clamp, max, min};
use cp_core::math::DVec3;

/// Generator data independent of seed, cube and block registry. All distances in metres.
/// One to sixteen landforms are required. Empty site lists turn off those forms.
#[derive(Clone, Debug)]
pub struct LandDef {
    /// Optional +Z start and aim columns [u, v, target_u, target_v].
    /// Rechecked against the generated ground for each seed.
    pub start: Option<[i32; 4]>,
    /// Optional template set and landform palette, shared by render and simulation.
    pub forest: Option<std::sync::Arc<Forest>>,
    pub macro_form: MacroForm,
    pub noise: NoiseDef,
    pub landforms: Vec<Landform>,
    pub climate: [FaceClimate; 6],
    pub pools: Vec<Pool>,
    pub valley: Option<Valley>,
    pub steps: Option<Steps>,
    pub rounds: Vec<RoundClass>,
    pub carve_m: f64,
    pub grid: ColumnGrid,
    pub rim: Rim,
    pub blades: Option<Blades>,
    pub spans: Vec<BoxSpan>,
}

impl Default for LandDef {
    fn default() -> Self {
        Self {
            start: None,
            forest: None,
            macro_form: MacroForm::default(),
            noise: NoiseDef::default(),
            landforms: vec![Landform::default()],
            climate: [FaceClimate::default(); 6],
            pools: vec![],
            valley: None,
            steps: None,
            rounds: Vec::new(),
            carve_m: 0.,
            grid: ColumnGrid {
                width: 1,
                jitter_m: 0.,
            },
            rim: Rim::Dry,
            blades: None,
            spans: Vec::new(),
        }
    }
}

impl LandDef {
    pub(super) fn valid_start(&self, r: f64) -> bool {
        self.start.is_none_or(|[u, v, x, y]| {
            let inside = |k: i32, margin: f64| (f64::from(k) + 0.5).abs() + margin < r;
            (u, v) != (x, y) && inside(u, 12.) && inside(v, 12.) && inside(x, 0.) && inside(y, 0.)
        })
    }

    pub(super) fn valid(&self, r: f64) -> bool {
        let m = self.macro_form;
        let amplitude = |h: f64| (0.0..=4096.0).contains(&h);
        self.valid_table()
            && self.valid_start(r)
            && self.pools.iter().all(|p| p.valid(r))
            && amplitude(m.datum.abs())
            && amplitude(m.hills)
            && amplitude(m.mountains)
            && m.shelf.is_none_or(|s| {
                s.from.is_finite() && s.to.is_finite() && s.to > s.from && amplitude(s.rise)
            })
            && self.valley.is_none_or(|v| {
                v.offset.is_finite()
                    && v.slope.abs() <= 16.
                    && v.half_width >= 1.
                    && amplitude(v.half_width)
                    && amplitude(v.depth)
                    && amplitude(v.meander_m)
            })
            && self.steps.is_none_or(|s| {
                amplitude(s.phase_m)
                    && (-1.0..=1.0).contains(&s.threshold)
                    && amplitude(s.retreat_m)
                    && (0.0..=1.).contains(&s.apron)
                    && (0.001..=1.).contains(&s.width)
                    && (0.0..=8.).contains(&s.taper[0])
                    && s.taper[1].abs() <= 8.
            })
            && matches!(self.grid.width, 1 | 2 | 4)
            && (self.grid.width == 1 || self.landforms.iter().all(|f| f.grid.width == 1))
            && amplitude(self.grid.jitter_m)
            && amplitude(self.carve_m)
            && self
                .blades
                .is_none_or(|b| b.pitch > 0 && b.extent > 0. && b.extent < r && amplitude(b.height))
            && self.rounds.iter().all(|c| {
                c.knots.len() >= 2
                    && amplitude(c.roughness_m)
                    && c.knots[0].0 == 0.
                    && c.knots[c.knots.len() - 1].1 == 0.
                    && c.knots.windows(2).all(|p| p[0].0 < p[1].0)
                    && c.knots
                        .iter()
                        .all(|&(d, h)| d.is_finite() && amplitude(h.abs()))
                    && c.sites.iter().all(|s| {
                        s.centre.is_finite()
                            && s.radius >= 1.
                            && s.radius.is_finite()
                            && s.relief > 0.
                            && s.relief <= 1.
                    })
            })
            && self.spans.iter().all(|s| {
                s.height[0] >= 0
                    && s.height[0] < s.height[1]
                    && [s.u, s.v]
                        .iter()
                        .all(|a| a[0] < a[1] && f64::from(a[0]) > -r && f64::from(a[1]) < r)
            })
    }

    pub(super) fn hash_into(&self, h: &mut ConfigHasher) {
        let m = self.macro_form;
        self.noise.hash_into(h);
        if self.noise.crest_m > 0. {
            h.str("mountain_spurs").u32(1);
        }
        for c in self.climate {
            h.f64(c.select).f64(c.phase);
        }
        h.u64(self.landforms.len() as u64);
        for f in &self.landforms {
            f.hash_into(h);
        }
        h.u64(self.pools.len() as u64);
        for p in &self.pools {
            p.hash_into(h);
        }
        h.f64(m.datum)
            .f64(m.hills)
            .f64(m.mountains)
            .u32(m.shelf.is_some() as u32);
        if let Some(s) = m.shelf {
            h.f64(s.from).f64(s.to).f64(s.rise);
        }
        h.u32(self.valley.is_some() as u32);
        if let Some(v) = self.valley {
            h.f64(v.offset)
                .f64(v.slope)
                .f64(v.half_width)
                .f64(v.depth)
                .f64(v.meander_m);
        }
        h.u32(self.steps.is_some() as u32);
        if let Some(s) = self.steps {
            h.f64(s.phase_m).f64(s.threshold).f64(s.retreat_m);
            h.f64(s.apron).f64(s.width).f64(s.taper[0]).f64(s.taper[1]);
        }
        h.u64(self.rounds.len() as u64);
        for c in &self.rounds {
            h.u32(c.metric as u32)
                .f64(c.roughness_m)
                .u32(c.through.into())
                .u64(c.knots.len() as u64);
            for &(d, y) in &c.knots {
                h.f64(d).f64(y);
            }
            h.u64(c.sites.len() as u64);
            for s in &c.sites {
                h.f64(s.centre.x)
                    .f64(s.centre.y)
                    .f64(s.centre.z)
                    .f64(s.radius)
                    .f64(s.relief);
            }
        }
        h.f64(self.carve_m)
            .u32(self.grid.width.into())
            .f64(self.grid.jitter_m)
            .u32(self.rim as u32)
            .u32(self.blades.is_some() as u32);
        if let Some(b) = self.blades {
            h.f64(b.extent).u32(b.pitch.into()).f64(b.height);
        }
        h.u64(self.spans.len() as u64);
        for b in &self.spans {
            h.u32(b.face.index() as u32);
            for a in [b.u, b.v, b.height] {
                h.i32(a[0]).i32(a[1]);
            }
        }
        if let Some(forest) = &self.forest {
            forest.hash_into(h);
        }
        if let Some(start) = self.start {
            h.u32(1);
            for k in start {
                h.i32(k);
            }
        }
    }

    pub(super) fn needs_noise(&self) -> bool {
        self.noise.sea_depth_m > 0.
            || self.noise.tread_m > 0.
            || self.noise.crest_m > 0.
            || self.macro_form.hills != 0.
            || self.macro_form.mountains != 0.
            || self.steps.is_some()
            || self.carve_m > 0.
            || self.landforms.len() > 1
            || self.landforms[0].carve_m > 0.
            || self.landforms[0].grid.jitter_m > 0.
            || self.valley.is_some_and(|v| v.meander_m > 0.)
    }

    #[inline]
    fn apply<T>(&self, mut h: T, mut run: impl FnMut(Form<'_>, T) -> T) -> T {
        h = run(Form::Macro(self.macro_form), h);
        if let Some(v) = self.valley {
            h = run(Form::Valley(v), h)
        }
        if self.needs_noise() {
            h = run(Form::Relief, h);
        }
        for (i, r) in self.rounds.iter().enumerate() {
            h = run(Form::Rounds(i, r), h);
        }
        if let Some(b) = self.blades {
            h = run(Form::Blades(b), h)
        }

        if self.grid.jitter_m > 0. {
            h = run(Form::Grid(self.grid), h)
        }
        h
    }

    pub(super) fn bounds(&self, q: Query) -> Interval {
        let h = self.apply(Interval(0., 0.), |op, h| op.interval(q, h));
        Form::Edge(self.rim).interval(q, h)
    }
}

impl LandSource {
    /// Block centres are aligned to the lattice. Never move a cube normal
    /// or let a truncated edge block acquire a different normal.
    pub(super) fn anchor(&self, l: u8, p: DVec3) -> DVec3 {
        let mut width = self.def.grid.width;
        if l < 2 && self.def.landforms.iter().any(|f| f.grid.width > 1) {
            // Select a rock grid once per lattice-aligned 4 m superblock.
            // It is independent of the cliff cut, so switching erosion on
            // cannot lift the underlying mountain by moving its anchor.
            let k = self.snap(p, 4.);
            let b = self.def.blend(
                self.frame.half_edge(),
                k,
                Channels::at(&self.def.noise, self.seed, 20, k),
            );
            let mut best = 0.;
            for f in &self.def.landforms {
                let w = b.weight(f);
                if w > best {
                    best = w;
                    width = f.grid.width;
                }
            }
        }
        let w = f64::from(width);
        if w <= crate::region::cell_size(l) {
            return p;
        }
        self.snap(p, w)
    }

    fn snap(&self, p: DVec3, w: f64) -> DVec3 {
        let o = self.frame.offset() as f64;
        let r = self.frame.half_edge();
        DVec3::from_array(p.to_array().map(|x| {
            if x.abs() >= r {
                x
            } else {
                clamp((((x + o) / w).floor() + 0.5) * w - o, -r + 0.5, r - 0.5)
            }
        }))
    }

    pub(super) fn channels(&self, l: u8, p: DVec3) -> Channels {
        if self.def.needs_noise() {
            Channels::at(&self.def.noise, self.seed, l, p)
        } else {
            Channels::default()
        }
    }

    /// Height in metres at a body point on the reference shell. This query
    /// remains point sampled even on a render source. Spans are separate.
    #[must_use]
    pub fn height(&self, l: u8, p: DVec3) -> f64 {
        let a = self.anchor(l, p);
        self.evaluate(l, p, a, self.channels(l, a), false)
    }

    pub(super) fn evaluate(&self, l: u8, p: DVec3, a: DVec3, c: Channels, estimate: bool) -> f64 {
        let q = Query {
            def: &self.def,
            plan: Some(&self.plan),
            seed: self.seed,
            level: l,
            radius: self.frame.half_edge(),
            foot: Footprint::point(a),
            channels: Range::new(c),
        };
        let h = self.def.apply(0., |op, h| {
            op.eval(q, h) + if estimate { op.rest(q, c) } else { 0. }
        });
        Form::Edge(self.def.rim).eval(
            Query {
                foot: Footprint::point(p),
                ..q
            },
            h,
        )
    }

    /// Proven range for the point rule on every level from first to last.
    pub(super) fn interval(&self, first: u8, last: u8, f: Footprint) -> Interval {
        let mut out = Interval(f64::INFINITY, f64::NEG_INFINITY);
        for l in first..=last {
            // The chosen grid need not be monotone. Enclose the union of
            // candidate anchor maps, each individually monotone.
            let mut foot = if f.lo == f.hi {
                Footprint::point(self.anchor(l, f.lo))
            } else if l < 2 && self.def.landforms.iter().any(|t| t.grid.width > 1) {
                let mut foot = f;
                for width in [2, 4] {
                    if (1 << l) < width
                        && (width == self.def.grid.width
                            || self.def.landforms.iter().any(|t| t.grid.width == width))
                    {
                        let lo = self.snap(f.lo, f64::from(width));
                        let hi = self.snap(f.hi, f64::from(width));
                        for j in 0..3 {
                            foot.lo[j] = min(lo[j], foot.lo[j]);
                            foot.hi[j] = max(hi[j], foot.hi[j]);
                        }
                    }
                }
                foot
            } else {
                Footprint {
                    lo: self.anchor(l, f.lo),
                    hi: self.anchor(l, f.hi),
                }
            };
            for j in 0..3 {
                foot.hi[j] = max(foot.hi[j], foot.lo[j]);
            }
            let channels = if self.def.needs_noise() {
                field::bounds(&self.def.noise, self.seed, l, foot)
            } else {
                Range::FULL
            };
            let q = Query {
                def: &self.def,
                plan: Some(&self.plan),
                seed: self.seed,
                level: l,
                radius: self.frame.half_edge(),
                foot,
                channels,
            };
            let h = self.def.apply(Interval(0., 0.), |op, h| op.interval(q, h));
            let h = Form::Edge(self.def.rim).interval(Query { foot: f, ..q }, h);
            out = Interval(min(out.0, h.0), max(out.1, h.1));
        }
        Interval(out.0 - 1e-7, out.1 + 1e-7)
    }
}
