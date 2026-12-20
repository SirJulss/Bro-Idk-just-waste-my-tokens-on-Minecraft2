//! Selection (STREAMING.md §7.2–§7.5): settled cuts meet the metric, hysteresis holds under
//! oscillation, the look-ahead splits early, the incremental walk equals a full walk, and the
//! governor rule.

// The tests print what they measure (as the other crates' measurement tests do).
#![allow(clippy::print_stdout)]

use cp_core::coords::LodKey;
use cp_core::det;
use cp_core::face::Face;
use cp_core::hash::Rng;
use cp_core::math::{DAabb, DVec3, Frustum, Mat3};
use cp_stream::{FadeCmd, Governor, StreamConfig, StreamMode, ViewDesc, ViewId, ViewKind};
use cp_voxel::{BaseSource, NodeClass};

use crate::mock::{
    CubeSource, GRID, Harness, Setup, WorldSpec, grid_view, look, primary_desc, test_config,
};

/// Euclidean distance from `p` to the closed box `b`.
pub fn distance(p: DVec3, b: &DAabb) -> f64 {
    let axis = |i: usize| det::max(det::max(b.min[i] - p[i], p[i] - b.max[i]), 0.0);
    let (x, y, z) = (axis(0), axis(1), axis(2));
    (x * x + y * y + z * z).sqrt()
}

/// The focal length of the test views: 1080 lines at 60°.
pub fn focal() -> f64 {
    540.0 / det::tan(30.0_f64.to_radians())
}

/// `e` of a leaf for one Primary view at 60° / 1080 lines without look-ahead or gains.
pub fn reference_e(key: LodKey, eye: DVec3, tau: f64) -> f64 {
    let f = focal();
    let bias = if key.level == 1 {
        det::min(2.0 * f / (240.0 * tau), 1.0)
    } else {
        1.0
    };
    let d = det::max(distance(eye, &key.aabb_voxels().as_daabb()), 0.5);
    f64::from(1_u32 << key.level) * f / (tau * bias * d)
}

#[test]
fn settled_leaves_meet_the_metric() {
    // No declared shape and no cube frame: no occlusion and no gains, so the reference metric
    // is the plain formula.
    let spec = WorldSpec {
        declare_shape: false,
        cube_frame: false,
        ..WorldSpec::small()
    };
    let mut h = Harness::new(
        test_config(StreamMode::Settle),
        &[(GRID, spec)],
        Setup::default(),
    );
    let eye = spec.above(100.0, -50.0, 20.0);
    h.camera(eye, DVec3::new(1.0, 0.2, -0.1), DVec3::ZERO);
    let frames = h.settle(3000);
    let source = CubeSource::new(spec.centre, spec.half, false);
    let leaves = h.streamer.cut(GRID);
    assert!(leaves.len() > 40, "{} leaves", leaves.len());
    let mut levels = [0_u32; 8];
    for leaf in &leaves {
        levels[usize::from(leaf.key.level)] += 1;
        let e = reference_e(leaf.key, eye, 24.0);
        if leaf.never_split {
            // Justified: level 0, an empty subtree, or a buried opaque chunk.
            let justified = leaf.key.level == 0
                || source.subtree_empty(leaf.key)
                || leaf.class == Some(NodeClass::Opaque);
            assert!(justified, "{leaf:?}");
            continue;
        }
        assert!(
            e <= 1.0 + 1e-9,
            "leaf {:?} has e = {e} (stored {})",
            leaf.key,
            leaf.e
        );
        assert!(
            (leaf.e - e).abs() < 1e-6 * det::max(e, 1.0),
            "{leaf:?} vs {e}"
        );
        // Not over-refined: the parent of a leaf wanted to split (e > 1 before the split; with
        // hysteresis it may hold down to 1/1.15).
        if let Some(parent) = leaf.key.parent()
            && parent.level < 6
        {
            assert!(
                reference_e(parent, eye, 24.0) * 1.15 >= 1.0,
                "{parent:?} is split at e = {}",
                reference_e(parent, eye, 24.0)
            );
        }
    }
    println!(
        "settled after {frames} frames: {} leaves, per level {levels:?}",
        leaves.len()
    );
}

