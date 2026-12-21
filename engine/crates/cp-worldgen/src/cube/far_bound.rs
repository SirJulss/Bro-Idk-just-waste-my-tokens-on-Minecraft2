//! Measurements for the E6 contract, no part of the generator: can a far cell take its top from
//! the level's own samples plus a bound on what the level leaves out, instead of from fine
//! samples? Compares both rules on a stepped landscape with the engine's noise.
//!
//! `cargo test -p cp-worldgen --release --lib -- --ignored --nocapture far_bound`

use cp_core::det;
use cp_core::hash::hash_combine;
use cp_core::math::DVec3;
use cp_core::noise::Fbm;

use super::noise3::BandLimitedNoise3;
use crate::field::NoiseShape;

/// Half of Heimat's edge: the sampled places lie on its +Z face.
const R: f64 = 20_480.0;

/// Macro form, steps and a carving that only takes away.
struct Land {
    plains: BandLimitedNoise3,
    ridges: BandLimitedNoise3,
    mask: BandLimitedNoise3,
    hills: BandLimitedNoise3,
    carve: BandLimitedNoise3,
    warp: Fbm,
    seed: u64,
    step: f64,
    riser: f64,
}

const PLAINS_M: f64 = 60.0;
const RIDGES_M: f64 = 900.0;
const HILLS_M: f64 = 40.0;
const CARVE_M: f64 = 4.0;
const TILT: f64 = 0.12;

impl Land {
    fn new(seed: u64, step: f64, riser: f64, ridge_octaves: u32) -> Self {
        let noise = |salt, wavelength, octaves, shape| {
            BandLimitedNoise3::new(hash_combine(seed, salt), wavelength, octaves, shape)
        };
        Self {
            plains: noise(1, 8192.0, 3, NoiseShape::Plain),
            ridges: noise(2, 3072.0, ridge_octaves, NoiseShape::Ridged),
            mask: noise(3, 9000.0, 2, NoiseShape::Plain),
            hills: noise(4, 1024.0, 2, NoiseShape::Plain),
            carve: noise(5, 128.0, 4, NoiseShape::Plain),
            warp: Fbm::new(1, 2.0, 0.5),
            seed,
            step,
            riser,
        }
    }

    /// The macro form on `level` and the most that its dropped octaves can add there.
    fn macro_form(&self, level: u8, p: DVec3) -> (f64, f64) {
        let t = det::clamp((self.mask.sample(level, p) - 0.1) / 0.35, 0.0, 1.0);
        let mask = t * t * (3.0 - 2.0 * t);
        let q = self.warp.domain_warp3(self.seed, p, 1.0 / 1500.0, 260.0);
        let mut height = PLAINS_M * self.plains.sample(level, p) + 20.0;
        let mut rest = PLAINS_M * (1.0 - self.plains.share(level));
        height += HILLS_M * self.hills.sample(level, q);
        rest += HILLS_M * (1.0 - self.hills.share(level));
        if mask > 0.0 {
            let r = 0.5 * (self.ridges.sample(level, q) + 1.0);
            let top = r + 0.5 * (1.0 - self.ridges.share(level));
            height += RIDGES_M * mask * r * r;
            rest += RIDGES_M * mask * (top * top - r * r);
        }
        (height, rest)
    }

    /// `T(u) ≤ u`, monotone.
    fn steps(&self, u: f64) -> f64 {
        if self.step <= 0.0 {
            return u;
        }
        let n = (u / self.step).floor();
        let f = u / self.step - n;
        let flat = 1.0 - self.riser;
        let g = if f < flat {
            TILT * f
        } else {
            TILT * flat + (1.0 - TILT * flat) * (f - flat) / self.riser
        };
        self.step * (n + g)
    }

    fn fine(&self, a: f64, b: f64) -> f64 {
        let p = DVec3::new(a, b, R);
        self.steps(self.macro_form(0, p).0) - CARVE_M * 0.5 * (self.carve.sample(0, p) + 1.0)
    }
}

/// Heimat's lattice: the reference plane of its +Z face and the offset of the cells.
const PLANE: f64 = 21_845.0;
const OFFSET: f64 = 1365.0;

/// The top of the lattice row of `s` m that holds ground up to `top`.
fn row(top: f64, s: f64) -> f64 {
    ((PLANE + top) / s).ceil() * s - PLANE
}

