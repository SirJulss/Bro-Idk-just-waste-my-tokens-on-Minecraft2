//! CPU checks on the live land definition, without a device or a staged directory.
use super::*;
use cp_core::{
    det::{max, min, tan},
    face::Face,
    math::{DVec3, IVec3},
};
use cp_mesh::{ChunkMesh, Layer, MeshInput, Mesher};
use cp_stream::CubeFrame;
use cp_voxel::{VoxelSnapshot, VoxelWorld, WorldConfig};
use cp_worldgen::land::LandSource;

fn fixture() -> (Engine, Arc<LandSource>, CubeFrame) {
    let engine = Engine::new().unwrap();
    let (sys, id) = crate::universe::tests::home();
    let cube = sys.body(id).cube().unwrap();
    let input = include_str!("../../../../cp-worldgen/content/base/land/heimat.toml");
    let CubeSource::Land(land) =
        land_source(cube, engine.assets.registry(), &engine.tables.flags, input).unwrap()
    else {
        unreachable!()
    };
    (
        engine,
        land,
        CubeFrame {
            centre: DVec3::splat(cube.grid_offset.into()),
            half_edge: cube.half_edge(),
        },
    )
}

fn mesh(engine: &Engine, snapshot: &VoxelSnapshot, frame: &CubeFrame, key: LodKey) -> ChunkMesh {
    let sample = snapshot.sample_padded(key);
    let input = MeshInput {
        cells: sample.cells(),
        authored: sample.authored(),
        level: key.level,
        tables: crate::assets::mesh_tables(&engine.tables),
    };
    let patches = cp_stream::land_patches(&**snapshot.base(), key, Some(frame), &|| false).unwrap();
    let mut result = ChunkMesh::new();
    Mesher::new()
        .mesh_refined_into(&input, &patches, &mut result)
        .unwrap();
    result
}

fn snapshot(engine: &Engine, land: &LandSource) -> VoxelSnapshot {
    VoxelWorld::new(
        crate::scene::generators::land_cover(land),
        engine.assets.voxel_tables(),
        WorldConfig::default(),
    )
    .snapshot()
}

#[test]
fn land_mesh_bytes_repeat_across_runs_and_worker_counts() {
    let (engine, land, frame) = fixture();
    let (_, u, v) = land.start_point();
    let cell = (frame.centre
        + DVec3::new(u, v, frame.half_edge + land.column_top(Face::PosZ, u, v)))
    .floor()
    .as_ivec3();
    let keys =
        [0, 1, 2, 3, 4, 4, 5, 6].map(|level| LodKey::new(level, cell >> (u32::from(level) + 5)));
    let bake = |workers: usize| {
        let s = snapshot(&engine, &land);
        let mut bytes = keys.map(|_| Vec::new());
        std::thread::scope(|scope| {
            let engine = &engine;
            let s = &s;
            for (i, dst) in bytes.chunks_mut(keys.len() / workers).enumerate() {
                scope.spawn(move || {
                    let start = i * dst.len();
                    for (&key, b) in keys[start..].iter().zip(dst) {
                        let m = mesh(engine, s, &frame, key);
                        m.encode(b);
                    }
                });
            }
        });
        bytes
    };
    let a = bake(1);
    assert_eq!(a, bake(1));
    assert_eq!(a, bake(4));
    assert_eq!(a, bake(4));
}

