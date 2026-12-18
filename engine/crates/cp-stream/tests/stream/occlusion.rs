//! Core occlusion (STREAMING.md §7.4): from the surface the far side of a cube is not refined;
//! with the eye inside the occluder occlusion is off; edits shrink the occluder.

// The tests print what they measure (as the other crates' measurement tests do).
#![allow(clippy::print_stdout)]

use cp_core::coords::LodKey;
use cp_core::math::{DVec3, IVec3};
use cp_stream::{StreamConfig, StreamMode, ViewDesc, ViewId, ViewKind};
use cp_voxel::CellEdit;

use crate::mock::{GRID, Harness, Setup, WorldSpec, grid_view, primary_desc, test_config};

/// The four roots of the far (−Z) half of the root set.
fn far_roots(spec: &WorldSpec) -> Vec<LodKey> {
    let mut roots = Vec::new();
    for x in -1..=0 {
        for y in -1..=0 {
            roots.push(LodKey::new(spec.root_level, IVec3::new(x, y, -1)));
        }
    }
    roots
}

/// How many of `keys` are leaves of the settled cut.
fn leaves_among(h: &Harness, keys: &[LodKey]) -> usize {
    let cut = h.streamer.cut(GRID);
    keys.iter()
        .filter(|key| cut.iter().any(|leaf| leaf.key == **key))
        .count()
}

fn settled(spec: WorldSpec, eye: DVec3) -> Harness {
    let mut h = Harness::new(
        test_config(StreamMode::Settle),
        &[(GRID, spec)],
        Setup::default(),
    );
    h.camera(eye, DVec3::new(0.4, 0.1, -1.0), DVec3::ZERO);
    h.settle(3000);
    h
}

#[test]
fn far_side_nodes_are_not_refined_from_the_surface() {
    let spec = WorldSpec::small();
    let eye = spec.above(0.0, 0.0, 2.0);
    let far = far_roots(&spec);
    let occluded = settled(spec, eye);
    assert_eq!(
        leaves_among(&occluded, &far),
        4,
        "the far roots were refined from the surface"
    );
    // Without a declared shape there is no occluder: the same roots are refined (the far
    // side lies about 1 km away, where level 6 has e ≈ 2.5 at τ = 24).
    let open = settled(
        WorldSpec {
            declare_shape: false,
            ..spec
        },
        eye,
    );
    assert_eq!(
        leaves_among(&open, &far),
        0,
        "without an occluder the far side refines"
    );
    println!(
        "far side: {} leaves with the occluder, {} without",
        occluded.streamer.cut(GRID).len(),
        open.streamer.cut(GRID).len()
    );
}

#[test]
fn occlusion_is_off_with_the_eye_inside_the_occluder() {
    let spec = WorldSpec::small();
    // 100 m below the +Z surface: inside the core shrunk by 32 m.
    let eye = spec.centre.as_dvec3() + DVec3::new(0.0, 0.0, 900.0);
    let h = settled(spec, eye);
    assert_eq!(
        leaves_among(&h, &far_roots(&spec)),
        0,
        "an eye inside the occluder must see the far side refined"
    );
}

#[test]
fn buried_node_wakes_when_the_eye_leaves_its_widened_box() {
    let spec = WorldSpec {
        centre: IVec3::ZERO,
        half: 1000,
        root_level: 1,
        declare_shape: false,
        cube_frame: false,
    };
    let mut h = Harness::new(
        test_config(StreamMode::Settle),
        &[(GRID, spec)],
        Setup::default(),
    );
    let roots = cp_stream::RootSet {
        level: spec.root_level,
        min: IVec3::splat(-1),
        max: IVec3::ONE,
    };
    h.streamer.set_roots(GRID, roots).expect("valid roots");
    crate::mock::lock(&h.ctl).worlds.insert(GRID, (roots, spec));

    // Let all roots acquire their classes before approaching the central root. Only this
    // root has six opaque neighbours. No declared core or L2+ occlusion can hide it.
    h.camera(DVec3::new(32.0, 32.0, 1024.0), DVec3::NEG_Z, DVec3::ZERO);
    h.settle(3000);
    let root = LodKey::new(1, IVec3::ZERO);
    // The L1 box ends at z = 64 m and its 32-cell margin at z = 128 m. Both poses
    // are well inside the L1 split distance, so only the buried rule changes here.
    for (z, buried) in [(127.5, false), (128.5, true), (127.5, false)] {
        h.camera(DVec3::new(32.0, 32.0, z), DVec3::NEG_Z, DVec3::ZERO);
        let report = h.step();
        assert!(report.walk_complete);
        assert_eq!(report.bias, 1.0);
        h.streamer
            .check_walk()
            .unwrap_or_else(|error| panic!("eye z = {z}: {error}"));
        h.settle(3000);
        assert_eq!(leaves_among(&h, &[root]), usize::from(buried), "z = {z}");
        assert_eq!(
            leaves_among(&h, &root.children()),
            if buried { 0 } else { 8 },
            "z = {z}"
        );
    }
}

#[test]
fn frustum_core_occlusion_requires_the_hook_and_an_exterior_eye() {
    let spec = WorldSpec::small();
    let far = far_roots(&spec);
    for (enabled, height, expected) in [(false, 2.0, 0), (true, 2.0, 4), (true, -100.0, 0)] {
        let config = StreamConfig {
            frustum_core_occlusion: enabled,
            ..test_config(StreamMode::Settle)
        };
        let mut h = Harness::new(config, &[(GRID, spec)], Setup::default());
        let eye = spec.above(0.0, 0.0, height);
        h.camera(eye, DVec3::NEG_Z, DVec3::ZERO);
        h.grids[0].views[0].draw = false;
        let telescope = ViewDesc {
            id: ViewId(1),
            kind: ViewKind::Frustum,
            ..primary_desc()
        };
        h.views.push(telescope);
        h.grids[0].views.push(grid_view(
            telescope.id,
            eye,
            DVec3::NEG_Z,
            DVec3::ZERO,
            DVec3::Y,
        ));
        h.settle(3000);
        assert_eq!(
            leaves_among(&h, &far),
            expected,
            "hook {enabled}, height {height}"
        );
    }
}

#[test]
fn excavations_shrink_the_occluder() {
    let spec = WorldSpec::small();
    let eye = spec.above(0.0, 0.0, 2.0);
    let mut h = settled(spec, eye);
    assert_eq!(leaves_among(&h, &far_roots(&spec)), 4);
    // A shaft through the whole cube along z at the face centre: every level-0 chunk on the
    // way carries an override, so the occluder gives up the column (and with it the far side).
    let c = spec.centre;
    let edits: Vec<CellEdit> = (c.z - spec.half..c.z + spec.half)
        .step_by(16)
        .map(|z| CellEdit {
            cell: IVec3::new(c.x, c.y, z),
            state: cp_core::ids::BlockStateId::AIR,
        })
        .collect();
    h.edit(GRID, &edits);
    h.settle(3000);
    assert_eq!(
        leaves_among(&h, &far_roots(&spec)),
        0,
        "the shaft must make the far side visible"
    );
}
