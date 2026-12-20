//! Budgets (STREAMING.md §7.5, I7): the hard caps hold under a τ = 1 px stress test, two grids
//! share the caps by priority, a grid nobody draws keeps only its roots, and selection stays
//! within 0.5 ms P99 for 6,000 active nodes (release, ignored by default).

// The tests print what they measure (as the other crates' measurement tests do).
#![allow(clippy::print_stdout)]

use cp_core::coords::LodKey;
use cp_core::hash::Rng;
use cp_core::ids::{BodyId, GridId};
use cp_core::math::{DVec3, IVec3};
use cp_stream::{StreamConfig, StreamMode, ViewDesc, ViewId, ViewKind};

use crate::mock::{GRID, Harness, Setup, WorldSpec, grid_view, primary_desc, test_config};

#[test]
fn caps_hold_under_a_one_pixel_stress_test() {
    let spec = WorldSpec::small();
    let config = StreamConfig {
        tau_px: 1.0,
        max_resident: 1500,
        max_in_frustum: 500,
        mode: StreamMode::Realtime,
        ..StreamConfig::default()
    };
    let mut h = Harness::new(
        config,
        &[(GRID, spec)],
        Setup {
            seed: 21,
            job_delay: (0, 3),
            residency: (0, 2),
            validate: true,
        },
    );
    // The demand stress of τ = 1 px with a fixed view direction; turning is the next test.
    let mut rng = Rng::new(21, 2);
    let mut eye = spec.above(0.0, 0.0, 50.0);
    let mut velocity = DVec3::new(150.0, 40.0, 0.0);
    let forward = DVec3::new(1.0, 0.0, -0.3);
    let (mut limited, mut max_resident, mut max_frustum) = (0, 0, 0);
    for frame in 0..900 {
        if frame % 100 == 0 {
            velocity = DVec3::new(
                rng.range_f64(-200.0, 200.0),
                rng.range_f64(-200.0, 200.0),
                0.0,
            );
        }
        eye += velocity / 60.0;
        let c = spec.centre.as_dvec3();
        for axis in 0..2 {
            if (eye[axis] - c[axis]).abs() > 700.0 {
                velocity[axis] = -velocity[axis];
            }
        }
        h.camera(eye, forward, velocity);
        let report = h.step();
        assert!(
            report.resident <= 1500,
            "frame {frame}: {} resident",
            report.resident
        );
        assert!(
            report.in_frustum <= 500,
            "frame {frame}: {} in frustum",
            report.in_frustum
        );
        limited += u32::from(report.budget_limited);
        max_resident = max_resident.max(report.resident);
        max_frustum = max_frustum.max(report.in_frustum);
        if frame % 150 == 0 {
            // The in-frustum count against an independent count over the sink's items.
            let rotation = crate::mock::look(forward, DVec3::Z);
            let frustum = cp_core::math::Frustum::from_rotation_fov(
                cp_core::math::Mat3::from_quat(rotation.as_quat()).transpose(),
                60.0_f32.to_radians(),
                16.0 / 9.0,
            );
            let clock = Harness::clock(h.frame);
            let independent = h
                .sink
                .items
                .values()
                .filter(|item| item.display.fade.keeps_any(clock))
                .filter(|item| item.mesh.regular > 0 || !item.display.walls.is_empty())
                .filter(|item| {
                    let b = item.key.lod.aabb_voxels().as_daabb();
                    frustum.intersects_aabb((b.center() - eye).as_vec3(), b.half_extent().as_vec3())
                })
                .count();
            assert_eq!(independent as u32, report.in_frustum, "frame {frame}");
            println!(
                "frame {frame}: resident {} drawn {} hidden {} walls-only {} open {} preparing {} \
                 in frustum {}",
                report.resident,
                report.drawn,
                report.hidden,
                report.dormant_resident,
                report.open_families,
                report.preparing_families,
                report.in_frustum
            );
        }
    }
    println!(
        "τ = 1 px: max {max_resident} resident (cap 1500), {max_frustum} in frustum (cap 500), \
         {limited} of 900 frames budget-limited"
    );
    assert!(limited > 0, "the stress test never reached a cap");
    assert!(
        max_resident > 1000,
        "the caps were not approached ({max_resident})"
    );
}