// Trace vertical rays from above through every +Z quad on the L3 lattice.
// The L4 surface is rasterised from packed geometry, never from the
// subdivision rule being tested. A missing roof leaves a sentinel.
fn roof(
    s: &VoxelSnapshot,
    engine: &Engine,
    frame: &CubeFrame,
    land: &LandSource,
    x: i32,
    y: i32,
    last: i32,
) -> Vec<f64> {
    let mut heights = vec![f64::NEG_INFINITY; 64 * 64];
    let sea = frame.centre.z + frame.half_edge;
    for z in ((sea as i32 - 16) >> 9)..=last {
        let key = LodKey::new(4, IVec3::new(x, y, z));
        let m = mesh(engine, s, frame, key);
        for layer in Layer::ALL {
            for face in Face::ALL {
                assert!(
                    m.wall_quads(layer, face).len() <= 1024,
                    "{key:?} {layer:?} {face:?}"
                );
                assert!(m.regular_quads(layer, face).len() <= 32768);
            }
            for q in m.regular_quads(layer, Face::PosZ) {
                let [a, _, b, _] = q.corners_half();
                let plane = i64::from(z * 64 + a.z);
                let top = if plane % 2 == 0 {
                    land.plane(4, plane / 2) - frame.half_edge
                } else {
                    (land.plane(4, plane / 2) + land.plane(4, plane / 2 + 1)) * 0.5
                        - frame.half_edge
                };
                for v in a.y..b.y {
                    for u in a.x..b.x {
                        let h = &mut heights[(u + 64 * v) as usize];
                        *h = max(*h, top);
                    }
                }
            }
        }
    }
    assert!(
        heights.iter().all(|h| h.is_finite()),
        "open roof over {x},{y}"
    );
    heights
}

fn filled_roof(land: &LandSource, frame: &CubeFrame, x: i32, y: i32, l: u8) -> Vec<f64> {
    let n = 512 >> l;
    let first = (frame.centre.z + frame.half_edge) as i32 >> l;
    let d = (land.shape().unwrap().hull.max.z >> l) - first + 4;
    let b = IAabb::from_min_size(IVec3::new(x * n, y * n, first - 2), IVec3::new(n, n, d));
    let mut cells = vec![BlockStateId::AIR; cp_voxel::region_volume(b)];
    land.fill(l, b, &mut cells, &|| false).unwrap();
    (0..n * n)
        .map(|i| {
            let z = (0..d)
                .rfind(|z| !cells[(i % n + n * (z + d * (i / n))) as usize].is_air())
                .unwrap();
            land.plane(l, i64::from(first - 1 + z)) - frame.half_edge
        })
        .collect()
}

#[test]
fn l19_land_has_no_missing_roof_at_the_sea_cliff_or_cube_edge() {
    let (engine, land, frame) = fixture();
    let s = snapshot(&engine, &land);
    let cover = land.cover_from_three();
    let o = frame.centre.x as i32;
    let r = frame.half_edge as i32;
    for (x, y) in [
        (0, 0),
        (-894, 2616),
        (789, -755),
        (r - 512, 0),
        (-r + 512, 0),
        (0, r - 512),
    ] {
        let (x, y) = ((x + o) >> 9, (y + o) >> 9);
        let c = filled_roof(&cover, &frame, x, y, 3);
        let last = ((c.iter().copied().fold(0., max) as i32 + o + r + 512) >> 9).max((o + r) >> 9);
        let h = roof(&s, &engine, &frame, &cover, x, y, last);
        for (i, (&h, &child)) in h.iter().zip(&c).enumerate() {
            let u = x * 512 - o + (i % 64) as i32 * 8 + 4;
            let v = y * 512 - o + (i / 64) as i32 * 8 + 4;
            let ground = land.column_top(Face::PosZ, f64::from(u) + 0.5, f64::from(v) + 0.5);
            assert!(
                h >= ground.min(child),
                "L19 at {u},{v}: {h} below L0 {ground} and L3 {child}"
            );
        }
    }
}

