//! Release benchmark of the cube hills (STREAMING.md §4.9, gate A12): padded fill ≤ 3.0 ms mean
//! and ≤ 6.0 ms p99 over 300 surface chunks of levels 0–6, family fill (66³ cells, the eight
//! padded children of one parent) ≤ 12 ms mean, i.e. ≤ 1.5 ms per child, and meshing ≤ 0.2 ms
//! mean. The 300 chunks lie inside the faces; the chunks on the edges and corners (two and three
//! owner faces) are held to the same fill limits as a sample of their own: 12 edge chunks and
//! the 8 corner chunks per level 0–6.
//!
//! Not part of the normal test run; start it explicitly in a release build:
//! `cargo test -p cp-worldgen --release --test worldgen -- --ignored --nocapture cube_timing`.
//! Timings taken while other builds run on the machine are not reliable.

use std::hint::black_box;
use std::time::Instant;

use cp_core::block::{BlockRender, RenderClass};
use cp_core::coords::LodKey;
use cp_core::det;
use cp_core::face::{Face, Orientation};
use cp_core::hash::Rng;
use cp_core::ids::{BlockStateId, MaterialId};
use cp_core::math::{DVec3, IAabb, IVec3};
use cp_mesh::{ChunkMesh, MeshInput, MeshTables, Mesher};
use cp_voxel::{BaseSource, padded_cells, region_volume};
use cp_worldgen::CubeHillsSource;

use crate::common::{
    CUBE_KEYS, HEIMAT, HEIMAT_SEED, cube_flags, cube_hills, cube_is_leaves, cube_key,
};

/// The lattice voxel of the surface of `level` at the chart point `(a, b)` of `face`: the cell
/// just below `H'_L` along the face normal.
pub fn surface_voxel(source: &CubeHillsSource, level: u8, face: Face, a: f64, b: f64) -> IVec3 {
    let o = f64::from(HEIMAT.grid_offset);
    let r = f64::from(HEIMAT.edge / 2);
    let height = source.surface_height_at(level, face, a, b);
    let mut p = [0.0; 3];
    let s = if face.is_negative() { -1.0 } else { 1.0 };
    p[face.axis()] = o + s * (r + height - 0.5);
    p[face.u_axis()] = o + a;
    p[face.v_axis()] = o + b;
    IVec3::new(
        p[0].floor() as i32,
        p[1].floor() as i32,
        p[2].floor() as i32,
    )
}

/// `count` chunks of `level` that hold the surface at random places of random faces (inside the
/// faces, away from edges).
pub fn surface_keys(source: &CubeHillsSource, level: u8, count: usize, seed: u64) -> Vec<LodKey> {
    let mut rng = Rng::new(seed, u64::from(level));
    let r = f64::from(HEIMAT.edge / 2) - 600.0;
    (0..count)
        .map(|i| {
            let face = Face::ALL[i % 6];
            let (a, b) = (rng.range_f64(-r, r), rng.range_f64(-r, r));
            LodKey::containing(level, surface_voxel(source, level, face, a, b))
        })
        .collect()
}

/// The chunk of `level` that holds the surface at the body point `q` of the cube's surface:
/// the coordinates with `|c| = R` pushed out by `H' − ½` (so edges and corners as well).
fn crest_key(source: &CubeHillsSource, level: u8, q: [f64; 3]) -> LodKey {
    let r = f64::from(HEIMAT.edge / 2);
    let face = Face::from_dominant_axis(DVec3::from_array(q));
    let height = source.surface_height_at(level, face, q[face.u_axis()], q[face.v_axis()]);
    let lift = |c: f64| {
        if c.abs() >= r {
            c.signum() * (r + height - 0.5)
        } else {
            c
        }
    };
    let p = DVec3::new(lift(q[0]), lift(q[1]), lift(q[2]))
        + DVec3::splat(f64::from(HEIMAT.grid_offset));
    LodKey::containing(level, p.floor().as_ivec3())
}

/// `count` chunks of `level` at random points of the twelve edges (at least 600 m from the
/// corners) and the chunks of the eight corners: the chunks with two and three owner faces.
fn crest_keys(source: &CubeHillsSource, level: u8, count: usize, seed: u64) -> Vec<LodKey> {
    let mut rng = Rng::new(seed, 100 + u64::from(level));
    let r = f64::from(HEIMAT.edge / 2);
    let sign = |rng: &mut Rng| if rng.range_u32(0, 2) == 0 { -1.0 } else { 1.0 };
    let mut keys: Vec<LodKey> = (0..count)
        .map(|i| {
            let along = i % 3;
            let mut q = [0.0; 3];
            q[(along + 1) % 3] = sign(&mut rng) * r;
            q[(along + 2) % 3] = sign(&mut rng) * r;
            q[along] = rng.range_f64(-(r - 600.0), r - 600.0);
            crest_key(source, level, q)
        })
        .collect();
    for corner in 0..8 {
        let s = |bit: usize| if corner & bit == 0 { -r } else { r };
        keys.push(crest_key(source, level, [s(1), s(2), s(4)]));
    }
    keys
}