/// The macro form with its rest on `level`, through the steps unless they are lower than a cell.
struct Cell<'a> {
    land: &'a Land,
    level: u8,
    s: f64,
    samples: u32,
}

impl Cell<'_> {
    fn at(&mut self, a: f64, b: f64) -> f64 {
        self.samples += 1;
        let (u, rest) = self.land.macro_form(self.level, DVec3::new(a, b, R));
        u + rest
    }

    fn top(&self, u: f64) -> f64 {
        row(
            if self.land.step >= self.s {
                self.land.steps(u)
            } else {
                u
            },
            self.s,
        )
    }

    /// Half the spread of the five samples on top of the highest one.
    fn half_spread(&mut self, (a, b): (f64, f64)) -> f64 {
        let (low, high) = self.five([a, b, self.s]).1;
        self.top(high + 0.5 * (high - low))
    }

    fn five(&mut self, [a, b, size]: [f64; 3]) -> ([f64; 5], (f64, f64)) {
        let h = 0.5 * size;
        let values = [
            self.at(a, b),
            self.at(a + size, b),
            self.at(a, b + size),
            self.at(a + size, b + size),
            self.at(a + h, b + h),
        ];
        let low = values.iter().copied().fold(f64::INFINITY, det::min);
        let high = values.iter().copied().fold(f64::NEG_INFINITY, det::max);
        (values, (low, high))
    }

    /// Half the spread, but where `reach` spreads could climb over `jump` rows more (a step of the
    /// land lies just above), the four parts of the cell decide, down to `depth`.
    fn guarded(&mut self, at: [f64; 3], reach: f64, jump: f64, depth: u32) -> f64 {
        let (_, (low, high)) = self.five(at);
        let top = self.top(high + 0.5 * (high - low));
        let far = self.top(high + reach * (high - low));
        if far - top < jump * self.s {
            return top;
        }
        if depth == 0 {
            return far;
        }
        let half = 0.5 * at[2];
        [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)]
            .into_iter()
            .map(|(i, j)| {
                let part = [at[0] + i * half, at[1] + j * half, half];
                self.guarded(part, reach, jump, depth - 1)
            })
            .fold(f64::NEG_INFINITY, det::max)
    }
}

/// The highest fine ground in a cell: a lattice of samples, then finer ones around the best.
fn truth(land: &Land, (a, b): (f64, f64), s: f64) -> f64 {
    const N: u32 = 12;
    let mut best = (f64::NEG_INFINITY, a, b);
    let mut window = [a, b, s];
    for _ in 0..3 {
        let d = window[2] / f64::from(N);
        for j in 0..=N {
            for i in 0..=N {
                let x = det::clamp(window[0] + f64::from(i) * d, a, a + s);
                let y = det::clamp(window[1] + f64::from(j) * d, b, b + s);
                let h = land.fine(x, y);
                if h > best.0 {
                    best = (h, x, y);
                }
            }
        }
        window = [best.1 - 1.5 * d, best.2 - 1.5 * d, 3.0 * d];
    }
    best.0
}

#[derive(Clone, Copy, Default)]
struct Tally {
    below: u32,
    deep: u32,
    deepest: f64,
    high: f64,
    measured: u32,
    samples: u32,
}

/// Half the spread alone leaves out 51 m of a mountain in this cell: a small error in the macro
/// form jumps over a step. The guard looks again there.
#[test]
fn the_guard_covers_the_cell_that_half_the_spread_misses() {
    let land = Land::new(14159, 64.0, 0.08, 4);
    let at = [-15_477.0, -16_149.0, 32.0];
    let cell = || Cell {
        land: &land,
        level: 5,
        s: 32.0,
        samples: 0,
    };
    let fine = truth(&land, (at[0], at[1]), 32.0);
    assert!(fine - cell().half_spread((at[0], at[1])) > 50.0);
    assert!(cell().guarded(at, 1.0, 0.5, 1) >= fine);
}

