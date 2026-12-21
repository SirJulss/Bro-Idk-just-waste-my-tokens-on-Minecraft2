//! Exhaustive G2. Reference maxima are reduced once from all L0 columns.
//! Never use a spread or a production interval to skip the reference.
use super::{LandSource, forms::Footprint, trials};
use cp_core::{det::max, face::Face};
use std::thread;

#[derive(Default, Clone, Copy)]
struct Count {
    n: u64,
    half: u64,
    miss: u64,
    depth: f64,
    worst: f64,
    extra: i64,
    samples: u64,
}

impl Count {
    fn add(&mut self, c: Self) {
        self.n += c.n;
        self.half += c.half;
        self.miss += c.miss;
        self.extra += c.extra;
        self.depth = max(self.depth, c.depth);
        self.worst = max(self.worst, c.worst);
        self.samples += c.samples;
    }
    #[allow(clippy::print_stdout)]
    fn report(self, l: u8) -> bool {
        let n = self.n as f64;
        let excess = self.extra as f64 / n;
        println!(
            "L{l} {} cells | half {}/{:.4} | guard {}/{:.4} | excess {:.5} | samples {:.3}",
            self.n,
            self.half,
            self.depth,
            self.miss,
            self.worst,
            excess,
            self.samples as f64 / n
        );
        self.worst <= 0.25 && self.miss * 100000 <= self.n && excess <= 0.35
    }
}

struct Axis {
    first: i64,
    cuts: Vec<i32>,
}
impl Axis {
    fn new(src: &LandSource, l: u8) -> Self {
        let r = src.frame.half_edge_i();
        let first = src.row(l, Face::NegX, 0., true);
        let last = src.row(l, Face::PosX, 0., true);
        let cuts: Vec<_> = (-first..=last).map(|k| src.plane(l, k) as i32).collect();
        assert_eq!((cuts[0], *cuts.last().unwrap()), (-r as i32, r as i32));
        assert!(cuts.windows(2).all(|p| p[0] < p[1]));
        Self {
            first: -first,
            cuts,
        }
    }
    fn len(&self) -> usize {
        self.cuts.len() - 1
    }
}

// Every L0 column contributes. The only repeated evaluations removed are
// equal rock-block anchors. On dry land K2 is maximal at one of the
// corners, separately from the height shared by the block.
fn fine(src: &LandSource, face: Face, f: Footprint) -> f64 {
    let mut p = f.lo;
    let (a, b) = (face.u_axis(), face.v_axis());
    let mut peak = f64::NEG_INFINITY;
    let next = |v: f64| {
        let o = src.frame.offset() as f64;
        // The edge attenuation still varies within a snapped block.
        let w = if src.def.noise.edge_m > 0. {
            1.
        } else {
            f64::from(src.def.grid.width)
        };
        (((v + o) / w).floor() + 1.) * w - o + 0.5
    };
    while p[b] <= f.hi[b] {
        p[a] = f.lo[a];
        while p[a] <= f.hi[a] {
            peak = max(peak, src.height(0, p));
            p[a] = next(p[a]);
        }
        p[b] = next(p[b]);
    }
    if src.def.rim == super::Rim::Dry {
        peak = max(peak, max(src.height(0, f.lo), src.height(0, f.hi)));
    }
    peak
}

fn check(src: &LandSource, face: Face, l: u8, x: i64, z: i64, peak: f64) -> Count {
    let f = src.foot(l, face, x, z);
    let e = src.estimate(l, face, f, None);
    if e.samples > 0 {
        assert_eq!(e.row, src.covered_row(l, face, f, None));
    }
    let depth = |k| (peak - src.altitude(l, face, k)) / f64::from(1u32 << l);
    // Verify that the independent quantisation is the least covering plane.
    let mut row = e.row;
    while src.altitude(l, face, row) < peak {
        row += 1
    }
    while src.altitude(l, face, row - 1) >= peak {
        row -= 1
    }
    Count {
        n: 1,
        half: u64::from(e.half < row),
        miss: u64::from(e.row < row),
        depth: depth(e.half),
        worst: depth(e.row),
        extra: (e.row - row).max(0),
        samples: u64::from(e.samples),
    }
}

