//! Views (STREAMING.md §2.2 I2, §7.2): a 2° Frustum view refines only inside its cone widened
//! by 5 %; turning the Primary camera changes no cut; an Omni view refines in every direction
//! like the Primary view.

// The tests print what they measure (as the other crates' measurement tests do).
#![allow(clippy::print_stdout)]

use std::collections::BTreeSet;

use cp_core::coords::LodKey;
use cp_core::det;
use cp_core::math::{DVec3, Frustum, Mat3};
use cp_stream::{StreamMode, ViewDesc, ViewId, ViewKind};

use crate::mock::{GRID, Harness, Setup, WorldSpec, grid_view, look, primary_desc};

fn cut_keys(h: &Harness) -> BTreeSet<LodKey> {
    h.streamer
        .cut(GRID)
        .into_iter()
        .map(|leaf| leaf.key)
        .collect()
}

#[test]
fn a_two_degree_frustum_view_refines_only_inside_its_cone() {
    let spec = WorldSpec::small();
    let mut h = Harness::single(StreamMode::Settle, Setup::default());
    let fov = 2.0_f64.to_radians();
    let telescope = ViewDesc {
        id: ViewId(2),
        kind: ViewKind::Frustum,
        fov_y: fov,
        aspect: 1.0,
        viewport_px: [1080, 1080],
        lod_bias: 1.0,
        priority_weight: 1.0,
    };
    h.views = vec![primary_desc(), telescope];
    let eye = spec.above(-500.0, 200.0, 1500.0);
    let target = spec.above(300.0, -100.0, 0.0);
    let forward = target - eye;
    let up = DVec3::Z;
    let mut player = grid_view(ViewId(0), eye, DVec3::X, DVec3::ZERO, up);
    player.draw = false;
    h.grids[0].views = vec![player, grid_view(ViewId(2), eye, forward, DVec3::ZERO, up)];
    h.settle(4000);
    // The cone widened by 5 % (half-angle tangent × 1.05), from first principles.
    let wide = 2.0 * det::atan(1.05 * det::tan(0.5 * fov));
    let rotation = look(forward, up);
    let frustum = Frustum::from_rotation_fov(
        Mat3::from_quat(rotation.as_quat()).transpose(),
        wide as f32,
        1.0,
    );
    let meets = |key: LodKey| {
        let b = key.aabb_voxels().as_daabb();
        frustum.intersects_aabb((b.center() - eye).as_vec3(), b.half_extent().as_vec3())
    };
    let cut = h.streamer.cut(GRID);
    let mut inside_levels = Vec::new();
    for leaf in &cut {
        if leaf.key.level < spec.root_level {
            let parent = leaf.key.parent().expect("below the roots");
            assert!(meets(parent), "{parent:?} was split outside the cone");
        }
        if meets(leaf.key) && !leaf.void {
            inside_levels.push(leaf.key.level);
        }
    }
    let finest = inside_levels.iter().copied().min().unwrap_or(99);
    println!(
        "telescope: {} leaves, finest level inside the cone {finest}",
        cut.len()
    );
    assert!(finest <= 1, "the telescope did not refine its target");
}

#[test]
fn turning_the_primary_view_changes_no_cut() {
    let spec = WorldSpec::small();
    let mut h = Harness::single(StreamMode::Settle, Setup::default());
    let eye = spec.above(80.0, -40.0, 25.0);
    h.camera(eye, DVec3::X, DVec3::ZERO);
    h.settle(3000);
    h.streamer.set_mode(StreamMode::Realtime);
    let before = cut_keys(&h);
    let mut transitions = 0;
    for i in 0..360 {
        let (s, c) = det::sin_cos(f64::from(i).to_radians());
        h.camera(eye, DVec3::new(c, s, -0.3 + 0.5 * s), DVec3::ZERO);
        transitions += h.step().new_transitions;
    }
    assert_eq!(transitions, 0, "turning the camera started transitions");
    assert_eq!(cut_keys(&h), before);
}

#[test]
fn an_omni_view_refines_like_the_primary_view() {
    let spec = WorldSpec::small();
    let eye = spec.above(-60.0, 30.0, 15.0);
    let settle = |kind: ViewKind, forward: DVec3| {
        let mut h = Harness::single(StreamMode::Settle, Setup::default());
        h.views = vec![
            primary_desc(),
            ViewDesc {
                id: ViewId(1),
                kind: ViewKind::Omni,
                ..primary_desc()
            },
        ];
        let mut player = grid_view(ViewId(0), eye, forward, DVec3::ZERO, DVec3::Z);
        let mut other = grid_view(ViewId(1), eye, forward, DVec3::ZERO, DVec3::Z);
        match kind {
            ViewKind::Omni => player.draw = false,
            _ => other.draw = false,
        }
        h.grids[0].views = vec![player, other];
        h.settle(3000);
        cut_keys(&h)
    };
    let primary = settle(ViewKind::Primary, DVec3::X);
    let omni = settle(ViewKind::Omni, DVec3::new(0.0, 0.3, 1.0));
    assert_eq!(
        primary, omni,
        "an Omni view looking up must refine as the Primary view does"
    );
}