#[test]
fn oscillation_starts_no_transition() {
    let spec = WorldSpec::small();
    let mut h = Harness::single(StreamMode::Settle, Setup::default());
    let base = spec.above(-120.0, 40.0, 30.0);
    let forward = DVec3::new(1.0, 0.3, -0.2);
    h.camera(base, forward, DVec3::ZERO);
    h.settle(3000);
    h.streamer.set_mode(StreamMode::Realtime);
    let omega = core::f64::consts::PI;
    let mut warm = 0;
    let mut measured = 0;
    for i in 0..1200 {
        let t = f64::from(i) / 60.0;
        let (sin, cos) = det::sin_cos(omega * t);
        let eye = base + DVec3::new(sin, 0.5 * cos, 0.0);
        let velocity = DVec3::new(omega * cos, -0.5 * omega * sin, 0.0);
        h.camera(eye, forward, velocity);
        let report = h.step();
        if i < 600 {
            warm += report.new_transitions;
        } else {
            measured += report.new_transitions;
        }
    }
    println!("±1 m oscillation: {warm} transitions while warming up, {measured} over 600 frames");
    assert_eq!(
        measured, 0,
        "transitions during 600 frames of ±1 m oscillation"
    );
}

#[test]
fn look_ahead_splits_half_a_second_early() {
    let spec = WorldSpec {
        declare_shape: false,
        cube_frame: false,
        ..WorldSpec::small()
    };
    let config = test_config(StreamMode::Realtime);
    let mut h = Harness::new(config, &[(GRID, spec)], Setup::default());
    let start = spec.above(-600.0, 0.0, 60.0);
    let forward = DVec3::X;
    let speed = 200.0;
    h.camera(start, forward, DVec3::ZERO);
    h.streamer.set_mode(StreamMode::Settle);
    h.settle(3000);
    h.streamer.set_mode(StreamMode::Realtime);
    // A level-3 leaf straight ahead that the flight will split.
    let ahead = start + DVec3::new(900.0, 0.0, -60.0);
    let target = h
        .streamer
        .cut(GRID)
        .into_iter()
        .filter(|leaf| leaf.key.level == 3 && !leaf.void)
        .min_by(|a, b| {
            let da = distance(ahead, &a.key.aabb_voxels().as_daabb());
            let db = distance(ahead, &b.key.aabb_voxels().as_daabb());
            da.total_cmp(&db)
        })
        .expect("a level-3 leaf ahead");
    let bounds = target.key.aabb_voxels().as_daabb();
    let threshold = 8.0 * focal() / 24.0;
    let mut eye_frame = None;
    let mut split_frame = None;
    for i in 1..2000_u32 {
        let eye = start + forward * (speed * f64::from(i) / 60.0);
        h.camera(eye, forward, forward * speed);
        h.step();
        if eye_frame.is_none() && distance(eye, &bounds) < threshold {
            eye_frame = Some(i);
        }
        if split_frame.is_none() {
            let wants = h
                .streamer
                .cut(GRID)
                .iter()
                .find(|leaf| leaf.key == target.key)
                .is_none_or(|leaf| leaf.e > 1.0);
            if wants {
                split_frame = Some(i);
            }
        }
        if eye_frame.is_some() && split_frame.is_some() {
            break;
        }
    }
    let (eye_frame, split_frame) = (
        eye_frame.expect("the eye reaches the threshold"),
        split_frame.expect("the leaf wants to split"),
    );
    let lead = f64::from(eye_frame - split_frame) / 60.0;
    println!("look-ahead: split wanted {lead:.3} s before the eye reached the threshold");
    assert!((lead - 0.5).abs() <= 1.5 / 60.0, "lead {lead} s");
}