#[test]
fn caps_hold_under_a_one_pixel_stress_test_with_slow_drains() {
    // The stress test above, with the frame's result drain cut short the way its wall-clock
    // limit (0.25 ms) cuts it on a loaded machine, but reproducibly: a seeded number of results
    // per frame. Results then arrive in bursts, many families start together, and ramp starts,
    // reversals and forced merges show walls and parents that admission's projection does not
    // hold. The caps hold in every frame (I7). (Before the start gates, these budgets carried
    // the in-frustum count to 502–530.)
    let spec = WorldSpec::small();
    for (lo, hi) in [(2, 40), (4, 32), (4, 64), (8, 16), (0, 40), (6, 48)] {
        let config = StreamConfig {
            tau_px: 1.0,
            max_resident: 1500,
            max_in_frustum: 500,
            max_result_ms: 1.0e9,
            mode: StreamMode::Realtime,
            ..StreamConfig::default()
        };
        let mut h = Harness::new(
            config,
            &[(GRID, spec)],
            Setup {
                seed: 21,
                job_delay: (0, 3),
                residency: (0, 2),
                validate: true,
            },
        );
        crate::mock::lock(&h.ctl).frame_results = Some((lo, hi));
        let mut rng = Rng::new(21, 2);
        let mut eye = spec.above(0.0, 0.0, 50.0);
        let mut velocity = DVec3::new(150.0, 40.0, 0.0);
        let forward = DVec3::new(1.0, 0.0, -0.3);
        let (mut max_resident, mut max_frustum, mut limited) = (0, 0, 0);
        for frame in 0..900 {
            if frame % 100 == 0 {
                velocity = DVec3::new(
                    rng.range_f64(-200.0, 200.0),
                    rng.range_f64(-200.0, 200.0),
                    0.0,
                );
            }
            eye += velocity / 60.0;
            let c = spec.centre.as_dvec3();
            for axis in 0..2 {
                if (eye[axis] - c[axis]).abs() > 700.0 {
                    velocity[axis] = -velocity[axis];
                }
            }
            h.camera(eye, forward, velocity);
            let report = h.step();
            assert!(
                report.resident <= 1500,
                "frame {frame}: {} resident",
                report.resident
            );
            assert!(
                report.in_frustum <= 500,
                "{lo}..{hi} results per frame, frame {frame}: {} in frustum",
                report.in_frustum
            );
            max_resident = max_resident.max(report.resident);
            max_frustum = max_frustum.max(report.in_frustum);
            limited += u32::from(report.budget_limited);
        }
        println!(
            "τ = 1 px, {lo}..{hi} results per frame: max {max_resident} resident, {max_frustum} \
             in frustum (cap 500), {limited} of 900 frames budget-limited"
        );
        assert!(
            max_frustum > 400,
            "the caps were not approached ({max_frustum})"
        );
    }
}

#[test]
fn drawn_stays_sorted_and_matches_the_sink_across_grid_changes() {
    let first = GridId::Body(BodyId(1));
    let second = GridId::Body(BodyId(2));
    let spec = WorldSpec::small();
    let mut h = Harness::new(
        test_config(StreamMode::Settle),
        &[(second, spec)],
        Setup::default(),
    );
    // The second grid changes slots twice. Compare to the independent sink, even
    // while a cut is changing and uploads are pending.
    let check = |h: &Harness| {
        for id in [first, second] {
            let actual = h.streamer.drawn(id);
            let expected = h.held(id);
            assert_eq!(actual.len(), expected.len(), "grid {id:?}");
            for (chunk, (key, item)) in actual.iter().zip(expected) {
                assert_eq!(chunk.key, key);
                assert_eq!(chunk.display, item.display);
                assert_eq!(chunk.regular_quads, item.mesh.regular);
                assert_eq!(chunk.resident, item.resident_at < h.sink.flushes);
            }
        }
    };
    for (stage, height) in [(0, 2500.), (1, 150.), (2, 650.), (3, 2500.)] {
        if stage == 1 || stage == 3 {
            h.add(first, spec);
        } else if stage == 2 {
            h.streamer.remove_grid(first, &mut h.sink);
            h.grids.retain(|g| g.grid != first);
        }
        check(&h);
        h.camera(spec.above(0., 0., height), DVec3::NEG_Z, DVec3::ZERO);
        for _ in 0..3000 {
            let report = h.step();
            check(&h);
            if report.settled {
                break;
            }
        }
        assert!(h.streamer.is_settled());
        assert!(!h.held(second).is_empty());
        assert_eq!(!h.held(first).is_empty(), stage == 1 || stage == 3);
    }
}

