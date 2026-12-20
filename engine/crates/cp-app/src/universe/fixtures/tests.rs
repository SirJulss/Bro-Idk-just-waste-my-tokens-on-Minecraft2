use super::*;
use crate::universe::{generators, tour};

#[test]
fn g1_cave_uses_one_in_memory_edit_group_and_a_real_level_zero_hillside() {
    let e = crate::stage::Engine::new().unwrap();
    let sys = tour::home_system().unwrap();
    let home = sys.find("cubeplanet:heimat").unwrap();
    let cube = sys.body(home).cube().unwrap();
    let (source, base) = generators::render(&sys, home, &e).unwrap();
    let mut world = VoxelWorld::new(
        base,
        e.assets.voxel_tables(),
        WorldConfig::for_root_level(cube.root_level()),
    );
    let original = world.snapshot();
    let lava = e.assets.registry().state("cubeplanet:lava").unwrap();
    let cave = Cave::find(cube, &source).unwrap();
    let (face, a, b) = source.start_point();
    let start = surface_point(cube, &source, face, a, b, 0.0);
    let mouth = cave.point(0.0, 0.0, 0.0);
    let offset = mouth - start;
    assert!((offset - cave.up * offset.dot(cave.up)).length() <= 300.0);
    assert!(cave.slope >= det::tan(30f64.to_radians()));
    let uphill = cave.point(1.0, 0.0, 0.0);
    let crest = surface_point(
        cube,
        &source,
        face,
        uphill[face.u_axis()],
        uphill[face.v_axis()],
        0.0,
    );
    assert_eq!((crest - mouth).dot(cave.up), cave.slope);
    for i in 8..26 {
        let (width, height) = if i < 20 { (4, 3.0) } else { (6, 6.0) };
        for j in -width / 2..width / 2 {
            let top = cave.point(f64::from(i), f64::from(j), Cave::floor(i) + height + 0.5);
            assert!(
                !original
                    .cell_state(cube.body_to_lattice(top).floor().as_ivec3())
                    .is_air(),
                "open roof at ({i},{j})"
            );
        }
    }
    let edits = cave.edits(cube, lava);
    assert_eq!(edits.iter().filter(|edit| edit.state == lava).count(), 4);
    let receipt = world.apply(&edits);
    assert_eq!(receipt.rejected, 0);
    assert_eq!(receipt.changed_cells, edits.len());
    assert!(
        receipt
            .dirty
            .iter()
            .any(|key| key.level == cube.root_level())
    );
    let snapshot = world.snapshot();
    assert_eq!(snapshot.sequence(), 1);
    assert_eq!(original.sequence(), 0);
    let mut changed = 0;
    for edit in edits {
        assert_eq!(snapshot.cell_state(edit.cell), edit.state);
        changed += usize::from(original.cell_state(edit.cell) != edit.state);
    }
    assert!(changed > 150);
    let eye = cave.camera(home);
    assert!(
        snapshot
            .cell_state(cube.body_to_lattice(eye.position).floor().as_ivec3())
            .is_air()
    );
    assert!(
        snapshot
            .raycast(cube.body_to_lattice(eye.position), cave.up, 4.0)
            .is_some()
    );
    let opening = cave.point(0.0, -0.5, 1.5);
    let pool = cave.point(6.5, 0.5, Cave::floor(6) - 0.05);
    for target in [opening, pool] {
        let delta = target - eye.position;
        let view = eye.orientation.conjugate() * delta;
        let half = -view.z * det::tan(eye.fov_y * 0.5);
        assert!(view.y.abs() < half && view.x.abs() < half * 16.0 / 9.0);
        let hit = snapshot.raycast(cube.body_to_lattice(eye.position), delta, delta.length());
        if target == pool {
            assert_eq!(hit.unwrap().state, lava);
        } else {
            assert!(hit.is_none());
        }
    }
}
