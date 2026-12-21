//! CPU diagnostic for GELAENDE §3.5. Run alone on an idle machine:
//! Measure the padded fill and refinement together, excluding classification and meshing.

use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use cp_core::{coords::LodKey, face::Face, hash::Rng, ids::BlockStateId, math::DVec3};
use cp_voxel::{
    FamilyScratch, NodeClass, PADDED_VOLUME, PaddedChunk, VoxelSnapshot, VoxelWorld, WorldConfig,
};
use cp_worldgen::{CubeShape, land::LandSource};

use super::class_of_cells;
use crate::produce::tests_support::{hills_tables, hills_world};
use crate::{CubeFrame, land_mesh_source, subdivision::Samples};

const COUNT: usize = 60;
const FAMILIES: usize = 12;

#[test]
#[ignore = "release CPU diagnostic of covered Heimat fills including L4 refinement"]
fn heimat_job_fills() {
    let tables = hills_tables();
    let shape = CubeShape {
        edge: 40960,
        grid_offset: 1365,
        sea_level: 0.,
    };
    let cube = CubeFrame {
        centre: DVec3::splat(f64::from(shape.grid_offset)),
        half_edge: f64::from(shape.edge) / 2.,
    };
    let source = LandSource::from_toml(
        14159,
        shape,
        include_str!("../../../../cp-worldgen/content/base/land/heimat.toml"),
        |key| {
            let name = key.strip_prefix("cubeplanet:")?.trim_end_matches("_oak");
            tables
                .state_keys
                .iter()
                .position(|k| k.strip_prefix("test:") == Some(name))
                .map(|id| BlockStateId(id as u32))
        },
        &tables.flags,
    )
    .unwrap();
    let world = VoxelWorld::new(
        land_mesh_source(Arc::new(source.cover_from_three()), cube),
        hills_world(14159).tables().clone(),
        WorldConfig::for_root_level(shape.root_level()),
    );
    let snapshot = world.snapshot();
    let keys = route(&source, &cube, &snapshot);
    let mut samples = Samples::default();
    let mut buffer = Some(vec![BlockStateId::AIR; PADDED_VOLUME].into_boxed_slice());
    measure("single", &keys, COUNT, |key| {
        let start = Instant::now();
        let chunk = samples
            .single(&snapshot, key, Some(&cube), buffer.take().unwrap(), &|| {
                false
            })
            .unwrap();
        let fill = start.elapsed().as_secs_f64();
        let patches = refine(&snapshot, &samples, &chunk);
        buffer = Some(chunk.into_parts().1);
        (fill, patches)
    });
    let parents: Vec<_> = keys
        .as_chunks::<COUNT>()
        .0
        .iter()
        .take(usize::from(shape.root_level()))
        .flat_map(|level| level[..FAMILIES].iter().map(|k| k.parent().unwrap()))
        .collect();
    let mut scratch = FamilyScratch::new();
    measure("family", &parents, FAMILIES, |parent| {
        let start = Instant::now();
        let chunks = samples
            .family(&snapshot, parent, Some(&cube), &mut scratch, &|| false)
            .unwrap();
        let fill = start.elapsed().as_secs_f64();
        let mut patches = 0.;
        for chunk in chunks {
            patches += refine(&snapshot, &samples, &chunk);
            scratch.recycle(chunk);
        }
        (fill, patches)
    });
}

fn refine(snapshot: &VoxelSnapshot, samples: &Samples, chunk: &PaddedChunk) -> f64 {
    if class_of_cells(chunk.cells(), &snapshot.tables().flags) == NodeClass::Empty {
        return 0.;
    }
    let start = Instant::now();
    let key = chunk.key();
    let patches = samples.patches(key);
    black_box(&patches);
    start.elapsed().as_secs_f64()
}

// Like the wooded-cliffs trial, force one third of every level onto L0 walls.
// Check the covered chunk before timing it: coarse ground can cross a chunk boundary.
fn route(source: &LandSource, cube: &CubeFrame, snapshot: &VoxelSnapshot) -> Vec<LodKey> {
    let mut rng = Rng::new(14159, 337);
    let extent = cube.half_edge - 100.;
    let mut walls = Vec::new();
    for i in 0..8_000_000 {
        let face = Face::ALL[i % 6];
        let x = rng.range_f64(-extent, extent).floor();
        let z = rng.range_f64(-extent, extent).floor();
        let at = |j| if i % 12 < 6 { (x + j, z) } else { (x, z + j) };
        let h = |j| {
            let (a, b) = at(j);
            source.column_top(face, a, b)
        };
        if (h(0.) - h(8.)).abs() >= 20. {
            for j in 0..8 {
                let j = f64::from(j);
                if (h(j) - h(j + 1.)).abs() >= 20. {
                    walls.push((face, at(j)));
                    break;
                }
            }
        }
        if walls.len() == COUNT / 3 {
            break;
        }
    }
    assert_eq!(walls.len(), COUNT / 3);
    let mut keys = Vec::new();
    for level in 0..=source.cube().root_level() {
        let mut rng = Rng::new(2026, u64::from(level));
        for i in 0..COUNT {
            let (face, (a, b)) = if i.is_multiple_of(3) {
                walls[i / 3]
            } else {
                let mut coord = || rng.range_f64(-extent, extent);
                (Face::ALL[i % 6], (coord(), coord()))
            };
            let mut p = cube.centre;
            p[face.u_axis()] += a;
            p[face.v_axis()] += b;
            let height = cube.half_edge + source.column_top(face, a, b) - 0.5;
            p += face.normal().as_dvec3() * height;
            let key = LodKey::containing(level, p.floor().as_ivec3());
            let key = [0, 1, -1]
                .map(|step| LodKey::new(level, key.pos + step * face.normal()))
                .into_iter()
                .find(|&k| {
                    let chunk = snapshot.sample_padded(k);
                    chunk.cells().contains(&BlockStateId::AIR)
                        && class_of_cells(chunk.cells(), &snapshot.tables().flags)
                            != NodeClass::Empty
                })
                .expect("surface in the target chunk or its neighbour");
            keys.push(key);
        }
    }
    keys
}

// Match the land trials: keep the faster complete job of two passes after warmup.
#[allow(clippy::print_stdout)]
fn measure(label: &str, keys: &[LodKey], n: usize, mut run: impl FnMut(LodKey) -> (f64, f64)) {
    for &key in &keys[..20] {
        run(key);
    }
    let mut best = vec![(f64::INFINITY, 0.); keys.len()];
    for _ in 0..2 {
        for (&key, time) in keys.iter().zip(&mut best) {
            let (fill, refine) = run(key);
            if fill + refine < time.0 + time.1 {
                *time = (fill, refine);
            }
        }
    }
    let report = |level: &str, times: &[(f64, f64)]| {
        let mut total: Vec<_> = times.iter().map(|(f, r)| (f + r) * 1000.).collect();
        total.sort_by(f64::total_cmp);
        let mean = total.iter().sum::<f64>() / total.len() as f64;
        let p99 = total[((total.len() - 1) * 99 + 50) / 100];
        let fill = times.iter().map(|t| t.0).sum::<f64>() * 1000. / total.len() as f64;
        println!(
            "{label} {level} mean/P99 {mean:.3}/{p99:.3} ms (fill {fill:.3} + refine {:.3})",
            mean - fill
        );
    };
    for (level, times) in best.chunks_exact(n).enumerate() {
        report(&format!("L{level}"), times);
    }
    report("pooled", &best);
}