#[test]
fn incremental_walk_equals_a_full_walk() {
    let spec = WorldSpec::small();
    let mut h = Harness::single(
        StreamMode::Inline,
        Setup {
            seed: 9,
            job_delay: (0, 3),
            residency: (0, 2),
            validate: false,
        },
    );
    let mut rng = Rng::new(77, 3);
    let mut eye = spec.above(0.0, 0.0, 40.0);
    let mut checked = 0_u32;
    let mut paths = 0_u32;
    h.camera(eye, DVec3::X, DVec3::ZERO);
    for _ in 0..30 {
        h.step();
    }
    while paths < 1000 {
        // A random target around the cube (some paths go far out, some hug a face).
        let target = spec.centre.as_dvec3()
            + DVec3::new(
                rng.range_f64(-1600.0, 1600.0),
                rng.range_f64(-1600.0, 1600.0),
                rng.range_f64(-1600.0, 1600.0),
            );
        let frames = 8 + rng.range_u32(0, 16);
        let step = (target - eye) / f64::from(frames);
        let forward = if step.length() > 0.0 { step } else { DVec3::X };
        let mut compared = false;
        for _ in 0..frames {
            eye += step;
            h.camera(eye, forward, step * 60.0);
            let report = h.step();
            if report.walk_complete {
                h.streamer
                    .check_walk()
                    .unwrap_or_else(|error| panic!("path {paths}, frame {}: {error}", h.frame));
                checked += 1;
                compared = true;
            }
        }
        // At the end of the path the camera holds still until a walk completes (a walk may span
        // frames while the camera moves kilometres per frame).
        h.camera(eye, forward, DVec3::ZERO);
        let mut held = 0;
        while !compared {
            let report = h.step();
            held += 1;
            assert!(
                held <= 10,
                "path {paths}: no walk completed within 10 still frames"
            );
            if report.walk_complete {
                h.streamer
                    .check_walk()
                    .unwrap_or_else(|error| panic!("path {paths}, frame {}: {error}", h.frame));
                checked += 1;
                compared = true;
            }
        }
        paths += 1;
    }
    println!(
        "walk check: {paths} paths, each compared; {checked} frames compared with a full walk"
    );
    assert_eq!(paths, 1000);
}

#[test]
fn an_opaque_class_from_a_rebuilt_group_wakes_the_neighbours() {
    // One build fails, so a chunk deep in the rock has no class and the chunk beside it towards
    // the eye is not buried: it splits. A second later the failed chunk is rebuilt as a group
    // (§5.4) and turns out Opaque. The shell is closed now, and a full walk merges the split
    // neighbour again; so must the incremental walk of an eye that stands still (§7.5).
    let spec = WorldSpec {
        declare_shape: false,
        cube_frame: false,
        ..WorldSpec::small()
    };
    let tau = 12.0;
    let config = StreamConfig {
        tau_px: tau,
        skyline_gain: 1.0,
        ..test_config(StreamMode::Inline)
    };
    let eye = spec.above(100.0, -50.0, 20.0);
    let start = || {
        let mut h = Harness::new(config.clone(), &[(GRID, spec)], Setup::default());
        h.camera(eye, DVec3::new(1.0, 0.2, -0.1), DVec3::ZERO);
        h
    };
    let mut h = start();
    h.settle(3000);
    let cut = h.streamer.cut(GRID);
    let buried = |key: LodKey| {
        let leaf = cut.iter().find(|leaf| leaf.key == key);
        leaf.is_some_and(|leaf| leaf.class == Some(NodeClass::Opaque))
    };
    // A buried leaf that only its shell keeps from splitting, and a neighbour of its level that
    // is too far away to split itself.
    let (near, far) = cut
        .iter()
        .filter(|l| l.key.level > 0 && l.never_split && reference_e(l.key, eye, tau) > 1.2)
        .find_map(|leaf| {
            Face::ALL
                .map(|f| LodKey::new(leaf.key.level, leaf.key.pos + f.normal()))
                .into_iter()
                .find(|&key| buried(key) && reference_e(key, eye, tau) < 0.95)
                .map(|far| (leaf.key, far))
        })
        .expect("a buried leaf at the refinement distance");
    let mut h = start();
    crate::mock::lock(&h.ctl).fail_once.push(far);
    let leaf = |h: &Harness, key: LodKey| h.streamer.cut(GRID).into_iter().find(|l| l.key == key);
    let (mut shown, mut split, mut rebuilt) = (false, None, None);
    for frame in 0..600 {
        h.step();
        h.streamer
            .check_walk()
            .unwrap_or_else(|error| panic!("frame {frame}: {error}"));
        let class = leaf(&h, far).and_then(|l| l.class);
        let near_is_leaf = leaf(&h, near).is_some();
        shown |= near_is_leaf;
        if shown && !near_is_leaf {
            split.get_or_insert(frame);
        }
        if split.is_some() && class == Some(NodeClass::Opaque) {
            rebuilt.get_or_insert(frame);
        }
    }
    println!("{near:?} split in frame {split:?}, {far:?} rebuilt in frame {rebuilt:?}");
    assert!(split.is_some() && rebuilt.is_some());
    assert!(leaf(&h, near).is_some_and(|l| l.never_split));
}

