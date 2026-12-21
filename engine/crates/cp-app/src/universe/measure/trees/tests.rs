use super::*;
use crate::universe::{generators, tour};

#[test]
#[ignore = "requires staged land pack"]
fn staged_tree_pair_accepts_the_live_meadow() {
    let engine = generators::staged_engine();
    let pack = &engine.assets.packs()[0];
    let (system, home) =
        crate::scene::cube::load_body(&pack.join("systems"), crate::scene::cube::HEIMAT).unwrap();
    let cube = system.body(home).cube().unwrap();
    let (source, base) = generators::render(&system, home, &engine).unwrap();
    let config = || WorldConfig::for_root_level(cube.root_level());
    let original = VoxelWorld::new(base.clone(), engine.assets.voxel_tables(), config()).snapshot();
    let palette = source.palettes().unwrap().faces[Face::PosZ.index()];
    let meadow = Meadow {
        cube,
        source: &source,
        original: &original,
        palette,
    };
    let library = Library::load().unwrap();
    let mut trees = library.edge(false);
    let origin = meadow.site(&trees).unwrap();
    meadow.fit_shore(origin, &mut trees).unwrap();
    for blocks in [false, true] {
        let edits = meadow.edits(origin, &mut trees, blocks);
        let mut world = VoxelWorld::new(base.clone(), engine.assets.voxel_tables(), config());
        let receipt = world.apply(&edits);
        assert_eq!(receipt.changed_cells, edits.len());
        assert_eq!(receipt.rejected, 0);
        let snapshot = world.snapshot();
        for tree in &trees {
            assert_eq!(
                supported(tree, origin, &snapshot, &wood(palette)).lumps,
                tree.tree.lumps
            );
        }
    }
}

#[test]
fn tree_fixture_grounds_rotated_blocks_and_clips_a_severed_crown() {
    let engine = crate::stage::Engine::new().unwrap();
    let system = tour::home_system().unwrap();
    let home = system.find("cubeplanet:heimat").unwrap();
    let cube = system.body(home).cube().unwrap();
    let (source, base) = generators::render(&system, home, &engine).unwrap();
    let mut world = VoxelWorld::new(
        base,
        engine.assets.voxel_tables(),
        WorldConfig::for_root_level(cube.root_level()),
    );
    let original = world.snapshot();
    let palette = cube_palettes(engine.assets.registry()).unwrap().faces[Face::PosZ.index()];
    let meadow = Meadow {
        cube,
        source: &source,
        original: &original,
        palette,
    };
    let library = Library::load().unwrap();
    let mut trees = library.edge(false);
    let origin = meadow.site(&trees).unwrap();
    meadow.fit_shore(origin, &mut trees).unwrap();
    let sample = view(cube, home, origin);
    assert_eq!(original.cell_state(origin - IVec3::Z), palette.grass);
    assert!(
        system
            .insolation(&system.frames_at(sample.time), home, sample.camera.position)
            .direction
            .z
            > 0.8
    );
    let edits = meadow.edits(origin, &mut trees, false);
    let receipt = world.apply(&edits);
    assert_eq!(receipt.rejected, 0);
    assert_eq!(receipt.changed_cells, edits.len());
    assert!(
        receipt
            .dirty
            .iter()
            .any(|key| key.level == cube.root_level())
    );
    assert_eq!(original.sequence(), 0);
    let snapshot = world.snapshot();
    assert!(
        snapshot
            .raycast(cube.body_to_lattice(sample.camera.position), DVec3::X, 10.)
            .is_none()
    );
    let logs = wood(palette);
    assert!(
        edits
            .iter()
            .all(|edit| edit.state.is_air() || logs.contains(&edit.state))
    );
    for tree in &trees {
        let root = origin + lattice(tree.root.as_ivec3());
        let p = cube.voxel_center(root);
        assert_eq!(
            meadow.foot(p.x, p.y).z - root.z,
            i32::from(tree.species.key == "oak")
        );
        let soil = snapshot.cell_state(root - IVec3::Z);
        assert!(
            !soil.is_air() && soil != palette.water,
            "{} at {root:?} has {soil:?} below its root, previously {:?}",
            tree.species.key,
            original.cell_state(root - IVec3::Z)
        );
        let model = supported(tree, origin, &snapshot, &logs);
        assert_eq!(model.lumps, tree.tree.lumps);
        for &block in &model.blocks {
            let cell = root + lattice(tree.pose.cell(block));
            assert!(logs.contains(&snapshot.cell_state(cell)));
        }
    }
    // Both shots submit the same logs, and only the reference adds the
    // live leaf materials. No difference in soil, rocks or water is legal.
    let roots: Vec<_> = trees.iter().map(|tree| tree.root).collect();
    let blocks = meadow.edits(origin, &mut trees, true);
    assert!(trees.iter().map(|tree| tree.root).eq(roots));
    let leaves = foliage_states(palette);
    let bare_counts = Counts::new(trees.len(), &edits, palette);
    let block_counts = Counts::new(trees.len(), &blocks, palette);
    assert_eq!(bare_counts.leaf_blocks, 0);
    assert_eq!(bare_counts.wood, block_counts.wood);
    for leaf in leaves {
        assert!(blocks.iter().any(|e| e.state == leaf));
    }
    let mut reference = VoxelWorld::new(
        original.base().clone(),
        engine.assets.voxel_tables(),
        WorldConfig::for_root_level(cube.root_level()),
    );
    let receipt = reference.apply(&blocks);
    assert_eq!(receipt.rejected, 0);
    assert_eq!(receipt.changed_cells, blocks.len());
    let reference = reference.snapshot();
    for edit in &edits {
        let state = reference.cell_state(edit.cell);
        assert!(edit.state == state || (edit.state.is_air() && leaves.contains(&state)));
    }
    for edit in &blocks {
        let state = snapshot.cell_state(edit.cell);
        assert!(state == edit.state || (state.is_air() && leaves.contains(&edit.state)));
    }
    super::coverage::check(
        &trees,
        origin,
        &blocks,
        palette,
        &sample,
        cube,
        block_counts,
    );
    let oak = &trees[0];
    let target = oak.tree.lumps[0].support;
    let cut = origin + lattice(oak.root.as_ivec3() + oak.pose.cell(oak.tree.blocks[target]));
    let receipt = world.apply(&[CellEdit {
        cell: cut,
        state: BlockStateId::AIR,
    }]);
    assert_eq!(receipt.changed_cells, 1);
    let clipped = supported(oak, origin, &world.snapshot(), &logs);
    assert!(clipped.lumps.len() < oak.tree.lumps.len());
    assert!(clipped.lumps.iter().all(|lump| lump.support != target));
}
