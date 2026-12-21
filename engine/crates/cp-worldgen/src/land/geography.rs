//! Measure 1 m columns on a regular 128 m grid. Four-way flood fill
//! keeps bays with their parent sea and separates inland lakes.
use super::trials::heimat;
use crate::PaletteRole::*;
use cp_core::face::Face;

fn components(wet: &[bool], n: usize) -> Vec<usize> {
    let mut left = wet.to_vec();
    let mut sizes = Vec::new();
    for start in 0..n * n {
        if !left[start] {
            continue;
        }
        let mut stack = vec![start];
        left[start] = false;
        let mut size = 0;
        while let Some(i) = stack.pop() {
            size += 1;
            let mut visit = |k| {
                if std::mem::take(&mut left[k]) {
                    stack.push(k)
                }
            };
            if i % n > 0 {
                visit(i - 1);
            }
            if i % n + 1 < n {
                visit(i + 1);
            }
            if i >= n {
                visit(i - n);
            }
            if i + n < n * n {
                visit(i + n);
            }
        }
        sizes.push(size);
    }
    sizes.sort_unstable_by(|a, b| b.cmp(a));
    sizes
}

#[test]
#[allow(clippy::print_stdout)]
fn heimat_surface_shares() {
    let src = heimat();
    let n = 320;
    let pct = |k: usize| 100. * k as f64 / (n * n) as f64;
    let mut ok = true;
    for face in Face::ALL {
        let mut counts = [0usize; 5];
        let wet: Vec<_> = (0..n * n)
            .map(|k| {
                let at = |i: usize| (i as i32 * 128 + 64) - 20480;
                let c = src.column(face, at(k % n), at(k / n)).unwrap();
                let class = if c.water[0].is_some() {
                    0
                } else {
                    match c.surface {
                        Snow => 1,
                        Stone | Slate | Limestone | Gravel => 2,
                        Grass => 3,
                        _ => 4,
                    }
                };
                counts[class] += 1;
                class == 0
            })
            .collect();
        let [sea, snow, rock, grass, other] = counts.map(pct);
        let basins = components(&wet, n);
        let seas = basins.iter().take_while(|&&k| pct(k) >= 1.).count();
        let big: Vec<_> = basins.iter().take(5).map(|&k| pct(k)).collect();
        println!(
            "{face:?} water {sea:.2} snow {snow:.2} rock {rock:.2} grass {grass:.2} other {other:.2} basins {big:.2?} total {}",
            basins.len()
        );
        ok &= (45.0..=55.).contains(&sea)
            && snow <= 8.
            && rock <= 10.
            && (2..=3).contains(&seas)
            && basins.len() > seas;
    }
    assert!(ok);
}
#[derive(Default, Clone, Copy)]
struct Gaps {
    n: f64,
    x: f64,
    y: f64,
    xx: f64,
    xy: f64,
    yy: f64,
}
impl Gaps {
    fn add(&mut self, a: f64, b: f64) {
        self.n += 1.;
        self.x += a;
        self.y += b;
        self.xx += a * a;
        self.xy += a * b;
        self.yy += b * b;
    }
    fn correlation(self) -> f64 {
        let d = (self.n * self.xx - self.x * self.x) * (self.n * self.yy - self.y * self.y);
        (self.n * self.xy - self.x * self.y) / d.sqrt()
    }
}

// Select the uphill direction from 64 m secants. Walk a centred
// 256 m transect of real 1 m columns. Break a run
// at water, a cliff, or a local 32 m grade of twelve degrees or more.
#[test]
#[allow(clippy::print_stdout)]
fn gentle_treads() {
    use cp_core::{det::tan, hash::Rng};
    let src = heimat();
    let mut rng = Rng::new(90307, 151);
    let mut gaps = [Gaps::default(); 7];
    for face in Face::ALL {
        let mut distances = Vec::new();
        for _ in 0..900 {
            let at =
                |x: i32, y: i32| src.surface_height(face, f64::from(x) + 0.5, f64::from(y) + 0.5);
            let u = rng.range_u32(0, 40000) as i32 - 20000;
            let v = rng.range_u32(0, 40000) as i32 - 20000;
            if at(u, v) <= 1. {
                continue;
            }
            let dx = at(u + 32, v) - at(u - 32, v);
            let dy = at(u, v + 32) - at(u, v - 32);
            let len = (dx * dx + dy * dy).sqrt();
            if len < 0.01 || len >= 64. * tan(12_f64.to_radians()) {
                continue;
            }
            let rows: Vec<_> = (-144..=144)
                .map(|i| {
                    let d = f64::from(i) / len;
                    (at(u + (dx * d).round() as i32, v + (dy * d).round() as i32) - 0.5).ceil()
                        as i32
                })
                .collect();
            let (mut prev, mut gap) = (None, None);
            for k in 16..=272 {
                let rise = (rows[k] - rows[k - 1]).abs();
                if rows[k] <= 0
                    || rise > 1
                    || f64::from((rows[k + 16] - rows[k - 16]).abs())
                        >= 32. * tan(12_f64.to_radians())
                {
                    (prev, gap) = (None, None);
                } else if rise == 1 {
                    if let Some(last) = prev {
                        let d = (k - last) as f64;
                        distances.push(d);
                        if let Some(a) = gap {
                            gaps[face.index()].add(a, d);
                            gaps[6].add(a, d);
                        }
                        gap = Some(d);
                    }
                    prev = Some(k);
                }
            }
        }
        distances.sort_unstable_by(f64::total_cmp);
        let g = gaps[face.index()];
        println!(
            "{face:?} n={} r={:.3} median={} mean={:.1} m",
            g.n,
            g.correlation(),
            distances[distances.len() / 2],
            g.y / g.n
        );
    }
    println!("pooled r {:.3}", gaps[6].correlation());
    for g in gaps {
        assert!(g.n > 1000. && g.correlation().abs() < 0.3);
    }
}