/// The test config with a walk budget of 64 visits per frame (the smallest allowed): a walk of
/// the few hundred nodes of the test cuts takes several frames, as one of Heimat's 12,000–15,000
/// nodes does with 6,000 visits.
fn small_walk_budget(mode: StreamMode) -> StreamConfig {
    StreamConfig {
        max_visits: 64,
        ..test_config(mode)
    }
}

/// Steps `frames` frames, calling `before(h, i)` before frame `i`; checks every complete walk
/// against a full walk and returns how many frames completed one.
fn complete_walks(h: &mut Harness, frames: u32, before: &mut dyn FnMut(&mut Harness, u32)) -> u32 {
    let mut complete = 0;
    for i in 0..frames {
        before(h, i);
        if h.step().walk_complete {
            complete += 1;
            h.streamer
                .check_walk()
                .unwrap_or_else(|error| panic!("frame {}: {error}", h.frame));
        }
    }
    complete
}

#[test]
fn a_bias_change_in_every_frame_does_not_starve_the_walk() {
    // The governor moves the Primary bias by 0.3 % per frame, for up to 135 frames (§3.7). A
    // full walk per change that restarts at the first root evaluates only the first
    // max_visits / 2 nodes of the walk order in every frame, and the walk never completes; a
    // bias change moves the thresholds instead, through the odometer's drift.
    let spec = WorldSpec::small();
    let mut h = Harness::new(
        small_walk_budget(StreamMode::Settle),
        &[(GRID, spec)],
        Setup::default(),
    );
    h.views[0].lod_bias = 1.5;
    let eye = spec.above(60.0, -30.0, 25.0);
    h.camera(eye, DVec3::new(1.0, 0.2, -0.3), DVec3::ZERO);
    h.settle(5000);
    h.streamer.set_mode(StreamMode::Realtime);
    let nodes = h.streamer.node_count();
    assert!(
        nodes > 64,
        "{nodes} nodes: a walk must take more than one frame"
    );
    let complete = complete_walks(&mut h, 135, &mut |h, _| {
        h.views[0].lod_bias *= 0.997;
    });
    println!(
        "bias ramp 1.5 -> {:.3} over 135 frames, {nodes} nodes, 64 visits per frame: {complete} \
         complete walks",
        h.views[0].lod_bias
    );
    assert!(
        complete >= 10,
        "{complete} complete walks in 135 frames of a bias ramp"
    );
    // After the ramp the cut follows the new bias: a complete walk agrees with a full one.
    let mut settled = false;
    for _ in 0..600 {
        if h.step().walk_complete {
            h.streamer
                .check_walk()
                .expect("the walk matches a full walk");
            settled = true;
        }
    }
    assert!(settled);
}