#[test]
fn land_edits_reopen_from_disk_and_rebuild_the_pyramid() {
    use crate::scene::cube::edits;
    use cp_save::{PackConfig, PackStore};
    use cp_voxel::CellEdit;
    let (engine, land, frame) = fixture();
    let source = CubeSource::Land(Arc::clone(&land));
    let reg = engine.assets.registry();
    let (_, u, v) = land.start_point();
    let foot = (frame.centre
        + DVec3::new(u, v, frame.half_edge + land.column_top(Face::PosZ, u, v)))
    .floor()
    .as_ivec3();
    let new = || {
        VoxelWorld::new(
            crate::scene::generators::land_cover(&land),
            engine.assets.voxel_tables(),
            WorldConfig::default(),
        )
    };
    let mut original = new();
    let edits = [
        CellEdit {
            cell: foot - IVec3::Z,
            state: BlockStateId::AIR,
        },
        CellEdit {
            cell: foot + IVec3::X * 64 + IVec3::Z * 64,
            state: land.palette(Face::PosZ).log,
        },
    ];
    assert_eq!(original.apply(&edits).changed_cells, 2);
    assert_ne!(original.base().identity(), land.identity());
    let path = std::env::temp_dir().join(format!("terrain-edits-{}", std::process::id()));
    std::fs::create_dir(&path).unwrap();
    {
        let w = PackStore::open(&path, PackConfig::default()).unwrap();
        edits::save(&w, reg, &source, &original.snapshot()).unwrap();
    }
    let mut restored = new();
    {
        let r = PackStore::open_read_only(&path).unwrap();
        let bytes = r.get(b"terrain/edits/v1").unwrap().unwrap();
        let saved: toml::Value = toml::from_str(std::str::from_utf8(&bytes).unwrap()).unwrap();
        assert_eq!(
            saved["identity"].as_str().unwrap(),
            format!("{:016x}", land.identity().stable_hash())
        );
        let data = edits::load(&r, reg, &source, &restored.snapshot()).unwrap();
        // A world without the L3 cover or L4 mesh envelope has the same L0 edits.
        let plain = VoxelWorld::new(
            source.base(),
            engine.assets.voxel_tables(),
            WorldConfig::default(),
        );
        assert_eq!(
            edits::load(&r, reg, &source, &plain.snapshot()).unwrap(),
            data
        );
        assert_eq!(restored.apply(&data).changed_cells, 2);
        // The live default is now this same land. Select the previous hills
        // explicitly, with the same registry, seed and lattice.
        let (sys, id) = crate::universe::tests::home();
        let other_source = cube_source_with(
            sys.body(id),
            reg,
            &engine.tables.flags,
            Some(CubeGenerator::Hills),
            true,
        )
        .unwrap();
        let other = other_source.base();
        assert_ne!(other.identity(), land.identity());
        let old = VoxelWorld::new(other, engine.assets.voxel_tables(), WorldConfig::default());
        assert!(edits::load(&r, reg, &source, &old.snapshot()).is_err());
        let err = edits::load(&r, reg, &other_source, &old.snapshot()).unwrap_err();
        assert!(err.to_string().contains("incompatible terrain generator"));

        let changed = LandSource::new_with_palettes(
            land.identity().seed ^ 1,
            land.cube(),
            land.definition().clone(),
            *land.palettes(),
            &engine.tables.flags,
        )
        .unwrap();
        let current = changed.identity().stable_hash();
        let changed = CubeSource::Land(Arc::new(changed));
        let world = VoxelWorld::new(
            changed.base(),
            engine.assets.voxel_tables(),
            WorldConfig::default(),
        );
        let err = edits::load(&r, reg, &changed, &world.snapshot())
            .unwrap_err()
            .to_string();
        assert!(err.contains(&format!(
            "saved hash {:016x}",
            land.identity().stable_hash()
        )));
        assert!(err.contains(&format!("current hash {current:016x}")));
    }
    std::fs::remove_dir_all(path).unwrap();
    let a = original.edits().layers();
    let b = restored.edits().layers();
    assert_eq!(a.len(), b.len());
    assert!(a.iter().any(|(k, _)| k.level > 0));
    for ((k, a), (l, b)) in a.into_iter().zip(b) {
        assert_eq!(k, l);
        for i in 0..32 * 32 * 32 {
            assert_eq!(a.get(i), b.get(i));
        }
    }
}

