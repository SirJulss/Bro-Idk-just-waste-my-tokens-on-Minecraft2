//! G3 CPU trial, best of two after warm-up as in cube_timing. Run in isolation:
//! `cargo test -p cp-worldgen --release --lib land::timing -- --ignored --nocapture --test-threads=1`.

use std::hint::black_box;
use std::time::Instant;

use cp_core::coords::{CHUNK_BITS, LodKey};
use cp_core::det;
use cp_core::face::Face;
use cp_core::hash::Rng;
use cp_core::ids::BlockStateId;
use cp_core::math::{IAabb, IVec3};
use cp_voxel::{BaseSource, padded_cells};

use super::{LandSource, trials};

const COUNT: usize = 60;
const FAMILIES: usize = 12;

#[test]
#[ignore = "release G3: surface, cliff, island, arch and blade fills"]
#[allow(clippy::print_stdout)]
fn covered_fills() {
    let mut passed = true;
    // At every level through L9, at least two in five keys are forced onto
    // the cliff or an extra span. Keep those timings separate, too.
    for (name, source, route) in [
        ("Heimat", trials::heimat(), Route::Faces),
        ("Cinder", trials::cinder(), Route::Faces),
        ("Kiesel", trials::kiesel(), Route::Faces),
        ("cliff", trials::cliff(), Route::Cliff),
        ("islands", trials::islands(), Route::Islands),
        ("blades", trials::blades(), Route::Blades),
    ] {
        let source = source.render_cover();
        let keys = route.keys(&source, source.cube().root_level());
        let singles = measure(&source, &keys, false, true);
        let families = measure(&source, &keys, true, true);
        println!("{name} 34³ {}", report(&singles, COUNT));
        println!("{name} 66³ {}", report(&families, FAMILIES));
        passed &= singles
            .as_chunks::<COUNT>()
            .0
            .iter()
            .all(|s| stats(s).0 <= 3.0)
            && stats(&singles).1 <= 6.0
            && stats(&families).0 <= 12.0;
    }
    assert!(
        passed,
        "G3 needs ≤3 ms mean on each level, ≤6 ms pooled P99 and ≤12 ms family mean per body"
    );
}

#[test]
#[ignore = "release G3: cumulative cost of the forms on identical chunks"]
#[allow(clippy::print_stdout)]
fn building_blocks() {
    // Fix even the vertical chunk index. Removing a step can move the surface
    // out of the box, so these rows describe cost on one workload, not G3.
    let keys = Route::Forms.keys(&trials::heimat().render_cover(), 9);
    for (i, label) in ["macro", "+valley", "+steps", "+carve", "+grid", "+rounds"]
        .iter()
        .enumerate()
    {
        let source = trials::stage(i).render_cover();
        let times = measure(&source, &keys, false, false);
        println!("{label} 34³ {}", report(&times, COUNT));
    }
}

/// Mean and nearest-index P99 in milliseconds, matching cube_timing.
fn stats(samples: &[f64]) -> (f64, f64) {
    let mut values = samples.to_vec();
    values.sort_by(f64::total_cmp);
    let p99 = ((values.len() - 1) * 99 + 50) / 100;
    (
        values.iter().sum::<f64>() / values.len() as f64,
        values[p99],
    )
}

fn report(times: &[f64], n: usize) -> String {
    let pair = |s: &[f64]| {
        let (mean, p99) = stats(s);
        format!("{mean:.3}/{p99:.3}")
    };
    let levels = times
        .chunks_exact(n)
        .map(pair)
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "mean/P99 ms, {n} per level L0 up: {levels} | pooled {}",
        pair(times)
    )
}

enum Route {
    Faces,
    Forms,
    Cliff,
    Islands,
    Blades,
    Wooded,
}