#[test]
fn real_cover_catches_crests() {
    use cp_core::{
        ids::BlockStateId,
        math::{IAabb, IVec3},
    };
    use cp_voxel::BaseSource;
    // Keep the measured historical crests as regression fixtures even
    // when the live file widens ridges and erodes the cap.
    let src = trials::previous_relief().render_cover();
    let mut def = src.def.clone();
    for form in &mut def.landforms {
        form.step.height = 64;
        form.cliff_share = 1.;
        form.carve_m = 0.;
    }
    def.steps.as_mut().unwrap().retreat_m = 4.;
    let scarp = trials::build(src.seed, src.cube(), def).render_cover();
    let mut smooth = scarp.clone();
    smooth.def.steps = None;
    let l = 6;
    let face = Face::PosZ;
    for (world, x, y, expected, miss) in [
        (&src, -276, 91, 757.657034, 10.),
        (&src, 239, -149, 769.268944, 22.),
        (&scarp, 1, 95, 306.482155, 7.),
    ] {
        let f = world.foot(l, face, x, y);
        if x == 1 {
            assert!(smooth.height(0, f.hi) - world.height(0, f.hi) > 59.);
        }
        let peak = fine(world, face, f);
        assert!((peak - expected).abs() < 0.001);
        let half = world.estimate(l, face, f, None).half;
        assert!(peak - world.altitude(l, face, half) > miss);
        let row = world.ground(l, face, x, y);
        assert!(world.altitude(l, face, row) >= peak);
        // The fill must actually carry the row containing this fine peak.
        let k = world.row(l, face, peak, true) - 1;
        let pos = IVec3::new(x as i32, y as i32, k as i32);
        let mut voxel = [BlockStateId::AIR];
        world
            .fill(
                l,
                IAabb::from_min_size(pos, IVec3::ONE),
                &mut voxel,
                &|| false,
            )
            .unwrap();
        assert!(!voxel[0].is_air());
    }
}

fn natural(src: LandSource, band: usize, parts: usize) {
    let mut src = src.render_cover();
    let face = Face::PosZ;
    let mut pass = true;
    let fine_axis = Axis::new(&src, 4);
    let n = fine_axis.len();
    // Split only at drawn L9 planes. Every coarser reduction consumes
    // complete rows and the bands partition all six tested levels.
    let largest = (parts > 1).then(|| Axis::new(&src, 9));
    let rows = |axis: &Axis| {
        if parts == 1 {
            return 0..axis.len();
        }
        let largest = largest.as_ref().unwrap();
        let index = |i: usize| {
            axis.cuts
                .binary_search(&largest.cuts[i * largest.len() / parts])
                .unwrap()
        };
        index(band)..index(band + 1)
    };
    let fine_rows = rows(&fine_axis);
    let stripe = fine_rows.len().div_ceil(8);
    let mut maxima = vec![0.; n * fine_rows.len()];
    thread::scope(|s| {
        let src = &src;
        for (i, rows) in maxima.chunks_mut(n * stripe).enumerate() {
            let first = fine_axis.first;
            s.spawn(move || {
                for (j, h) in rows.iter_mut().enumerate() {
                    let x = first + (j % n) as i64;
                    let z = first + (fine_rows.start + i * stripe + j / n) as i64;
                    *h = fine(src, face, src.foot(4, face, x, z));
                }
            });
        }
    });
    for l in 4..=9 {
        // Kiesel ends at L6. Exercise the same numerical guard on a
        // hypothetical larger root without switching on cover in the game.
        if !src.covers(l) {
            hypothetical(&mut src, l);
        }
        let axis = Axis::new(&src, l);
        let map = axis
            .cuts
            .iter()
            .map(|k| fine_axis.cuts.binary_search(k).unwrap())
            .collect::<Vec<_>>();
        let selection = rows(&axis);
        let count = thread::scope(|scope| {
            let workers = (0..8)
                .map(|i| {
                    let (src, axis, map, maxima) = (&src, &axis, &map, &maxima);
                    scope.spawn(move || {
                        let mut sum = Count::default();
                        for j in (selection.start + i..selection.end).step_by(8) {
                            for k in 0..axis.len() {
                                let mut peak = f64::NEG_INFINITY;
                                for y in map[j]..map[j + 1] {
                                    let y = y - fine_rows.start;
                                    for &h in &maxima[y * n + map[k]..y * n + map[k + 1]] {
                                        peak = max(peak, h)
                                    }
                                }
                                sum.add(check(
                                    src,
                                    face,
                                    l,
                                    axis.first + k as i64,
                                    axis.first + j as i64,
                                    peak,
                                ));
                            }
                        }
                        sum
                    })
                })
                .collect::<Vec<_>>();
            let mut sum = Count::default();
            for w in workers {
                sum.add(w.join().unwrap())
            }
            sum
        });
        assert_eq!(count.n, (axis.len() * selection.len()) as u64);
        pass &= count.report(l);
    }
    assert!(pass, "G2");
}