/// Render tables of the cube registry: cubes, leaves as cutout, water as fluid.
fn render_tables() -> Vec<BlockRender> {
    (0..CUBE_KEYS.len())
        .map(|id| {
            let state = BlockStateId(id as u32);
            let class = match cube_key(state) {
                "test:air" => return BlockRender::NONE,
                "test:water" => RenderClass::Fluid,
                _ if cube_is_leaves(state) => RenderClass::Cutout,
                _ => RenderClass::Cube,
            };
            BlockRender::oriented(class, [MaterialId(id as u16); 6], Orientation::IDENTITY)
        })
        .collect()
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let index = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

fn sorted(mut values: Vec<f64>) -> Vec<f64> {
    values.sort_by(f64::total_cmp);
    values
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

/// Compare both versions in the same process, on identical padded chunks of all six faces.
/// Use the A12 warm-up and best of two passes, alternating the order of the sources.
#[test]
#[ignore = "release benchmark: --ignored --nocapture kiesel_timing"]
#[allow(clippy::print_stdout)]
fn kiesel_timing() {
    let sources = [false, true].map(crate::common::kiesel_impacts);
    let covers = sources.each_ref().map(CubeHillsSource::render_cover);
    let mut keys = Vec::new();
    let mut rng = Rng::new(2026, 12);
    for level in 0..=6 {
        for i in 0..60 {
            let face = Face::ALL[i % 6];
            let mut p = face.normal().as_dvec3() * 2749.5;
            p[face.u_axis()] = rng.range_f64(-2750.0, 2750.0);
            p[face.v_axis()] = rng.range_f64(-2750.0, 2750.0);
            keys.push(LodKey::containing(level, p.floor().as_ivec3()));
        }
    }
    let mut out = vec![BlockStateId::AIR; region_volume(padded_cells(keys[0]))];
    for (mode, pair) in [
        ("base", sources.each_ref().map(|s| s as &dyn BaseSource)),
        ("cover", covers.each_ref().map(|s| s as &dyn BaseSource)),
    ] {
        let mut times = [vec![], vec![]];
        for key in keys.iter().take(20).chain(&keys) {
            let mut best = [f64::INFINITY; 2];
            for i in [0, 1, 1, 0] {
                let start = Instant::now();
                pair[i]
                    .fill(key.level, padded_cells(*key), &mut out, &|| false)
                    .unwrap();
                best[i] = det::min(best[i], start.elapsed().as_secs_f64() * 1e3);
                black_box(&out);
            }
            for i in 0..2 {
                times[i].push(best[i]);
            }
        }
        for (i, samples) in times.iter().enumerate() {
            let measured = &samples[20..];
            let levels = measured
                .as_chunks::<60>()
                .0
                .iter()
                .map(|s| mean(s))
                .collect::<Vec<_>>();
            println!(
                "{mode} dry={} mean {:.3} ms p99 {:.3} ms L0-6 {:.3?}",
                i == 1,
                mean(measured),
                percentile(&sorted(measured.to_vec()), 0.99),
                levels
            );
        }
    }
}

/// Heimat as the game draws it: the gate above fills the plain source, while every distant chunk
/// on screen comes from [`CubeHillsSource::render_cover`], whose cells from level 4 on take the
/// highest of many fine heights.
#[test]
#[ignore = "release benchmark: --ignored --nocapture heimat_cover_timing"]
#[allow(clippy::print_stdout)]
fn heimat_cover_timing() {
    let source = cube_hills(HEIMAT_SEED);
    let cover = source.render_cover();
    let mut out = vec![BlockStateId::AIR; region_volume(padded_cells(LodKey::lod0(IVec3::ZERO)))];
    let mut all = Vec::new();
    for level in 0..=9_u8 {
        let mut times = Vec::new();
        for key in surface_keys(&source, level, 43, 2026) {
            let mut best = f64::INFINITY;
            for _ in 0..2 {
                let start = Instant::now();
                cover
                    .fill(key.level, padded_cells(key), &mut out, &|| false)
                    .unwrap();
                best = det::min(best, start.elapsed().as_secs_f64() * 1.0e3);
                black_box(&out);
            }
            times.push(best);
        }
        let times = sorted(times);
        println!(
            "  level {level}: covered fill {:.3} ms mean, max {:.3} ms",
            mean(&times),
            percentile(&times, 1.0)
        );
        if level <= 6 {
            all.extend(times);
        }
    }
    let all = sorted(all);
    println!(
        "  covered fill, levels 0-6: mean {:.3} ms, p99 {:.3} ms",
        mean(&all),
        percentile(&all, 0.99)
    );
}

/// The family region of `parent` (level ≥ 1): the cells `[64 · pos − 1, 64 · pos + 65)³` of
/// level `parent.level − 1`.
pub fn family_region(parent: LodKey) -> IAabb {
    let min = parent.pos * 64 - IVec3::ONE;
    IAabb::new(min, min + IVec3::splat(66))
}

#[test]
#[ignore = "benchmark: run in release with -- --ignored --nocapture cube_timing"]
// The report is the point of a benchmark; nothing else in the crate prints.
#[allow(clippy::print_stdout)]
fn cube_timing() {
    let source = cube_hills(HEIMAT_SEED);
    let flags = cube_flags();
    let render = render_tables();
    let cull_group = vec![0_u16; CUBE_KEYS.len()];
    let tables = MeshTables {
        flags: &flags,
        render: &render,
        cull_group: &cull_group,
    };
    // 300 surface chunks, levels 0–6 (43 per level, 42 on level 6).
    let mut keys = Vec::new();
    for level in 0..=6_u8 {
        let count = if level == 6 { 42 } else { 43 };
        keys.extend(surface_keys(&source, level, count, 2026));
    }
    assert_eq!(keys.len(), 300);
    let mut out = vec![BlockStateId::AIR; region_volume(padded_cells(LodKey::lod0(IVec3::ZERO)))];
    let mut mesher = Mesher::new();
    let mut mesh = ChunkMesh::new();
    // Warm-up (code and caches), then the best of two passes per chunk.
    for &key in keys.iter().take(20) {
        source
            .fill(key.level, padded_cells(key), &mut out, &|| false)
            .unwrap();
    }
    let mut fill_ms = vec![f64::INFINITY; keys.len()];
    let mut mesh_ms = vec![f64::INFINITY; keys.len()];
    let mut per_level = [(0.0_f64, 0_usize); 7];
    let mut quads = 0_usize;
    for pass in 0..2 {
        for (i, &key) in keys.iter().enumerate() {
            let start = Instant::now();
            source
                .fill(key.level, padded_cells(key), &mut out, &|| false)
                .unwrap();
            fill_ms[i] = det::min(fill_ms[i], start.elapsed().as_secs_f64() * 1.0e3);
            let input = MeshInput {
                cells: &out,
                authored: None,
                level: key.level,
                tables,
            };
            let start = Instant::now();
            mesher.mesh_into(&input, &mut mesh).unwrap();
            mesh_ms[i] = det::min(mesh_ms[i], start.elapsed().as_secs_f64() * 1.0e3);
            black_box(&mesh);
            if pass == 1 {
                quads += mesh.regular_len() + mesh.wall_len();
            }
        }
    }
    for (i, key) in keys.iter().enumerate() {
        let level = &mut per_level[usize::from(key.level)];
        level.0 += fill_ms[i];
        level.1 += 1;
    }
    // Families: ten surface parents per level 1–6.
    let mut family_ms = Vec::new();
    let mut family = vec![BlockStateId::AIR; 66 * 66 * 66];
    for level in 1..=6_u8 {
        for key in surface_keys(&source, level, 10, 7) {
            let region = family_region(key);
            let start = Instant::now();
            source
                .fill(level - 1, region, &mut family, &|| false)
                .unwrap();
            family_ms.push(start.elapsed().as_secs_f64() * 1.0e3);
            black_box(&family);
        }
    }
    // Edges and corners, best of two passes per chunk.
    let mut crest: Vec<(LodKey, bool)> = Vec::new();
    for level in 0..=6_u8 {
        let keys = crest_keys(&source, level, 12, 2026);
        crest.extend(keys.into_iter().enumerate().map(|(i, key)| (key, i >= 12)));
    }
    let mut crest_ms = vec![f64::INFINITY; crest.len()];
    for _ in 0..2 {
        for (i, &(key, _)) in crest.iter().enumerate() {
            let start = Instant::now();
            source
                .fill(key.level, padded_cells(key), &mut out, &|| false)
                .unwrap();
            crest_ms[i] = det::min(crest_ms[i], start.elapsed().as_secs_f64() * 1.0e3);
        }
    }
    let crest_part = |corner: bool| {
        sorted(
            crest
                .iter()
                .zip(&crest_ms)
                .filter(|((_, is_corner), _)| *is_corner == corner)
                .map(|(_, &ms)| ms)
                .collect(),
        )
    };
    let (edges, corners) = (crest_part(false), crest_part(true));
    let crests = sorted(crest_ms.clone());
    let (crest_mean, crest_p99) = (mean(&crests), percentile(&crests, 0.99));
    let fills = sorted(fill_ms);
    let (fill_mean, fill_p99) = (mean(&fills), percentile(&fills, 0.99));
    let meshes = sorted(mesh_ms);
    let mesh_mean = mean(&meshes);
    let families = sorted(family_ms);
    let family_mean = mean(&families);
    println!(
        "cp-worldgen cube timing (release build expected), Heimat seed {HEIMAT_SEED}, 300 \
         surface chunks of levels 0-6:"
    );
    for (level, (total, count)) in per_level.iter().enumerate() {
        println!(
            "  level {level}: padded fill {:.3} ms mean over {count} chunks",
            total / *count as f64
        );
    }
    println!(
        "  padded fill: mean {fill_mean:.3} ms, p50 {:.3} ms, p99 {fill_p99:.3} ms, max {:.3} ms",
        percentile(&fills, 0.5),
        fills[fills.len() - 1]
    );
    for corner in [false, true] {
        let name = if corner { "corner" } else { "edge" };
        let mut line = String::new();
        for level in 0..=6_u8 {
            let values: Vec<f64> = crest
                .iter()
                .zip(&crest_ms)
                .filter(|((key, is_corner), _)| *is_corner == corner && key.level == level)
                .map(|(_, &ms)| ms)
                .collect();
            line += &format!(" L{level} {:.3}", mean(&values));
        }
        println!("  {name} chunks, padded fill mean per level (ms):{line}");
    }
    println!(
        "  edges and corners: padded fill mean {crest_mean:.3} ms, p99 {crest_p99:.3} ms over {} \
         chunks (edges: mean {:.3} ms, p99 {:.3} ms over {}; corners: mean {:.3} ms, p99 {:.3} \
         ms over {})",
        crests.len(),
        mean(&edges),
        percentile(&edges, 0.99),
        edges.len(),
        mean(&corners),
        percentile(&corners, 0.99),
        corners.len()
    );
    println!(
        "  family fill (66^3, levels 0-5 children): mean {family_mean:.3} ms ({:.3} ms per \
         child), p99 {:.3} ms, max {:.3} ms over {} families",
        family_mean / 8.0,
        percentile(&families, 0.99),
        families[families.len() - 1],
        families.len()
    );
    println!(
        "  meshing: mean {mesh_mean:.3} ms, p99 {:.3} ms ({quads} quads in 300 chunks)",
        percentile(&meshes, 0.99)
    );
    // Ground-map texels (cp-app builds 6 × 640² of 64 m at start-up, STREAMING.md §8.1).
    let r = f64::from(HEIMAT.edge / 2);
    let start = Instant::now();
    let mut sum = 0_u64;
    for i in 0..60_000_u32 {
        let face = Face::ALL[(i % 6) as usize];
        let (a, b) = (
            -r + 32.0 + f64::from(i % 640) * 64.0,
            -r + 32.0 + f64::from((i / 640) % 640) * 64.0,
        );
        sum += u64::from(source.tint(face, a, b)[1]);
    }
    let tint_us = start.elapsed().as_secs_f64() * 1.0e6 / 60_000.0;
    black_box(sum);
    println!(
        "  tint: {tint_us:.2} us per texel, {:.2} s for 6 x 640^2 texels on one thread",
        tint_us * 6.0 * 640.0 * 640.0 * 1.0e-6
    );
    assert!(
        fill_mean <= 3.0,
        "padded fill mean {fill_mean:.3} ms > 3.0 ms"
    );
    assert!(fill_p99 <= 6.0, "padded fill p99 {fill_p99:.3} ms > 6.0 ms");
    assert!(
        crest_mean <= 3.0,
        "padded fill mean on edges and corners {crest_mean:.3} ms > 3.0 ms"
    );
    assert!(
        crest_p99 <= 6.0,
        "padded fill p99 on edges and corners {crest_p99:.3} ms > 6.0 ms"
    );
    assert!(
        family_mean <= 12.0,
        "family fill mean {family_mean:.3} ms > 12 ms"
    );
    assert!(mesh_mean <= 0.2, "meshing mean {mesh_mean:.3} ms > 0.2 ms");
}