/// Every cell of the middle of the face is judged, not a sample: the misses are rare (one in
/// some ten thousand cells), but a planet has millions of cells. Only a cell whose ground could
/// stand above the lowest rule's top needs the fine ground.
#[test]
#[ignore = "measurement for the E6 contract: --ignored --nocapture far_bound"]
#[allow(clippy::print_stdout)]
fn far_bound() {
    type Rule = (&'static str, fn(&mut Cell<'_>, [f64; 3]) -> f64);
    const RULES: [Rule; 5] = [
        ("half", |c, at| c.half_spread((at[0], at[1]))),
        ("guard 1 j2 d1", |c, at| c.guarded(at, 1.0, 1.5, 1)),
        ("guard 1.5 j2 d1", |c, at| c.guarded(at, 1.5, 1.5, 1)),
        ("guard 1.5 j2 d2", |c, at| c.guarded(at, 1.5, 1.5, 2)),
        ("guard 1 j1 d1", |c, at| c.guarded(at, 1.0, 0.5, 1)),
    ];
    const THREADS: i64 = 10;
    let land = Land::new(14159, 64.0, 0.08, 4);
    // The case that refuted half the spread: 51 m of a mountain were missing on level 5.
    let at = [-15_477.0, -16_149.0, 32.0];
    print!("known case: fine {:.1}", truth(&land, (at[0], at[1]), 32.0));
    for (name, rule) in RULES {
        let mut cell = Cell {
            land: &land,
            level: 5,
            s: 32.0,
            samples: 0,
        };
        print!(" | {name} {:.0} ({})", rule(&mut cell, at), cell.samples);
    }
    println!(
        "\nsteps 64 m: cells below (more than 1/4 cell) / deepest / mean rows too high / samples"
    );
    for level in 4..=9_u8 {
        let s = f64::from(1_u32 << level);
        let (first, last) = ((-18_000.0 / s) as i64, (18_000.0 / s) as i64);
        // Level 4 has five million cells: every third row of them.
        let stride = if level == 4 { 3 * THREADS } else { THREADS };
        let parts = std::thread::scope(|scope| {
            let land = &land;
            let workers: Vec<_> = (0..THREADS)
                .map(|worker| {
                    scope.spawn(move || {
                        let (mut tallies, mut cells) = ([Tally::default(); RULES.len()], 0_u32);
                        let mut z = first + worker;
                        while z < last {
                            for x in first..last {
                                cells += 1;
                                let at = [x as f64 * s - OFFSET, z as f64 * s - OFFSET, s];
                                let mut tops = [0.0; RULES.len()];
                                for (((_, rule), top), tally) in
                                    RULES.iter().zip(&mut tops).zip(&mut tallies)
                                {
                                    let mut cell = Cell {
                                        land,
                                        level,
                                        s,
                                        samples: 0,
                                    };
                                    *top = rule(&mut cell, at);
                                    tally.samples += cell.samples;
                                }
                                let lowest = tops.iter().copied().fold(f64::INFINITY, det::min);
                                let mut cell = Cell {
                                    land,
                                    level,
                                    s,
                                    samples: 0,
                                };
                                let (_, (low, high)) = cell.five(at);
                                let suspect = cell.top(high + 2.5 * (high - low)) > lowest;
                                // The excess is measured on one cell in sixteen.
                                let sampled = (x + z * 7) & 15 == 0;
                                if !suspect && !sampled {
                                    continue;
                                }
                                let fine = truth(land, (at[0], at[1]), s);
                                for (top, tally) in tops.iter().zip(&mut tallies) {
                                    if fine > *top {
                                        tally.below += 1;
                                        tally.deep += u32::from(fine - top > 0.25 * s);
                                        tally.deepest = det::max(tally.deepest, (fine - top) / s);
                                    }
                                    if sampled {
                                        tally.high += (top - row(fine, s)) / s;
                                        tally.measured += 1;
                                    }
                                }
                            }
                            z += stride;
                        }
                        (tallies, cells)
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .collect::<Vec<_>>()
        });
        let cells: u32 = parts.iter().map(|(_, cells)| cells).sum();
        print!("  L{level} {cells} cells");
        for (i, (name, _)) in RULES.iter().enumerate() {
            let sum = |f: fn(&Tally) -> f64| parts.iter().map(|(t, _)| f(&t[i])).sum::<f64>();
            let deepest = parts.iter().map(|(t, _)| t[i].deepest).fold(0.0, det::max);
            print!(
                " | {name}: {} ({}) {deepest:.2} {:+.3} {:.2}",
                sum(|t| f64::from(t.below)),
                sum(|t| f64::from(t.deep)),
                sum(|t| t.high) / sum(|t| f64::from(t.measured)),
                sum(|t| f64::from(t.samples)) / f64::from(cells)
            );
        }
        println!();
    }
}
