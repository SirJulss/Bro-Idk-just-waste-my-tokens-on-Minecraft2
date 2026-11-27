//! Release benchmarks: generation time per padded chunk (34³ cells, what the mesher reads) at
//! levels 0–3, for surface chunks and for chunks deep below the ground, and the cost of
//! `classify`; and the start-up of a world like cp-app's hills scene, chunk by chunk as a
//! streaming job does it (contract §9 target: generation <= 3 ms per chunk).
//!
//! Not part of the normal test run; start them explicitly in a release build:
//! `cargo test -p cp-worldgen --release --test worldgen -- --ignored --nocapture timing`.
//! Timings taken while other builds run on the machine are not reliable.

use std::hint::black_box;
use std::time::Instant;

use cp_core::coords::LodKey;
use cp_core::det;
use cp_core::ids::BlockStateId;
use cp_core::math::IVec3;
use cp_voxel::{BaseSource, NodeClass, padded_cells, region_volume};
use cp_worldgen::{HillsConfig, HillsSource, TREE_CANOPY_MAX_LEVEL, TREE_MAX_HEIGHT};

use crate::common::{flags, hills, palette, structures};

/// Surface chunks of `level` along a line through hills, forests, lake shores and ridges.
fn surface_keys(source: &cp_worldgen::HillsSource, level: u8) -> Vec<LodKey> {
    (0..64)
        .map(|i| {
            let (x, z) = (i * 97 - 3000, (i * 53) % 2000 - 1000);
            LodKey::containing(level, IVec3::new(x, source.ground_top(x, z), z))
        })
        .collect()
}

/// The same keys moved by `chunks` chunks along y.
fn shifted(keys: &[LodKey], chunks: i32) -> Vec<LodKey> {
    keys.iter()
        .map(|key| LodKey::new(key.level, key.pos + IVec3::Y * chunks))
        .collect()
}

/// Mean milliseconds per call of `work` over `keys`; the best of five passes.
fn best_mean_ms(keys: &[LodKey], mut work: impl FnMut(LodKey)) -> f64 {
    let mut best = f64::INFINITY;
    for _ in 0..5 {
        let start = Instant::now();
        for &key in keys {
            work(key);
        }
        let mean = start.elapsed().as_secs_f64() * 1.0e3 / keys.len() as f64;
        best = cp_core::det::min(best, mean);
    }
    best
}

#[test]
#[ignore = "benchmark: run in release with -- --ignored --nocapture timing"]
// The report is the point of a benchmark; nothing else in the crate prints.
#[allow(clippy::print_stdout)]
fn timing_padded_chunks() {
    let source = hills(42);
    let mut out = vec![BlockStateId::AIR; region_volume(padded_cells(LodKey::lod0(IVec3::ZERO)))];
    println!("cp-worldgen timing (release build expected), hills seed 42, 64 chunks per row:");
    for level in 0..=3_u8 {
        let keys = surface_keys(&source, level);
        let mut fill = |keys: &[LodKey]| {
            best_mean_ms(keys, |key| {
                source
                    .fill(level, padded_cells(key), &mut out, &|| false)
                    .unwrap();
                black_box(&out);
            })
        };
        // Surface chunks, and chunks four chunks below them (deep stone).
        let (surface_fill, deep_fill) = (fill(&keys), fill(&shifted(&keys, -4)));
        let classify = |keys: &[LodKey]| {
            best_mean_ms(keys, |key| {
                black_box(source.classify(key));
            })
        };
        // The surface chunks, the chunks right above them (empty unless a tree or the
        // neighbouring ground reaches in) and the sky four chunks up.
        let surface = classify(&keys);
        let above = classify(&shifted(&keys, 1));
        let sky = classify(&shifted(&keys, 4));
        println!(
            "  level {level}: fill {surface_fill:.3} ms per padded chunk (surface) / \
             {deep_fill:.3} ms (deep); classify {surface:.4} ms (surface) / {above:.4} ms \
             (one chunk up) / {sky:.4} ms (sky)"
        );
    }
    let field = structures();
    let keys: Vec<LodKey> = (0..4).map(|x| LodKey::lod0(IVec3::new(x, 0, 0))).collect();
    let fill = best_mean_ms(&keys, |key| {
        field
            .fill(0, padded_cells(key), &mut out, &|| false)
            .unwrap();
        black_box(&out);
    });
    println!("  structure field level 0: fill {fill:.3} ms per padded chunk");
}

/// The landscape of cp-app's hills scene (taller ridges with snow) with its world seed.
fn scene_hills() -> HillsSource {
    let config = HillsConfig {
        hill_amplitude: 26.0,
        ridge_height: 96.0,
        snow_line: 64.0,
        ..HillsConfig::default()
    };
    HillsSource::new(0x00C0_FFEE_2026, config, palette(), &flags()).expect("valid scene hills")
}