#[allow(clippy::print_stdout)]
fn hypothetical(src: &mut LandSource, l: u8) {
    println!("guard only, above the covered levels");
    src.trial_level(l);
}

#[test]
#[ignore = "release G2, first half of 40.96 km face"]
fn heimat_face() {
    natural(trials::heimat(), 0, 2)
}

#[test]
#[ignore = "release G2, second half of 40.96 km face"]
fn heimat_face_north() {
    natural(trials::heimat(), 1, 2)
}

#[test]
#[ignore = "release G2, whole 40.96 km face"]
fn cinder_face() {
    natural(trials::cinder(), 0, 1)
}

// Each 512 x 512 patch covers all fine columns, not just five probes.
// Four patches per seed and face exceed a million references, reduced up
// the hierarchy so even the L9 comparison uses a real fine maximum.
fn patches(
    src: &LandSource,
    face: Face,
    first: i64,
    last: i64,
    rng: &mut cp_core::hash::Rng,
) -> [Count; 10] {
    let mut stats = [Count::default(); 10];
    for i in 0..4 {
        let size = (last - first) / 4;
        let x = first + i * size + i64::from(rng.range_u32(0, size as u32));
        let y = first + i64::from(rng.range_u32(0, (last - first) as u32));
        let mut data = vec![0.; 1024];
        for l in 4..=9 {
            let n = 512 >> l;
            for j in 0..n {
                for k in 0..n {
                    let a = x * n + k;
                    let b = y * n + j;
                    let peak = if l == 4 {
                        fine(src, face, src.foot(l, face, a, b))
                    } else {
                        let at = (j * 4 * n + 2 * k) as usize;
                        let second = at + 2 * n as usize;
                        max(
                            max(data[at], data[at + 1]),
                            max(data[second], data[second + 1]),
                        )
                    };
                    data[(j * n + k) as usize] = peak;
                    if src.covers(l) {
                        stats[l as usize].add(check(src, face, l, a, b, peak));
                    }
                }
            }
        }
    }
    stats
}

fn other_faces(base: LandSource) {
    let mut pass = true;
    for seed in [base.seed, base.seed + 1, base.seed + 2, base.seed + 3] {
        let src = trials::build(seed, base.cube(), base.def.clone()).render_cover();
        let o = src.frame.offset();
        let r = src.frame.half_edge_i();
        let first = (o - r + 511).div_euclid(512);
        let last = (o + r).div_euclid(512);
        let mut stats = [Count::default(); 10];
        thread::scope(|s| {
            let src = &src;
            let jobs = Face::ALL.map(|face| {
                s.spawn(move || {
                    let mut rng = cp_core::hash::Rng::new(seed, face.index() as u64);
                    patches(src, face, first, last, &mut rng)
                })
            });
            for job in jobs {
                for (all, v) in stats.iter_mut().zip(job.join().unwrap()) {
                    all.add(v);
                }
            }
        });
        for (i, c) in stats.into_iter().enumerate() {
            if c.n > 0 {
                pass &= c.report(i as u8);
            }
        }
    }
    assert!(pass);
}