#[test]
fn a_regrown_grid_id_shows_only_its_new_world() {
    // Revisions are session-local counters that start at 0 in every world, and the memory
    // cache is keyed by (chunk, revision). A grid removed and added again under the same id
    // with another world must not be served the old world's meshes.
    let old = WorldSpec::small();
    let new = WorldSpec {
        half: 700,
        centre: IVec3::new(-5, 9, 3),
        ..WorldSpec::small()
    };
    let mut h = Harness::single(StreamMode::Settle, Setup::default());
    let forward = DVec3::new(1.0, 0.3, -0.5);
    h.camera(old.above(50.0, 20.0, 40.0), forward, DVec3::ZERO);
    h.settle(3000);
    // Climbing merges the cut: the meshes that leave the sink go to the memory cache.
    for height in [300.0, 900.0, 2500.0] {
        h.camera(old.above(50.0, 20.0, height), forward, DVec3::ZERO);
        h.settle(3000);
    }
    h.streamer.remove_grid(GRID, &mut h.sink);
    h.grids.retain(|g| g.grid != GRID);
    assert!(h.sink.items.is_empty());
    h.add(GRID, new);
    for height in [2500.0, 900.0, 300.0, 40.0] {
        h.camera(new.above(50.0, 20.0, height), forward, DVec3::ZERO);
        h.settle(3000);
    }
    let snapshot = h.grid(GRID).snapshot.clone();
    let held = h.held(GRID);
    let foreign: Vec<LodKey> = held
        .iter()
        .filter(|(key, item)| {
            let expected = crate::mock::summary_of(&snapshot, &new, **key)
                .map_or(0, |(_, summary)| summary.regular_quads);
            item.mesh.regular != expected
        })
        .map(|(key, _)| *key)
        .collect();
    let hits = crate::mock::lock(&h.ctl).stats.mem_hits;
    println!(
        "re-added grid: {} held meshes, {} of the old world ({:?}), {hits} memory-cache hits",
        held.len(),
        foreign.len(),
        foreign.first()
    );
    assert!(held.len() > 50);
    assert!(
        foreign.is_empty(),
        "meshes of the removed world: {foreign:?}"
    );
    assert_eq!(crate::mock::lock(&h.ctl).forgotten, vec![GRID]);
}

#[test]
fn a_sudden_turn_keeps_the_resident_cap_and_restores_the_in_frustum_cap() {
    // Admission bounds the in-frustum count of other view directions only through
    // `0.25 · projected resident` (§7.5, marked (A)). Next to a cube edge the cut is lopsided:
    // most fine chunks lie on the face behind the eye. Turning towards them in one frame may
    // exceed the in-frustum cap at once; forced merges with fast fades must then restore it.
    // The test measures the peak and the recovery; the resident cap holds in every frame.
    let spec = WorldSpec::small();
    let config = StreamConfig {
        tau_px: 1.0,
        max_resident: 1500,
        max_in_frustum: 200,
        mode: StreamMode::Realtime,
        ..StreamConfig::default()
    };
    let mut h = Harness::new(
        config,
        &[(GRID, spec)],
        Setup {
            seed: 22,
            job_delay: (0, 2),
            residency: (0, 1),
            validate: false,
        },
    );
    // 40 m inside the +Z/+X edge, 15 m up, looking out over the edge into space.
    let eye = spec.above(f64::from(spec.half) - 40.0, 0.0, 15.0);
    h.camera(eye, DVec3::new(1.0, 0.0, 0.6), DVec3::ZERO);
    for _ in 0..600 {
        let report = h.step();
        assert!(report.resident <= 1500);
        assert_valid_except_caps(&h);
    }
    // Then back over the face, slightly down, in one frame.
    h.camera(eye, DVec3::new(-1.0, 0.1, -0.35), DVec3::ZERO);
    let mut peak = 0;
    let mut over = 0;
    let mut recovered = None;
    for frame in 0..600 {
        let report = h.step();
        assert!(report.resident <= 1500, "{} resident", report.resident);
        assert_valid_except_caps(&h);
        peak = peak.max(report.in_frustum);
        if report.in_frustum > 200 {
            over += 1;
        } else if recovered.is_none() && peak > 200 {
            recovered = Some(frame);
        }
    }
    println!(
        "sudden turn at an edge, τ = 1 px: in-frustum peak {peak} (cap 200), {over} frames above \
         the cap, back under it after {recovered:?} frames"
    );
    if peak > 200 {
        let frames = recovered.expect("the in-frustum count never came back under its cap");
        assert!(frames <= 120, "recovery took {frames} frames");
    }
}

