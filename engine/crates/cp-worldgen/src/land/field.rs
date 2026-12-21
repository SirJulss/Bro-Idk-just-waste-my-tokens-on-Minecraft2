//! Each octave is multi-affine in three monotone quintic coordinates.
//! On each clipped knot box the coordinate change preserves its corners,
//! so the eight values enclose the octave. Different octaves must be
//! enclosed separately: a sum can have an interior extremum.
use super::NoiseDef;
use super::forms::{Footprint, Interval};
use crate::region::cell_size;
use cp_core::hash::{hash_combine, hash_ivec3};
use cp_core::math::{DVec3, IVec3};
use std::cell::RefCell;

#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Channels {
    pub plain: f64,
    pub ridge: f64,
    pub phase: f64,
    pub select: f64,
    pub cliff: f64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Range {
    pub plain: Interval,
    pub ridge: Interval,
    pub phase: Interval,
    pub select: Interval,
    pub cliff: Interval,
}

impl Range {
    pub const FULL: Self = Self {
        plain: Interval(-1., 1.),
        ridge: Interval(-1., 1.),
        phase: Interval(-1., 1.),
        select: Interval(-1., 1.),
        cliff: Interval(-1., 1.),
    };
    pub fn new(c: Channels) -> Self {
        Self {
            plain: Interval(c.plain, c.plain),
            ridge: Interval(c.ridge, c.ridge),
            phase: Interval(c.phase, c.phase),
            select: Interval(c.select, c.select),
            cliff: Interval(c.cliff, c.cliff),
        }
    }
}

pub(super) fn mix(a: f64, b: f64, w: f64) -> f64 {
    a + (b - a) * w
}

// Adjacent samples share the eight hashes of an octave box. Keep a small
// direct-mapped cache per worker. A hit checks the entire integer key and
// seed. A collision, eviction or different traversal order only costs time.
struct NoiseBox {
    key: IVec3,
    seed: u64,
    corners: [u64; 8],
}

thread_local! {
    static BOXES: RefCell<[Option<NoiseBox>; 128]> = const { RefCell::new([const { None }; 128]) };
}

impl NoiseBox {
    #[inline]
    fn sample(&self, t: DVec3, lane: u32) -> f64 {
        let value = |i: usize| f64::from((self.corners[i] >> lane) as i16);
        let line = |i: usize| mix(value(i), value(i + 1), t.x);
        let slice = |i: usize| mix(line(i), line(i + 2), t.y);
        mix(slice(0), slice(4), t.z) / 32768.
    }

    #[inline]
    fn get(boxes: &mut [Option<Self>; 128], seed: u64, i: usize, k: IVec3) -> &Self {
        let index = ((k.x + 3 * k.y + 5 * k.z) & 15) as usize;
        let slot = &mut boxes[i * 16 + index];
        if slot.as_ref().is_none_or(|b| b.key != k || b.seed != seed) {
            *slot = Some(Self {
                key: k,
                seed,
                corners: std::array::from_fn(|j| {
                    let j = j as i32;
                    hash_ivec3(seed, k + IVec3::new(j & 1, (j >> 1) & 1, j >> 2))
                }),
            });
        }
        slot.as_ref().expect("octave box was filled above")
    }
}

// The first two derivatives vanish on both sides of every knot.
#[inline]
fn fade(t: DVec3) -> DVec3 {
    t * t * t * (t * (t * 6. - 15.) + 10.)
}

// Stagger the knot planes. A cube face must not systematically lie
// on a plane of zero derivative, nor should octaves flatten together.
const SHIFTS: [DVec3; 4] = [
    DVec3::new(0.34765625, 0.41796875, 0.23046875),
    DVec3::new(0.953125, 0.14453125, 0.83203125),
    DVec3::new(0.25390625, 0.75, 0.35546875),
    DVec3::new(0.921875, 0.8828125, 0.39453125),
];
const MACRO_OCTAVES: [u64; 4] = [0x4d41_4300, 0x4d41_4301, 0x4d41_4302, 0x4d41_4303];
const FRACTURES: [u64; 3] = [0x4652_4100, 0x4652_4101, 0x4652_4102];

