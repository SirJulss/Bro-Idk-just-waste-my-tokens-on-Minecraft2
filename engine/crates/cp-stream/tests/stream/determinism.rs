//! Determinism (STREAMING.md I12, §7.12): two Inline runs of the same flight give identical sink
//! command logs and reports; a Deterministic run validates every frame and its incremental walk
//! equals a full walk at every 64th frame.

// The tests print what they measure (as the other crates' measurement tests do).
#![allow(clippy::print_stdout)]

use cp_core::ids::BlockStateId;
use cp_core::math::{DVec3, IVec3};
use cp_stream::{FrameReport, StreamMode};
use cp_voxel::CellEdit;

use crate::mock::{GRID, Harness, Op, Setup, WorldSpec};

/// The frame report without its wall-clock timings.
fn strip(report: &FrameReport) -> FrameReport {
    FrameReport {
        select_us: 0.0,
        apply_us: 0.0,
        walls_us: 0.0,
        publish_us: 0.0,
        select_parts_us: [0.0; 3],
        ..*report
    }
}

/// A low pass of 600 frames at 120 m/s with a few digs, in `mode`.
fn low_pass(mode: StreamMode) -> (Harness, Vec<FrameReport>) {
    let spec = WorldSpec::small();
    let mut h = Harness::single(
        mode,
        Setup {
            seed: 31,
            job_delay: (0, 6),
            residency: (0, 4),
            validate: true,
        },
    );
    let start = spec.above(-500.0, -200.0, 50.0);
    let velocity = DVec3::new(120.0, 40.0, 0.0);
    let mut reports = Vec::new();
    for i in 0..600_u32 {
        let eye = start + velocity * (f64::from(i) / 60.0);
        h.camera(eye, velocity + DVec3::new(0.0, 0.0, -30.0), velocity);
        if i % 100 == 50 {
            let cell = (eye - DVec3::new(0.0, 0.0, 52.0)).floor().as_ivec3();
            let digs: Vec<CellEdit> = (0..8)
                .map(|k| CellEdit {
                    cell: cell + IVec3::new(k % 2, (k / 2) % 2, k / 4),
                    state: BlockStateId::AIR,
                })
                .collect();
            h.edit(GRID, &digs);
        }
        reports.push(strip(&h.step()));
    }
    (h, reports)
}

#[test]
fn inline_runs_give_identical_command_logs() {
    let (a, reports_a) = low_pass(StreamMode::Inline);
    let (b, reports_b) = low_pass(StreamMode::Inline);
    let inserts = a
        .sink
        .log
        .iter()
        .filter(|op| matches!(op, Op::Insert(..)))
        .count();
    println!(
        "inline low pass: {} sink commands ({inserts} inserts), {} transitions",
        a.sink.log.len(),
        a.streamer.stats().transitions
    );
    assert!(a.sink.log.len() > 1000);
    assert_eq!(a.sink.log.len(), b.sink.log.len());
    for (i, (x, y)) in a.sink.log.iter().zip(&b.sink.log).enumerate() {
        assert_eq!(x, y, "command {i} differs");
    }
    assert_eq!(reports_a, reports_b);
}

#[test]
fn prefetch_requests_carry_their_own_first_publication() {
    // A prefetch family (the children of a running split, band 3) is a request of its own: its
    // publish_frame is the frame it was first published, not its parent family's, or
    // Deterministic mode applies its result early and blocks the frame on it (§3.8, §7.12).
    let (h, _) = low_pass(StreamMode::DETERMINISTIC);
    let ctl = crate::mock::lock(&h.ctl);
    println!(
        "deterministic low pass: {} prefetch requests, {} carrying an earlier publish frame",
        ctl.prefetch_requests, ctl.prefetch_early
    );
    assert!(ctl.prefetch_requests > 0, "the flight prefetched nothing");
    assert_eq!(ctl.prefetch_early, 0);
}

#[test]
fn deterministic_mode_validates_every_frame_and_matches_full_walks() {
    let (h, reports) = low_pass(StreamMode::DETERMINISTIC);
    let stats = h.streamer.stats();
    println!(
        "deterministic low pass: {} transitions, {} walk checks ({} failed), {} validations \
         failed",
        stats.transitions, stats.walk_checks, stats.walk_mismatches, stats.invariant_failures
    );
    assert!(stats.transitions > 50);
    assert_eq!(stats.invariant_failures, 0);
    assert_eq!(stats.walk_mismatches, 0);
    // 600 frames: at least the checks of frames 64, 128, ... (or the first complete walk after).
    assert!(stats.walk_checks >= 8, "{} walk checks", stats.walk_checks);
    assert!(
        reports.iter().all(|r| r.bias == 1.0),
        "Deterministic mode runs at bias 1.0"
    );
    let (again, _) = low_pass(StreamMode::DETERMINISTIC);
    assert_eq!(h.sink.log, again.sink.log, "Deterministic runs differ");
}

#[test]
fn deterministic_mode_uses_the_requested_primary_bias() {
    let eye = WorldSpec::small().above(0.0, 0.0, 2.0);
    let settled_size = |bias| {
        let mut h = Harness::single(StreamMode::DETERMINISTIC, Setup::default());
        h.views[0].lod_bias = bias;
        h.camera(eye, DVec3::X, DVec3::ZERO);
        h.settle(3000);
        assert_eq!(h.step().bias, bias);
        h.streamer.cut(GRID).len()
    };
    assert!(settled_size(1.5) < settled_size(1.0));
}