#[test]
fn wanted_merges_start_while_the_in_frustum_count_is_over_its_start_limit() {
    // A session that settles one camera after another (the showcase shots of gate A8): the cut
    // of the last camera, seen from the next one, can hold more chunks in the frustum than the
    // start limit (95 % of the cap) allows. Its wanted merges are what brings the count down,
    // so they must start. Held back by the split rule they waited for good, and forced merges
    // skip nodes that have a family, so the stream never settled again (the E3 acceptance: 1,769
    // merges waiting at 1,782 chunks in the frustum after a jump from a forest to a mountain
    // view).
    let spec = WorldSpec::small();
    let config = StreamConfig {
        tau_px: 4.0,
        max_resident: 1500,
        max_in_frustum: 60,
        mode: StreamMode::Settle,
        ..StreamConfig::default()
    };
    let mut h = Harness::new(
        config,
        &[(GRID, spec)],
        Setup {
            seed: 23,
            validate: false,
            ..Setup::default()
        },
    );
    // 40 m inside the +Z/+X edge, 15 m up, looking out over the edge into space: the fine cut
    // around the eye lies mostly outside the frustum.
    let eye = spec.above(f64::from(spec.half) - 40.0, 0.0, 15.0);
    h.camera(eye, DVec3::new(1.0, 0.0, 0.6), DVec3::ZERO);
    let mut first = None;
    for frame in 0..3000 {
        let report = h.step();
        assert_valid_except_caps(&h);
        if report.settled && frame > 2 {
            first = Some(report);
            break;
        }
    }
    let first = first.expect("the first camera settles");
    // Then 6 km above the face centre, looking down at the whole cube and the old cut.
    h.camera(
        spec.above(0.0, 0.0, 6000.0),
        DVec3::new(0.05, 0.0, -1.0),
        DVec3::ZERO,
    );
    let mut peak = 0;
    let mut settled = None;
    for frame in 0..3000 {
        let report = h.step();
        assert_valid_except_caps(&h);
        peak = peak.max(report.in_frustum);
        if report.settled && frame > 2 {
            settled = Some((frame, report));
            break;
        }
    }
    println!(
        "first camera: {} resident, {} in frustum; after the jump: in-frustum peak {peak} (cap \
         60), settled {:?}",
        first.resident,
        first.in_frustum,
        settled.map(|(frame, report)| (frame, report.resident, report.in_frustum))
    );
    assert!(
        peak > 57,
        "the jump must carry the in-frustum count over the start limit ({peak})"
    );
    let (_, last) = settled.expect("the stream settles after the jump");
    assert!(last.in_frustum <= 60, "{} in frustum", last.in_frustum);
    h.streamer.validate().expect("valid once settled");
}

/// `validate()` without the in-frustum cap: everything else must hold.
fn assert_valid_except_caps(h: &Harness) {
    match h.streamer.validate() {
        Ok(()) => {}
        Err(cp_stream::InvariantError::Caps { resident, .. }) => {
            assert!(
                resident <= h.streamer.config().max_resident,
                "{resident} resident"
            );
        }
        Err(error) => panic!("frame {}: {error}", h.frame),
    }
}