pub(super) fn octave_seed(seed: u64, i: usize) -> u64 {
    hash_combine(seed, MACRO_OCTAVES[i])
}

#[inline(always)]
fn octave(boxes: &mut [Option<NoiseBox>; 128], seed: u64, i: usize, p: DVec3) -> Channels {
    let k = p.floor().as_ivec3();
    let t = fade(p - k.as_dvec3());
    let b = NoiseBox::get(boxes, octave_seed(seed, i), i, k);
    let ridge = b.sample(t, 0);
    Channels {
        ridge,
        plain: if i.is_multiple_of(2) { ridge } else { -ridge },
        phase: if i == 0 { b.sample(t, 16) } else { 0. },
        select: if i == 0 { b.sample(t, 32) } else { 0. },
        cliff: b.sample(t, 48),
    }
}

impl Channels {
    pub fn at(data: &NoiseDef, seed: u64, level: u8, p: DVec3) -> Self {
        let slow = p / f64::from(data.base_m);
        BOXES.with_borrow_mut(|boxes| {
            let mut out = Self::default();
            for (i, a) in data.octave.into_iter().enumerate() {
                if i > 0 && data.base_m >> i < 4_u32 << level {
                    break;
                }
                let o = octave(boxes, seed, i, slow * f64::from(1_u32 << i) + SHIFTS[i]);
                if i == 0 {
                    out.phase = o.phase;
                    out.select = o.select;
                    if data.base_m < 4_u32 << level {
                        break;
                    }
                }
                out.cliff += data.cliff_mix[i] * o.cliff;
                out.ridge += a * o.ridge;
                out.plain += a * o.plain;
            }
            out
        })
    }

    pub fn tail(data: &NoiseDef, level: u8) -> f64 {
        data.octave
            .iter()
            .enumerate()
            .filter(|(i, _)| data.base_m >> i < 4_u32 << level)
            .map(|(_, a)| *a)
            .sum()
    }
}

// The common case is a plane through one knot box. Transform its endpoints
// just once. At any intervening integer knot the fade is exactly zero.
#[inline]
fn enclosure<const SLOW: bool>(
    boxes: &mut [Option<NoiseBox>; 128],
    seed: u64,
    i: usize,
    lo: DVec3,
    hi: DVec3,
) -> Range {
    let first = lo.floor().as_ivec3();
    let last = hi.floor().as_ivec3();
    let start = fade(lo - first.as_dvec3());
    let end = fade(hi - last.as_dvec3());
    let mut t = start;
    let mut k = first;
    let mut r = Range::new(Channels::default());
    r.ridge = Interval(1., -1.);
    if SLOW {
        r.phase = r.ridge;
        r.select = r.ridge;
    }
    r.cliff = r.ridge;
    let advance = |k: &mut i32, t: &mut f64, limit, stop| {
        if *k < limit {
            *k += 1;
            *t = 0.;
            true
        } else if *t != stop {
            *t = stop;
            true
        } else {
            false
        }
    };
    loop {
        let b = NoiseBox::get(boxes, seed, i, k);
        r.ridge.include(b.sample(t, 0));
        if SLOW {
            r.phase.include(b.sample(t, 16));
            r.select.include(b.sample(t, 32));
        }
        r.cliff.include(b.sample(t, 48));
        if advance(&mut k.x, &mut t.x, last.x, end.x) {
            continue;
        }
        k.x = first.x;
        t.x = start.x;
        if advance(&mut k.y, &mut t.y, last.y, end.y) {
            continue;
        }
        k.y = first.y;
        t.y = start.y;
        if !advance(&mut k.z, &mut t.z, last.z, end.z) {
            break;
        }
    }
    r.plain = if i.is_multiple_of(2) {
        r.ridge
    } else {
        Interval(-r.ridge.1, -r.ridge.0)
    };
    r
}

