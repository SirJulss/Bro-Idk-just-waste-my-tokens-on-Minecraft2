//! CPU audit of the actual streamed surface and the eight meshes used for body light.
use super::*;
use crate::universe::glue::UniverseBackend;
use cp_core::{
    face::Face,
    ids::GridId,
    math::{DVec3, IVec3},
};
use cp_voxel::{VoxelWorld, WorldConfig, region_index, region_volume};
use cp_worldgen::land::LandSource;

// Look inward along each face normal. The sea joint is moved to the
// reference cube, so include the last row inside it on both signs.
fn surface_shares(land: &LandSource, cover: &dyn BaseSource, level: u8, face: Face) -> [f64; 3] {
    let cube = land.cube();
    let s = 1 << level;
    let o = cube.grid_offset;
    let n = cube.edge as i32 / s;
    let lo = (o + s / 2).div_euclid(s) - n / 2;
    let extent = (cover.shape().unwrap().hull.max.x - o) / s - n / 2 + 3;
    let p = land.palette(face);
    let mut size = IVec3::splat(n);
    let mut first = IVec3::splat(lo);
    let axis = face.axis();
    size[axis] = extent;
    first[axis] = if face.is_negative() {
        lo + 1 - extent
    } else {
        lo + n - 1
    };
    let region = IAabb::from_min_size(first, size);
    let mut states = vec![BlockStateId::AIR; region_volume(region)];
    cover.fill(level, region, &mut states, &|| false).unwrap();
    let mut counts = [0; 3];
    for b in 0..n {
        for a in 0..n {
            let mut cell = first;
            cell[face.u_axis()] += a;
            cell[face.v_axis()] += b;
            let top = (0..extent)
                .find_map(|k| {
                    cell[axis] = first[axis]
                        + if face.is_negative() {
                            k
                        } else {
                            extent - 1 - k
                        };
                    let state = states[region_index(region, cell)];
                    (!state.is_air()).then_some(state)
                })
                .expect("each column reaches land or water");
            counts[0] += i32::from(top == p.water);
            counts[1] += i32::from(top == p.snow);
            counts[2] += i32::from([p.stone, p.slate, p.limestone, p.gravel].contains(&top));
        }
    }
    counts.map(|c| f64::from(c) / f64::from(n * n))
}

#[test]
#[allow(clippy::print_stdout)]
fn distant_heimat_keeps_the_ocean() {
    let e = Engine::new().unwrap();
    let (sys, id) = crate::universe::tests::home();
    let cube = sys.body(id).cube().unwrap();
    let input = include_str!("../../../../cp-worldgen/content/base/land/heimat.toml");
    let source = land_source(cube, e.assets.registry(), &e.tables.flags, input).unwrap();
    let CubeSource::Land(land) = &source else {
        unreachable!()
    };
    let cover = crate::scene::generators::land_cover(land);
    let backend = UniverseBackend::new(e.assets.gpu_materials());
    let grid = GridId::Body(id);
    backend.register_roots(grid, cube, source.clone());
    let snapshot = VoxelWorld::new(
        cover.clone(),
        e.assets.voxel_tables(),
        WorldConfig::for_root_level(cube.root_level()),
    )
    .snapshot();
    let failures = backend.measure_roots(
        &e.jobs,
        crate::assets::mesh_tables(&e.tables),
        &[(grid, &snapshot)],
    );
    assert!(failures.is_empty(), "{failures:?}");
    let colours = backend.albedo(grid, DVec3::ZERO);
    for face in Face::ALL {
        let c = colours[face.index()];
        println!("{face:?} D19 {c:.3?}");
        assert!(c.z > c.x && c.z > c.y, "{face:?} lost its blue tint {c:?}");
    }

    // Test every face independently, including ambiguous coastal cells
    // on levels whose conservative cover also has to enclose islands.
    for level in 7..=cube.root_level() {
        let mut mean = [0.; 3];
        for face in Face::ALL {
            let shares = surface_shares(land, &*cover, level, face);
            println!("L{level} {face:?} water/snow/rock {shares:.3?}");
            let [water, snow, rock] = shares;
            assert!(
                (0.45..=0.55).contains(&water) && snow <= 0.08 && rock <= 0.10,
                "L{level} {face:?} water/snow/rock {shares:?}"
            );
            for (dst, src) in mean.iter_mut().zip(shares) {
                *dst += src / 6.;
            }
        }
        println!("L{level} water/snow/rock {mean:.3?}");
    }
}