#[test]
fn a_moving_telescope_does_not_starve_the_walk() {
    // A Frustum view refines only inside its frustum, so moving or turning it changes `inside_v`
    // for the nodes its frustum gains or loses. Making only those due keeps the walk
    // incremental; a full walk per frame (restarted at the first root) never completed.
    let spec = WorldSpec::small();
    let mut h = Harness::new(
        small_walk_budget(StreamMode::Settle),
        &[(GRID, spec)],
        Setup::default(),
    );
    let telescope = ViewDesc {
        id: ViewId(2),
        kind: ViewKind::Frustum,
        fov_y: 2.0_f64.to_radians(),
        aspect: 1.0,
        viewport_px: [1080, 1080],
        lod_bias: 1.0,
        priority_weight: 1.0,
    };
    h.views = vec![primary_desc(), telescope];
    let place = |h: &mut Harness, eye: DVec3, target: DVec3, velocity: DVec3| {
        let up = spec.up(eye);
        h.grids[0].views = vec![
            grid_view(ViewId(0), eye, DVec3::new(1.0, 0.0, -0.3), velocity, up),
            grid_view(ViewId(2), eye, target - eye, velocity, up),
        ];
    };
    let start = spec.above(-300.0, 0.0, 40.0);
    place(&mut h, start, spec.above(300.0, 0.0, 0.0), DVec3::ZERO);
    h.settle(5000);
    h.streamer.set_mode(StreamMode::Realtime);
    let nodes = h.streamer.node_count();
    assert!(
        nodes > 64,
        "{nodes} nodes: a walk must take more than one frame"
    );
    let velocity = DVec3::new(60.0, 0.0, 0.0);
    let complete = complete_walks(&mut h, 300, &mut |h, i| {
        let t = f64::from(i) / 60.0;
        let eye = start + velocity * t;
        // The telescope pans along a line on the ground, 2° per second.
        let (s, c) = det::sin_cos(0.035 * t);
        let target = spec.above(300.0 * c, 300.0 * s, 0.0);
        place(h, eye, target, velocity);
    });
    println!(
        "telescope following a moving player and panning, {nodes} nodes, 64 visits per frame: \
         {complete} complete walks in 300 frames"
    );
    assert!(
        complete >= 10,
        "{complete} complete walks in 300 frames of a moving telescope"
    );
}

#[test]
fn a_telescope_opened_again_voids_the_remembered_thresholds() {
    // After a telescope closes, the nodes the eye had split keep the merge threshold and their
    // skyline flag for 20 s. Opened again within that time, the ordinary rule applies at once,
    // and a resting eye brings no drift that would wake those nodes (§7.5).
    let spec = WorldSpec::small();
    // Without the silhouette band, only the skyline gain holds the split nodes at the horizon.
    let config = StreamConfig {
        silhouette_gain: 1.0,
        skyline_max_altitude_m: 30.0,
        ..test_config(StreamMode::Settle)
    };
    let setup = Setup {
        job_delay: (6, 6),
        ..Setup::default()
    };
    let mut h = Harness::new(config, &[(GRID, spec)], setup);
    let eye = spec.above(60.0, -30.0, 25.0);
    let forward = DVec3::new(1.0, 0.2, -0.3);
    h.camera(eye, forward, DVec3::ZERO);
    h.settle(5000);
    h.streamer.set_mode(StreamMode::Realtime);
    let leaves = |h: &Harness| -> Vec<LodKey> {
        let mut keys: Vec<_> = h.streamer.cut(GRID).iter().map(|l| l.key).collect();
        keys.sort_unstable();
        keys
    };
    let before = leaves(&h);
    let mut short = 0;
    for frames in 1..=8 {
        // An open telescope's pressure turns the skyline gain off and the eye's cut gets
        // coarser. Here an eye above the skyline altitude does the same.
        h.streamer.set_primary_aside(true);
        h.camera(spec.above(60.0, -30.0, 35.0), forward, DVec3::ZERO);
        complete_walks(&mut h, 300, &mut |_, _| {});
        h.streamer.set_primary_aside(false);
        h.camera(eye, forward, DVec3::ZERO);
        complete_walks(&mut h, frames, &mut |_, _| {});
        short += u32::from(leaves(&h) != before);
        h.streamer.set_primary_aside(true);
        let complete = complete_walks(&mut h, 30, &mut |_, _| {});
        assert!(complete > 0, "{frames} frames: no complete walk");
        h.streamer.set_primary_aside(false);
        complete_walks(&mut h, 300, &mut |_, _| {});
    }
    assert!(short > 0, "the eye had its cut back before every reopening");
}