#[test]
fn frozen_scene_quads_keep_their_eight_bytes() {
    use crate::scene::{generators::cube_source, hills};
    use cp_worldgen::{HillsSource, StructureField};
    let (engine, sys, home) = crate::universe::tests::frozen();
    let def = sys.body(home);
    let cube = def.cube().unwrap();
    let flags = &engine.tables.flags;
    let centre = IVec3::splat(cube.grid_offset);
    let at = centre + IVec3::Z * (cube.edge / 2) as i32;
    let frame = CubeFrame {
        centre: centre.as_dvec3(),
        half_edge: cube.half_edge(),
    };
    let cases: [(Arc<dyn BaseSource>, IVec3); 5] = [
        (
            Arc::new(
                HillsSource::new(
                    hills::HILLS_SEED,
                    hills::landscape(),
                    engine.assets.palette().unwrap(),
                    flags,
                )
                .unwrap(),
            ),
            IVec3::ZERO,
        ),
        (
            Arc::new(StructureField::new(1, engine.assets.palette().unwrap(), flags).unwrap()),
            IVec3::ZERO,
        ),
        (
            cube_source(
                def,
                engine.assets.registry(),
                flags,
                Some(CubeGenerator::Flat),
            )
            .unwrap()
            .base(),
            at,
        ),
        (
            cube_source(
                def,
                engine.assets.registry(),
                flags,
                Some(CubeGenerator::Hills),
            )
            .unwrap()
            .base(),
            at,
        ),
        (render(&sys, home, &engine).unwrap().1, at),
    ];
    for (base, origin) in cases {
        let s =
            VoxelWorld::new(base, engine.assets.voxel_tables(), WorldConfig::default()).snapshot();
        let mut count = 0;
        for l in [0, 3, 4] {
            for dy in -1..=1 {
                let key = LodKey::containing(l, origin + IVec3::splat(dy * (32 << l)));
                let m = mesh(&engine, &s, &frame, key);
                for layer in Layer::ALL {
                    for &q in m.layer_quads(layer) {
                        assert!(!q.is_half());
                        // Independent pre-extension layout from the E2 contract.
                        let [x, y, z] = q.cell().map(u32::from);
                        let old0 = x
                            | y << 5
                            | z << 10
                            | u32::from(q.width() - 1) << 15
                            | u32::from(q.height() - 1) << 20
                            | (q.face() as u32) << 25;
                        let old1 = u32::from(q.material().0)
                            | u32::from(q.uv_rot()) << 16
                            | u32::from(q.is_authored()) << 18
                            | u32::from(q.payload()) << 19;
                        assert_eq!(
                            [old0, old1].map(u32::to_le_bytes),
                            [q.w0, q.w1].map(u32::to_le_bytes)
                        );
                        assert_eq!(q.corners_half(), q.corners().map(|p| p * 2));
                        count += 1;
                    }
                }
            }
        }
        assert!(count > 0, "{:?}", s.base().identity());
    }
}

const WIDTH: usize = 192;
#[derive(Clone, Copy, PartialEq)]
struct Hit {
    row: f64,
    depth: f64,
}

impl Hit {
    const SKY: Self = Self {
        row: 1080.,
        depth: f64::INFINITY,
    };

    fn first(self, other: Self) -> Self {
        if self.row < other.row || (self.row == other.row && self.depth < other.depth) {
            self
        } else {
            other
        }
    }
}

/// Rasterise a 512 m cube's columns by clipping each pixel column's
/// horizontal ray to each cell, then finding the first pixel-centre ray
/// through that solid interval. Depth is along +Y in metres.
fn project(heights: &[f64], level: u8, floor: f64, focal: f64) -> [Hit; WIDTH] {
    let n = 512_usize >> level;
    let s = f64::from(1u32 << level);
    std::array::from_fn(|px| {
        let slope = (px as f64 + 0.5 - WIDTH as f64 * 0.5) / focal;
        let mut best = Hit::SKY;
        for y in 0..n {
            let d = 16. * focal / 6. + y as f64 * s;
            let a = (256. + d * slope) / s;
            let b = (256. + (d + s) * slope) / s;
            for x in min(a, b).floor() as usize..(max(a, b).ceil() as usize).min(n) {
                let top = min(heights[x + y * n], floor + 512.);
                if top <= floor {
                    continue;
                }
                let left = x as f64 * s - 256.;
                let (u, v) = (left / slope, (left + s) / slope);
                let near = max(d, min(u, v));
                let far = min(d + s, max(u, v));
                let depth = if top >= 0. { near } else { far };
                let row = (539.5 - focal * top / depth).ceil();
                let vertical = (539.5 - row) / focal;
                let enter = max(near, min(floor / vertical, top / vertical));
                let exit = min(far, max(floor / vertical, top / vertical));
                if enter <= exit {
                    best = best.first(Hit { row, depth: enter });
                }
            }
        }
        best
    })
}