#[test]
fn two_grids_share_the_caps_by_priority() {
    let near = GridId::Body(BodyId(1));
    let far = GridId::Body(BodyId(2));
    let spec = WorldSpec::small();
    let config = StreamConfig {
        tau_px: 4.0,
        max_resident: 700,
        max_in_frustum: 1400,
        mode: StreamMode::Settle,
        ..StreamConfig::default()
    };
    let mut h = Harness::new(
        config,
        &[(near, spec), (far, spec)],
        Setup {
            validate: true,
            ..Setup::default()
        },
    );
    // The player draws `near`; an observer with a quarter of the weight draws `far`. Both stand
    // at the same place of their grid, so only the weight tells them apart.
    h.views = vec![
        primary_desc(),
        ViewDesc {
            id: ViewId(1),
            kind: ViewKind::Omni,
            priority_weight: 0.25,
            ..primary_desc()
        },
    ];
    let eye = spec.above(0.0, 0.0, 40.0);
    for g in &mut h.grids {
        let id = if g.grid == near { ViewId(0) } else { ViewId(1) };
        g.views = vec![grid_view(
            id,
            eye,
            DVec3::new(1.0, 0.0, -0.2),
            DVec3::ZERO,
            DVec3::Z,
        )];
    }
    let mut max_total = 0;
    for _ in 0..400 {
        let report = h.step();
        max_total = max_total.max(report.resident);
        assert!(report.resident <= 700, "{} resident", report.resident);
    }
    let count = |grid| h.held(grid).len();
    let finest = |grid| h.held(grid).keys().map(|k| k.level).min().unwrap_or(99);
    let (n_near, n_far) = (count(near), count(far));
    println!(
        "two grids, cap 700: near holds {n_near} (finest level {}), far holds {n_far} (finest {})",
        finest(near),
        finest(far)
    );
    assert!(n_near + n_far <= 700);
    assert!(
        n_near > n_far,
        "the heavier view must get more of the budget"
    );
    assert!(finest(near) <= finest(far));
    assert!(
        h.streamer.stats().budget_limited_frames > 0,
        "the caps never bound"
    );
}

#[test]
fn a_grid_nobody_draws_keeps_only_its_roots() {
    let spec = WorldSpec::small();
    let mut h = Harness::single(StreamMode::Settle, Setup::default());
    h.camera(spec.above(0.0, 0.0, 20.0), DVec3::X, DVec3::ZERO);
    h.settle(3000);
    let refined = h.streamer.cut(GRID).len();
    assert!(refined > 8);
    for g in &mut h.grids {
        for view in &mut g.views {
            view.draw = false;
        }
    }
    h.settle(3000);
    let cut = h.streamer.cut(GRID);
    println!("draw = false: {refined} leaves before, {} after", cut.len());
    assert_eq!(cut.len(), 8, "{cut:?}");
    assert!(cut.iter().all(|leaf| leaf.key.level == spec.root_level));
    assert!(h.held(GRID).keys().all(|key| key.level == spec.root_level));
}

/// Selection time per frame (steps 4, 5 and 9, µs) of a 1,200-frame low flight over a 3.8 km
/// cube at `tau`: `(most nodes, p50, p99, max)`.
fn selection_times(tau: f64) -> (u32, f64, f64, f64) {
    let spec = WorldSpec {
        half: 1900,
        centre: IVec3::new(5, -3, 7),
        ..WorldSpec::small()
    };
    let config = StreamConfig {
        tau_px: tau,
        max_resident: 20_000,
        max_in_frustum: 20_000,
        mode: StreamMode::Realtime,
        ..test_config(StreamMode::Realtime)
    };
    let mut h = Harness::new(
        config,
        &[(GRID, spec)],
        Setup {
            seed: 5,
            job_delay: (0, 2),
            residency: (0, 1),
            validate: false,
        },
    );
    h.sink.record = false;
    let mut eye = spec.above(0.0, 0.0, 60.0);
    let velocity = DVec3::new(120.0, 30.0, 0.0);
    h.camera(eye, velocity, velocity);
    h.streamer.set_mode(StreamMode::Settle);
    h.settle(5000);
    h.streamer.set_mode(StreamMode::Realtime);
    let mut select = Vec::new();
    let mut nodes = 0;
    for _ in 0..1200 {
        eye += velocity / 60.0;
        h.camera(eye, velocity, velocity);
        let report = h.step();
        select.push(report.publish_us + report.select_us);
        nodes = nodes.max(report.nodes);
    }
    select.sort_by(f64::total_cmp);
    let p50 = select[select.len() / 2];
    let p99 = select[(select.len() * 99) / 100];
    let max = select[select.len() - 1];
    println!(
        "selection at τ = {tau}: {} frames, up to {nodes} nodes: p50 {p50:.1} µs, p99 {p99:.1} µs, max {max:.1} µs",
        select.len()
    );
    (nodes, p50, p99, max)
}

#[test]
#[ignore = "timing: run with --release -- --ignored on an idle machine"]
fn selection_stays_within_half_a_millisecond_for_6000_nodes() {
    let (nodes, _, p99, _) = selection_times(6.0);
    assert!(nodes >= 6000, "only {nodes} nodes");
    assert!(p99 <= 500.0, "selection P99 {p99} µs");
    // A denser cut for information (not part of the requirement).
    selection_times(3.0);
}