/// The heights (m) that chunks of `level` cover in the scene's plan (cp-app `HillsScene::vertical`).
fn vertical(source: &HillsSource, level: u8) -> (f64, f64) {
    let (low, high) = source.height_bounds(level);
    let cell = f64::from(1_u32 << level);
    let trees = if level <= TREE_CANOPY_MAX_LEVEL {
        f64::from(TREE_MAX_HEIGHT) + 2.0 * cell
    } else {
        0.0
    };
    (
        det::min(low, 0.0) - 2.0 * cell - 4.0,
        det::max(high, 0.0) + trees + cell,
    )
}

/// The chunks of the scene's plan around `eye` (cp-app `lod::plan_columns`: level 0 to 512 m,
/// rings twice as wide per level, up to level 6 and 8 km), every `stride`-th column, in column
/// order and bottom to top within a column, as the scene's batch queues them.
fn scene_plan(source: &HillsSource, eye: [f64; 3], stride: usize) -> Vec<LodKey> {
    let (top, reach) = (6_u8, 8192.0);
    let level_for = |distance: f64| {
        if distance <= 512.0 {
            return 0;
        }
        let rings = det::ln(distance / 512.0) / det::ln(2.0);
        let level = det::max(rings.ceil(), 1.0);
        if level >= f64::from(top) {
            top
        } else {
            level as u8
        }
    };
    let root = f64::from(32_u32 << top);
    let span = |v: f64| ((v - reach) / root).floor() as i32..=((v + reach) / root).floor() as i32;
    let mut stack: Vec<(u8, i32, i32)> = span(eye[0])
        .flat_map(|x| span(eye[2]).map(move |z| (top, x, z)))
        .collect();
    let mut columns = Vec::new();
    while let Some((level, x, z)) = stack.pop() {
        let extent = f64::from(32_u32 << level);
        let (lo_x, lo_z) = (f64::from(x) * extent, f64::from(z) * extent);
        let dx = det::max(det::max(lo_x - eye[0], eye[0] - (lo_x + extent)), 0.0);
        let dz = det::max(det::max(lo_z - eye[2], eye[2] - (lo_z + extent)), 0.0);
        let horizontal = (dx * dx + dz * dz).sqrt();
        if horizontal > reach {
            continue;
        }
        let (low, high) = vertical(source, level);
        let dy = det::max(det::max(low - eye[1], eye[1] - high), 0.0);
        let distance = (horizontal * horizontal + dy * dy).sqrt();
        if level > level_for(distance) {
            stack.extend(
                [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(i, j)| (level - 1, 2 * x + i, 2 * z + j)),
            );
        } else {
            columns.push((distance, level, x, z));
        }
    }
    columns.sort_by(|a, b| {
        a.0.total_cmp(&b.0)
            .then((a.1, a.2, a.3).cmp(&(b.1, b.2, b.3)))
    });
    let mut keys = Vec::new();
    for &(_, level, x, z) in columns.iter().step_by(stride) {
        let (low, high) = vertical(source, level);
        let extent = f64::from(32_u32 << level);
        for y in (low / extent).floor() as i32..=(high / extent).floor() as i32 {
            keys.push(LodKey::new(level, IVec3::new(x, y, z)));
        }
    }
    keys
}

#[test]
#[ignore = "benchmark: run in release with -- --ignored --nocapture timing"]
// The report is the point of a benchmark; nothing else in the crate prints.
#[allow(clippy::print_stdout)]
fn timing_scene_startup() {
    // Every third column of the world of the valley camera, chunk by chunk on one thread:
    // classify, and fill the padded region unless Empty (what cp-app's build jobs do). The
    // chunks of a column follow each other here, so they share their column's heights and
    // features; the scene's batch runs them on several workers at once.
    let source = scene_hills();
    let keys = scene_plan(&source, [1144.5, 10.7, 2701.5], 3);
    let mut out = vec![BlockStateId::AIR; region_volume(padded_cells(LodKey::lod0(IVec3::ZERO)))];
    // Per level: generated chunks, empty ones, milliseconds of the generated and of the empty.
    let mut levels = [(0_usize, 0_usize, 0.0_f64, 0.0_f64); 7];
    for &key in &keys {
        let start = Instant::now();
        let class = source.classify(key);
        let level = &mut levels[usize::from(key.level)];
        if class == NodeClass::Empty {
            level.1 += 1;
            level.3 += start.elapsed().as_secs_f64() * 1.0e3;
            continue;
        }
        source
            .fill(key.level, padded_cells(key), &mut out, &|| false)
            .unwrap();
        black_box(&out);
        level.0 += 1;
        level.2 += start.elapsed().as_secs_f64() * 1.0e3;
    }
    println!(
        "cp-worldgen scene start-up (release build expected), valley camera, every 3rd column:"
    );
    let (mut chunks, mut total) = (0, 0.0);
    for (level, &(generated, empty, ms, empty_ms)) in levels.iter().enumerate() {
        if generated + empty == 0 {
            continue;
        }
        println!(
            "  level {level}: {generated} generated, {:.3} ms each; {empty} empty, {:.3} ms each",
            ms / generated.max(1) as f64,
            empty_ms / empty.max(1) as f64
        );
        chunks += generated;
        total += ms;
    }
    println!(
        "  all levels: {chunks} generated chunks, {:.3} ms per chunk",
        total / chunks.max(1) as f64
    );
}