#[derive(Default)]
struct A10 {
    shifts: Vec<[f64; 2]>,
    families: usize,
}

impl A10 {
    fn record(&mut self, p: &[f64], c: &[f64], sea: f64) {
        let focal = 540. / tan(std::f64::consts::FRAC_PI_3 * 0.5);
        let layer = |h: f64| ((h + sea) / 512.).floor() as i32;
        let values = p.iter().chain(c).copied();
        let first = layer(values.clone().fold(f64::INFINITY, min)) - 1;
        let last = layer(values.fold(f64::NEG_INFINITY, max));
        let floor = |z: i32| f64::from(512 * z) - sea;
        let parents: Vec<_> = (first..=last)
            .map(|z| project(p, if p.len() == 1024 { 4 } else { 3 }, floor(z), focal))
            .collect();
        for (i, parent) in parents.iter().enumerate() {
            let children = project(c, 3, floor(first + i as i32), focal);
            let others = |px: usize| {
                parents
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| *j != i)
                    .fold(Hit::SKY, |best, (_, layer)| best.first(layer[px]))
            };
            let a = std::array::from_fn::<_, WIDTH, _>(|px| parent[px].first(others(px)));
            let b = std::array::from_fn::<_, WIDTH, _>(|px| children[px].first(others(px)));
            let rows = |s: [Hit; WIDTH]| s.map(|h| Some(h.row as u32));
            let dist = crate::metrics::skyline_distances(&rows(a), &rows(b), 1080);
            let start = self.shifts.len();
            for px in 0..WIDTH {
                assert!(a[px] != Hit::SKY && b[px] != Hit::SKY);
                let depth = if a[px] == parent[px] {
                    a[px].depth
                } else if b[px] == children[px] {
                    b[px].depth
                } else {
                    continue;
                };
                let scale = depth / (16. * focal);
                self.shifts.push([
                    (a[px].row - b[px].row).abs() * scale,
                    dist[px].unwrap() * scale,
                ]);
            }
            self.families += usize::from(start != self.shifts.len());
        }
    }

    #[allow(clippy::print_stdout)]
    fn summary(&mut self, label: &str) -> [[f64; 2]; 2] {
        assert!(self.families >= 200);
        let stats = std::array::from_fn(|i| {
            self.shifts.sort_unstable_by(|a, b| a[i].total_cmp(&b[i]));
            [
                self.shifts[(95 * self.shifts.len()).div_ceil(100) - 1][i],
                self.shifts.last().unwrap()[i],
            ]
        });
        println!(
            "A10 {label}, {} families, {} columns [vertical, curve] [p95, max] {stats:?}",
            self.families,
            self.shifts.len()
        );
        stats
    }
}

#[test]
#[ignore = "full CPU skyline sweep over 272 tiles"]
fn staged_a10_packed_land_mesh() {
    let (engine, land, frame) = fixture();
    let s = snapshot(&engine, &land);
    let cover = land.cover_from_three();
    let sea = frame.centre.z + frame.half_edge;
    let (mut before, mut after) = (A10::default(), A10::default());
    let mut keys = std::collections::BTreeSet::new();
    for (count, spacing) in [(16, frame.half_edge as i32 / 8), (4, 512)] {
        let anchor =
            |i: i32| (frame.centre.x as i32 + (2 * i + 1 - count) * spacing / 2).div_euclid(512);
        for i in 0..count {
            for j in 0..count {
                keys.insert((anchor(i), anchor(j)));
            }
        }
    }
    for (x, y) in keys {
        let c = filled_roof(&cover, &frame, x, y, 3);
        let p = filled_roof(&cover, &frame, x, y, 4);
        let last = (sea + p.iter().chain(&c).copied().fold(0., max)) as i32 >> 9;
        let h = roof(&s, &engine, &frame, &cover, x, y, last);
        before.record(&p, &c, sea);
        after.record(&h, &c, sea);
    }
    before.summary("before");
    for [p95, maximum] in after.summary("after") {
        assert!(p95 <= 0.5 && maximum <= 1.);
    }
}