impl Route {
    fn keys(&self, source: &LandSource, through: u8) -> Vec<LodKey> {
        let cube = source.cube();
        let r = f64::from(cube.edge / 2);
        let o = f64::from(cube.grid_offset);
        let mut keys = Vec::new();
        let mut walls = Vec::new();
        if matches!(self, Self::Wooded) {
            let mut rng = Rng::new(14159, 337);
            // A 20 m jump between two adjacent metre columns is rare.
            // Scout an eight-metre transect, then verify the jump at L0.
            for i in 0..8_000_000 {
                let face = Face::ALL[i % 6];
                let x = (o + rng.range_f64(100. - r, r - 100.)).floor() as i64;
                let z = (o + rng.range_f64(100. - r, r - 100.)).floor() as i64;
                let at = |j| if i % 12 < 6 { (x + j, z) } else { (x, z + j) };
                let h = |j| {
                    let (u, v) = at(j);
                    source.drawn_top(0, face, u, v)
                };
                let mut last = h(0);
                if (last - h(8)).abs() < 20. {
                    continue;
                }
                for j in 1..=8 {
                    let next = h(j);
                    if (next - last).abs() >= 20. {
                        walls.push((face, at(j - 1)));
                        break;
                    }
                    last = next;
                }
                if walls.len() == COUNT / 3 {
                    break;
                }
            }
            assert_eq!(walls.len(), COUNT / 3);
        }
        for level in 0..=through {
            let mut rng = Rng::new(2026, u64::from(level));
            let s = f64::from(1u32 << level);
            let cell = |p: f64| ((o + p) / s).floor() as i64;
            for i in 0..COUNT {
                let mut face = Face::PosZ;
                let (x, z, h) = match self {
                    Self::Wooded if i.is_multiple_of(3) => {
                        let (wall_face, (x, z)) = walls[i / 3];
                        face = wall_face;
                        let (x, z) = (x >> level, z >> level);
                        (x, z, source.drawn_top(level, face, x, z) - 0.5)
                    }
                    Self::Cliff => {
                        // The straddling cell may fall on either side of the
                        // cliff. Target the larger actual jump at y=0.
                        let x = if i % 3 == 0 {
                            source.row(level, Face::PosX, 0.0, false) - 1
                        } else {
                            cell(r - rng.range_f64(s, s + 1024.0))
                        };
                        let z = cell(0.0);
                        let [a, b, c] =
                            [z - 1, z, z + 1].map(|v| source.drawn_top(level, face, x, v));
                        let (z, low, high) = if b - a > c - b {
                            (z, a, b)
                        } else {
                            (z + 1, b, c)
                        };
                        assert!(high > low, "missing cliff at L{level} x={x}");
                        (x, z, low + (high - low) * rng.range_f64(0.15, 0.85))
                    }
                    Self::Islands => {
                        // Hit a top or underside, including both faces of the arch cap.
                        let cap = i % 3 == 2;
                        let x = if cap {
                            rng.range_f64(760., 840.)
                        } else {
                            rng.range_f64(-300., 300.)
                        };
                        let y = if cap { 0. } else { rng.range_f64(-300., 300.) };
                        let h = [250.5, 1240.5, 96.5, 409.5, 1399.5, 159.5][i % 6];
                        (cell(x), cell(y), h)
                    }
                    _ => {
                        let extent = match self {
                            Self::Blades => 256.,
                            Self::Forms if i < COUNT / 3 => 512.,
                            _ => {
                                face = Face::ALL[i % 6];
                                r - 600.
                            }
                        };
                        let x = cell(rng.range_f64(-extent, extent));
                        let z = cell(rng.range_f64(-extent, extent));
                        let top = source.drawn_top(level, face, x, z);
                        (x, z, top - 0.5)
                    }
                };
                let mut pos = IVec3::ZERO;
                pos[face.u_axis()] = x as i32;
                pos[face.v_axis()] = z as i32;
                let row = source.row(level, face, h, false) as i32;
                pos[face.axis()] = if face.is_negative() { -row - 1 } else { row };
                keys.push(LodKey::new(level, pos >> CHUNK_BITS));
            }
        }
        keys
    }
}

#[test]
#[ignore = "G3 with one third of every level targeted at measured Heimat walls"]
#[allow(clippy::print_stdout)]
fn wooded_cliffs() {
    let src = trials::heimat().render_cover();
    let keys = Route::Wooded.keys(&src, src.cube().root_level());
    let singles = measure(&src, &keys, false, true);
    let families = measure(&src, &keys, true, true);
    println!("wooded 34³ {}", report(&singles, COUNT));
    println!("wooded 66³ {}", report(&families, FAMILIES));
    assert!(
        singles
            .as_chunks::<COUNT>()
            .0
            .iter()
            .all(|s| stats(s).0 <= 3.)
            && stats(&singles).1 <= 6.
    );
    assert!(
        families
            .as_chunks::<FAMILIES>()
            .0
            .iter()
            .all(|s| stats(s).0 <= 12.)
    );
}

fn measure(source: &LandSource, keys: &[LodKey], families: bool, check_surface: bool) -> Vec<f64> {
    let mut requests = Vec::new();
    for (i, &key) in keys.iter().enumerate() {
        let region = if families {
            if i % COUNT >= FAMILIES || key.level == source.cube().root_level() {
                continue;
            }
            let min = key.parent().unwrap().pos * 64 - IVec3::ONE;
            IAabb::new(min, min + IVec3::splat(66))
        } else {
            padded_cells(key)
        };
        requests.push((key.level, region));
    }
    let mut out = vec![BlockStateId::AIR; if families { 66 * 66 * 66 } else { 34 * 34 * 34 }];
    for &(level, region) in requests.iter().take(20) {
        source.fill(level, region, &mut out, &|| false).unwrap();
    }
    let mut best = vec![f64::INFINITY; requests.len()];
    for pass in 0..2 {
        for (i, &(level, region)) in requests.iter().enumerate() {
            let start = Instant::now();
            source.fill(level, region, &mut out, &|| false).unwrap();
            best[i] = det::min(best[i], start.elapsed().as_secs_f64() * 1000.);
            black_box(&out);
            if pass == 1 && check_surface {
                assert!(
                    out.contains(&BlockStateId::AIR) && out.iter().any(|&v| v != BlockStateId::AIR),
                    "timed box missed the surface at L{level} {region:?}"
                );
            }
        }
    }
    best
}