/// The Primary frustum of the harness at `eye` looking along `forward`, built as the streamer
/// builds it (`crate::view::frustum`).
fn primary_frustum(spec: &WorldSpec, eye: DVec3, forward: DVec3) -> Frustum {
    let desc = primary_desc();
    let rotation = look(forward, spec.up(eye));
    Frustum::from_rotation_fov(
        Mat3::from_quat(rotation.normalize().as_quat()).transpose(),
        desc.fov_y as f32,
        desc.aspect as f32,
    )
}

#[test]
fn lag_metrics_use_the_current_eye() {
    // Splits are budget-limited (120 resident chunks), so leaves near the flight line want to
    // split for a long time. The walk re-evaluates such a leaf only when its decision may
    // change, so its stored e_eye lags behind the eye; A4's lag share and maximum are measured
    // at the current eye (STREAMING.md §9), every frame.
    let spec = WorldSpec::small();
    let config = StreamConfig {
        max_resident: 120,
        ..test_config(StreamMode::Realtime)
    };
    let tau = config.tau_px;
    let mut h = Harness::new(config, &[(GRID, spec)], Setup::default());
    let forward = DVec3::new(1.0, 0.0, -0.2);
    let velocity = DVec3::new(200.0, 0.0, 0.0);
    let mut eye = spec.above(-500.0, 0.0, 30.0);
    let mut behind = 0;
    let mut worst = (0.0, 0.0, 0);
    let mut lagging_frames = 0;
    for _ in 0..360 {
        eye += velocity / 60.0;
        h.camera(eye, forward, velocity);
        let report = h.step();
        let frustum = primary_frustum(&spec, eye, forward);
        let cut = h.streamer.cut(GRID);
        // Drawn non-void established leaves in the Primary frustum (a subset of what A4
        // counts), with e_eye recomputed at the eye with the frame's bias.
        let mut fresh: f64 = 0.0;
        for chunk in h.streamer.drawn(GRID) {
            if !chunk.resident || chunk.regular_quads == 0 || chunk.display.fade != FadeCmd::Full {
                continue;
            }
            let Some(leaf) = cut.iter().find(|leaf| leaf.key == chunk.key) else {
                continue;
            };
            // Never-split leaves and leaves the core hides from the eye do not lag.
            if leaf.never_split || leaf.in_family || leaf.hidden {
                continue;
            }
            let b = chunk.key.aabb_voxels().as_daabb();
            if !frustum.intersects_aabb((b.center() - eye).as_vec3(), b.half_extent().as_vec3()) {
                continue;
            }
            let f = focal();
            let bias = if chunk.key.level == 1 {
                det::min(report.bias, 2.0 * f / (240.0 * tau))
            } else {
                report.bias
            };
            let d = det::max(distance(eye, &b), 0.5);
            let e_eye = f64::from(1_u32 << chunk.key.level) * f / (tau * bias * d);
            fresh = det::max(fresh, e_eye);
        }
        if fresh > 1.15 {
            lagging_frames += 1;
        }
        if fresh > report.lag_max * (1.0 + 1e-9) + 1e-9 {
            behind += 1;
            if fresh - report.lag_max > worst.0 - worst.1 {
                worst = (fresh, report.lag_max, h.frame);
            }
        }
    }
    println!(
        "budget-limited flight at 200 m/s: {lagging_frames} of 360 frames with a leaf lagging \
         (e_eye > 1.15); reported lag_max below the current one in {behind} frames (worst: \
         {:.2} vs {:.2} at frame {})",
        worst.0, worst.1, worst.2
    );
    assert!(lagging_frames > 30, "the flight must lag to test anything");
    assert_eq!(
        behind, 0,
        "lag_max must be measured at the current eye (worst {:.2} reported {:.2} at frame {})",
        worst.0, worst.1, worst.2
    );
}