/// A bounded range for arbitrary footprints, including very large planning queries.
pub(super) fn bounds(data: &NoiseDef, seed: u64, level: u8, foot: Footprint) -> Range {
    let span = foot.hi - foot.lo;
    let extent = span.x + span.y + span.z;
    if extent > 8. * f64::from(data.base_m) {
        return Range::FULL;
    }
    BOXES.with_borrow_mut(|boxes| {
        let mut result = Range::new(Channels::default());
        for (i, a) in data.octave.into_iter().enumerate() {
            if i > 0 && data.base_m >> i < 4_u32 << level {
                break;
            }
            let scale = f64::from(1_u32 << i) / f64::from(data.base_m);
            let lo = foot.lo * scale + SHIFTS[i];
            let hi = foot.hi * scale + SHIFTS[i];
            // A large planning box may still resolve the mountain mask.
            // Spend at most eight wavelengths on each octave separately.
            let r = if extent * scale > 8. {
                Range::FULL
            } else if i == 0 {
                enclosure::<true>(boxes, octave_seed(seed, i), i, lo, hi)
            } else {
                enclosure::<false>(boxes, octave_seed(seed, i), i, lo, hi)
            };
            if i == 0 {
                result.phase = r.phase;
                result.select = r.select;
                if data.base_m < 4_u32 << level {
                    break;
                }
            }
            result.cliff.0 += data.cliff_mix[i] * r.cliff.0;
            result.cliff.1 += data.cliff_mix[i] * r.cliff.1;
            result.ridge.0 += a * r.ridge.0;
            result.ridge.1 += a * r.ridge.1;
            result.plain.0 += a * r.plain.0;
            result.plain.1 += a * r.plain.1;
        }
        result
    })
}

/// The same knot-box enclosure as the macro fields. Large footprints
/// can conservatively skip the offset altogether for their upper bound.
pub(super) fn patch_range(seed: u64, size: f64, f: Footprint) -> Interval {
    if f.lo == f.hi {
        let x = patch(seed, size, f.lo);
        return Interval(x, x);
    }
    if (f.hi - f.lo).max_element() > size {
        return Interval(-1., 1.);
    }
    BOXES.with_borrow_mut(|boxes| {
        enclosure::<false>(
            boxes,
            seed,
            7,
            f.lo / size + SHIFTS[3],
            f.hi / size + SHIFTS[3],
        )
        .ridge
    })
}

/// One signed coherent sample, bounded by the convex hull of its knots.
pub(super) fn patch(seed: u64, size: f64, p: DVec3) -> f64 {
    BOXES.with_borrow_mut(|boxes| {
        let q = p / size + SHIFTS[3];
        let k = q.floor().as_ivec3();
        NoiseBox::get(boxes, seed, 7, k).sample(fade(q - k.as_dvec3()), 0)
    })
}

/// Non-negative displacement for scarps, slumps and treads. Smaller features
/// disappear first. Omitting any of them can only retreat less.
pub(super) fn fracture(data: &NoiseDef, seed: u64, level: u8, p: DVec3) -> f64 {
    BOXES.with_borrow_mut(|boxes| {
        let mut value = 0.;
        for (i, (size, weight)) in data
            .fracture_m
            .into_iter()
            .zip(data.fracture_mix)
            .enumerate()
        {
            if size < 2. * cell_size(level) {
                break;
            }
            let q = p / size + SHIFTS[i];
            let k = q.floor().as_ivec3();
            let b = NoiseBox::get(boxes, hash_combine(seed, FRACTURES[i]), 4 + i, k);
            value += weight * (0.5 + 0.5 * b.sample(fade(q - k.as_dvec3()), 0));
        }
        value
    })
}
