use super::*;
use crate::universe::{clouds::CloudTable, tour, worlds::flat_meadow};
use cp_core::math::IAabb;

const BIRCH: TreeSolo = TreeSolo {
    species: "birch",
    template: 0,
    distance: 25.,
    angle: 0.,
    light: TreeLight::Noon,
};

#[test]
fn solo_meadow_has_only_the_authored_wood_above_flat_grass() {
    let engine = crate::stage::Engine::new().unwrap();
    let system = tour::home_system().unwrap();
    let home = system.find("cubeplanet:heimat").unwrap();
    let cube = system.body(home).cube().unwrap();
    let source = flat_meadow(cube, &engine).unwrap();
    let palette = cube_palettes(engine.assets.registry()).unwrap().faces[Face::PosZ.index()];
    let grass = engine.assets.registry().block("cubeplanet:grass").unwrap();
    assert_eq!(palette.grass, grass.state_for_up(Face::PosZ));
    let top = grass.faces.unwrap()[Face::PosY.index()];
    assert_ne!(
        engine.assets.gpu_materials()[top.index()].variation
            & cp_render::material::variation::PAINTED,
        0
    );
    assert_eq!(source.tint(Face::PosZ, 0., 0.), [128, 0, 0, 255]);
    let origin = cube.voxel_at(surface_point(cube, &source, Face::PosZ, 0.5, 0.5, 0.));
    let base = source.base();
    let region = IAabb::new(
        origin - IVec3::new(60, 60, 1),
        origin + IVec3::new(61, 61, 42),
    );
    let mut cells = vec![BlockStateId::AIR; cp_voxel::region_volume(region)];
    base.fill(0, region, &mut cells, &|| false).unwrap();
    for plane in cells.as_chunks::<{ 121 * 43 }>().0 {
        assert!(plane[..121].iter().all(|&s| s == palette.grass));
        assert!(plane[121..].iter().all(|s| s.is_air()));
    }

    let lib = Library::load().unwrap();
    for (i, species) in ["oak", "spruce", "birch", "cherry", "bush", "autumn"]
        .into_iter()
        .enumerate()
    {
        for template in [0, 19] {
            let spec = TreeSolo {
                species,
                template,
                ..BIRCH
            };
            let tree = specimen(&lib, spec).unwrap();
            let kind = if i == 5 { 2 } else { i };
            assert_eq!(tree.tree, &lib.templates[kind][template]);
            assert_eq!(tree.autumn.is_some(), i == 5);
            let mut world = VoxelWorld::new(
                base.clone(),
                engine.assets.voxel_tables(),
                WorldConfig::for_root_level(cube.root_level()),
            );
            let edits = logs(&tree, origin, palette);
            assert_eq!(edits.len(), tree.tree.blocks.len());
            assert!(edits.iter().all(|e| wood(palette).contains(&e.state)));
            let receipt = world.apply(&edits);
            assert_eq!(receipt.changed_cells, edits.len());
            assert_eq!(receipt.rejected, 0);
            let model = supported(&tree, origin, &world.snapshot(), &wood(palette));
            assert_eq!(&model, tree.tree);
            assert_eq!(foliage::forest::fixture_cover(&tree, Vec3::Z * 25.), 0.);
            if species == "birch" {
                assert!(foliage::forest::fixture_cover(&tree, Vec3::Y * 1.7) > 0.);
            }
        }
    }
}

#[test]
fn solo_light_uses_the_home_sun_and_its_cloud_shadow() {
    let sys = tour::home_system().unwrap();
    let home = sys.find("cubeplanet:heimat").unwrap();
    let cube = sys.body(home).cube().unwrap();
    let table = CloudTable::load(&sys).unwrap();
    let sky = table.ceiling(&sys.body(home).key, cube.sea_level).unwrap();
    let mut lit = None;
    for light in [TreeLight::Noon, TreeLight::Evening, TreeLight::Overcast] {
        let origin = site(&sys, home, cube, &sky, light);
        let p = cube.voxel_center(origin);
        let sun = sys
            .insolation(&sys.frames_at(epoch(light)), home, p)
            .direction;
        if light == TreeLight::Evening {
            assert_eq!(lit, Some(origin));
            assert!(sun.x < 0. && (0.10..0.40).contains(&sun.z), "{sun}");
        } else {
            assert!(sun.z > 0.95, "{sun}");
            lit = Some(origin);
        }
        let g = sys.gravity(home);
        let transmission = sky.eyepiece(g, p, g.altitude(p), sun);
        if light == TreeLight::Overcast {
            assert!(transmission < 0.2, "{transmission}");
        } else {
            assert!(transmission > 0.8, "{transmission}");
        }
    }
}

#[test]
fn solo_orbit_keeps_the_requested_eye_radius_and_clearance() {
    let lib = Library::load().unwrap();
    let foot = DVec3::new(34.5, -81.5, 20483.);
    for species in ["oak", "spruce", "birch", "cherry", "bush"] {
        for angle in [0., 90., 180., 270.] {
            for distance in [2., 5., 12., 25., 60., 150., 400.] {
                let spec = TreeSolo {
                    species,
                    distance,
                    angle,
                    ..BIRCH
                };
                let tree = specimen(&lib, spec).unwrap();
                let (sample, eye) = orbit(BodyId(1), foot, &tree, spec);
                let camera = sample.camera;
                let offset = camera.position - foot;
                assert!((offset.truncate().length() - distance).abs() < 1e-8);
                assert!((offset.z - 1.7).abs() < 1e-8);
                let expected = DVec3::new(-offset.y, offset.z, -offset.x).as_vec3();
                assert!(eye.distance(expected) < 1e-5);
                assert_eq!(sample.observer.is_some(), distance > 240.);
                assert!(camera.orientation.is_normalized());
                let ray = camera.orientation * DVec3::NEG_Z;
                assert!(ray.dot(offset.truncate().extend(0.)) < 0.);
                if distance == 2. && species == "birch" {
                    assert!(ray.z > 0.8);
                }
            }
        }
    }
}