#[test]
fn swept_meshes_keep_their_class() {
    // Walls-only (opaque) children built by a split and never inserted stay held by their nodes
    // after the region merges; the lifetime sweep frees them and hands their meshes to the
    // memory cache. Cached as Mixed, a revisit believes them Mixed and turns their
    // neighbours' walls on (§5.3 rule (b)), which `validate()` cannot see (its reference uses
    // the same class).
    let spec = WorldSpec {
        declare_shape: false,
        ..WorldSpec::small()
    };
    let config = StreamConfig {
        node_ttl_frames: 30,
        ..test_config(StreamMode::Settle)
    };
    let mut h = Harness::new(config, &[(GRID, spec)], Setup::default());
    let source = CubeSource::new(spec.centre, spec.half, false);
    let wrong = |h: &Harness| -> (usize, usize, Option<LodKey>) {
        let cut = h.streamer.cut(GRID);
        let opaque = cut
            .iter()
            .filter(|leaf| source.classify(leaf.key) == NodeClass::Opaque)
            .count();
        let bad: Vec<LodKey> = cut
            .iter()
            .filter(|leaf| leaf.class.is_some_and(|c| c != source.classify(leaf.key)))
            .map(|leaf| leaf.key)
            .collect();
        (opaque, bad.len(), bad.first().copied())
    };
    let eye = spec.above(150.0, -80.0, 12.0);
    h.camera(eye, DVec3::new(1.0, 0.2, -0.3), DVec3::ZERO);
    h.settle(5000);
    let (opaque, bad, _) = wrong(&h);
    assert!(opaque > 20, "{opaque} opaque leaves");
    assert_eq!(bad, 0);
    // Far away: the tree shrinks to its roots and the sweep frees the rest.
    h.camera(
        spec.above(0.0, 0.0, 30_000.0),
        DVec3::new(0.0, 0.0, -1.0),
        DVec3::ZERO,
    );
    for _ in 0..900 {
        h.step();
    }
    let nodes = h.streamer.node_count();
    assert!(nodes <= 64, "{nodes} nodes left after 900 frames far away");
    // Back to the same place.
    h.camera(eye, DVec3::new(1.0, 0.2, -0.3), DVec3::ZERO);
    h.settle(5000);
    let (opaque, bad, first) = wrong(&h);
    println!(
        "revisit after the sweep: {opaque} opaque leaves, {bad} with a wrong class ({first:?}); \
         {} memory-cache hits",
        crate::mock::lock(&h.ctl).stats.mem_hits
    );
    assert!(
        crate::mock::lock(&h.ctl).stats.mem_hits > 0,
        "the revisit used the cache"
    );
    assert_eq!(
        bad, 0,
        "cut leaves with a class the cache got wrong, e.g. {first:?}"
    );
}

#[test]
fn governor_rule() {
    let mut governor = Governor::new(16.6);
    assert_eq!(governor.bias(), 1.0);
    // Slow GPU frames raise the bias by 1.8 % per observation, up to 1.5.
    assert_eq!(governor.observe(16.0), 1.018);
    assert_eq!(governor.observe(15.0), 1.018 * 1.018);
    let mut bias = 0.0;
    for _ in 0..100 {
        bias = governor.observe(25.0);
    }
    assert_eq!(bias, 1.5);
    // Between 70 % and 88 % of the target nothing changes.
    assert_eq!(governor.observe(0.8 * 16.6), 1.5);
    assert_eq!(governor.observe(0.88 * 16.6), 1.5);
    // Fast frames lower it by 0.3 % per observation, down to 1.0.
    assert_eq!(governor.observe(5.0), 1.5 * 0.997);
    for _ in 0..1000 {
        bias = governor.observe(5.0);
    }
    assert_eq!(bias, 1.0);
    // Non-finite times are ignored.
    assert_eq!(governor.observe(f64::NAN), 1.0);
    assert_eq!(governor.target_ms(), 16.6);
}