#[test]
#[ignore = "G2, 1,048,576 L0 columns per seed and face"]
fn home_cross_check() {
    other_faces(trials::heimat());
}
#[test]
#[ignore = "G2, 1,048,576 L0 columns per seed and face"]
fn moon_cross_check() {
    other_faces(trials::kiesel());
}
#[test]
#[ignore = "G2, 1,048,576 L0 columns per seed and face"]
fn cinder_cross_check() {
    other_faces(trials::cinder());
}

#[test]
#[ignore = "G2, every blade through L9 including the hidden tips"]
fn blade_tips() {
    let src = trials::blades().render_cover();
    let face = Face::PosZ;
    for l in 4..=9 {
        let mut stats = Count::default();
        let offset = src.frame.offset();
        let rows = ((offset - 512) >> l)..=((offset + 511) >> l);
        for x in rows.clone() {
            for y in rows.clone() {
                let peak = fine(&src, face, src.foot(l, face, x, y));
                stats.add(check(&src, face, l, x, y, peak));
            }
        }
        assert!(stats.report(l));
    }
}

#[test]
#[ignore = "release G2, whole 5.5 km face"]
fn kiesel_face() {
    natural(trials::kiesel(), 0, 1)
}

// The other two fixtures are piecewise constant, so their maxima and all
// intersected span rows have an independent closed form.
fn artificial(src: &LandSource, face: Face, l: u8, axis: &Axis, cliff: bool) -> Count {
    let mut sum = Count::default();
    for j in 0..axis.len() {
        let z = axis.first + j as i64;
        for i in 0..axis.len() {
            let x = axis.first + i as i64;
            let peak = if cliff {
                let (a, b) = match face.axis() {
                    0 => (axis.cuts[i], axis.cuts[i + 1]),
                    1 => {
                        let y = if face.is_negative() { -20480 } else { 20480 };
                        (y, y + 1)
                    }
                    _ => (axis.cuts[j], axis.cuts[j + 1]),
                };
                if a < 20476 && b > 0 { 1000. } else { -700. }
            } else {
                0.
            };
            sum.add(check(src, face, l, x, z, peak));
            if cliff || face != Face::PosZ {
                continue;
            }
            let spans = src.spans(l, face, src.span(l, x), src.span(l, z));
            let hit = |k: usize, [a, b]: [i32; 2]| axis.cuts[k] < b && axis.cuts[k + 1] > a;
            let expected = src.def.spans.iter().filter(|b| hit(i, b.u) && hit(j, b.v));
            if expected.clone().next().is_none() {
                assert!(spans.is_empty());
            } else {
                for y in src.row(l, face, 0., false)..=src.row(l, face, 1400., true) {
                    let lo = src.altitude(l, face, y);
                    let hi = src.altitude(l, face, y + 1);
                    assert_eq!(
                        spans.contains(y),
                        expected
                            .clone()
                            .any(|b| lo < f64::from(b.height[1]) && hi > f64::from(b.height[0]))
                    );
                }
            }
        }
    }
    sum
}

#[test]
#[ignore = "release G2, all six faces of both analytic fixtures"]
fn cliffs_and_boxes() {
    for cliff in [true, false] {
        let src = if cliff {
            trials::cliff()
        } else {
            trials::islands()
        }
        .render_cover();
        for l in 4..=9 {
            let axis = Axis::new(&src, l);
            let mut total = Count::default();
            thread::scope(|s| {
                let (src, axis) = (&src, &axis);
                let jobs =
                    Face::ALL.map(|face| s.spawn(move || artificial(src, face, l, axis, cliff)));
                for w in jobs {
                    total.add(w.join().unwrap())
                }
            });
            assert_eq!(total.n, 6 * axis.len().pow(2) as u64);
            assert!(total.report(l));
        }
    }
}
