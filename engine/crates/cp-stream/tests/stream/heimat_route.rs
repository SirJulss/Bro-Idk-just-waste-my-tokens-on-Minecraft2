//! Heimat with the real `CubeHillsSource` behind the real producer (STREAMING.md §9, lead
//! decision K3 of §14):
//!
//! - gate A16: two Inline runs of the first 600 frames of the `lowpass` route (10 s from
//!   standing at S to 321 m/s, 50 m above the ground along `+u`) give identical sink command
//!   logs and reports;
//! - I10 and I9 hold in every frame of such a run, the bootstrap from the roots included (a
//!   frame that accepts hundreds of results must not leave a wall mask for the next one);
//! - the deterministic settle at the start of `flight` (standing at S) ends, with fades as the
//!   probes and `--check` run it, and stays settled.
//!
//! cp-stream cannot depend on cp-app, where the routes live (contract §3.1), so the low pass
//! is flown here by its definition (§8.3): constant acceleration of 32.1 m/s² from S along
//! `+u`, 50 m above the highest ground within 48 m, the camera pitched 8.5° down. The states
//! are the 18 palette roles with the flags of the forecast test (`heimat.rs`).

// The tests print what they measure (as the other crates' measurement tests do).
#![allow(clippy::print_stdout)]

use std::sync::Arc;

use cp_core::block::{BlockFlags, BlockRender, RenderClass};
use cp_core::face::{Face, Orientation};
use cp_core::hash::hash_str;
use cp_core::ids::{BodyId, GridId, MaterialId};
use cp_core::math::DVec3;
use cp_jobs::{JobSystem, WorkerPolicy};
use cp_stream::{
    CubeFrame, FrameReport, GridDesc, GridFrame, GridView, RootSet, StreamConfig, StreamFrame,
    StreamMode, StreamTables, Streamer, ViewDesc, ViewId,
};
use cp_voxel::{BaseSource, VoxelSnapshot, VoxelWorld, WorldConfig};
use cp_worldgen::{CubeHillsConfig, CubeHillsSource, CubePalettes};

use crate::heimat::{HEIMAT, O, R, above_z, flags, palette, tables};
use crate::mock::{Harness, MockSink, Op, grid_view, primary_desc};
use crate::produce::RealBackend;

/// The grid of the tests.
const GRID: GridId = GridId::Body(BodyId(0));
/// Frames of one low pass (10 s at 60 Hz, gate A16).
const LOW_PASS_FRAMES: u32 = 600;
/// Acceleration of the low pass: 321 m/s after 10 s.
const LOW_PASS_ACCEL: f64 = 32.1;
/// Height of the low pass above the ground, m.
const LOW_PASS_HEIGHT: f64 = 50.0;
/// Downward pitch of the low-pass camera (8.5°).
const LOW_PASS_PITCH: f64 = -0.15;

/// The content tables of the 18 palette roles: cubes, leaves as cutout, water as fluid.
fn stream_tables(flags: &[BlockFlags]) -> StreamTables {
    let render: Vec<BlockRender> = flags
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let class = if i == 0 {
                return BlockRender::NONE;
            } else if f.contains(BlockFlags::FLUID) {
                RenderClass::Fluid
            } else if f.contains(BlockFlags::CUTOUT) {
                RenderClass::Cutout
            } else {
                RenderClass::Cube
            };
            BlockRender::oriented(class, [MaterialId(i as u16); 6], Orientation::IDENTITY)
        })
        .collect();
    let keys: Vec<Box<str>> = (0..flags.len())
        .map(|i| format!("test:role_{i}").into_boxed_str())
        .collect();
    StreamTables {
        flags: Arc::from(flags),
        render: Arc::from(render),
        cull_group: Arc::from(vec![0_u16; flags.len()]),
        state_keys: Arc::from(keys),
        content_hash: 0x004e_11a7,
    }
}

/// Heimat streamed by the real producer into a recording sink.
struct Heimat {
    streamer: Streamer<RealBackend>,
    sink: MockSink,
    source: Arc<CubeHillsSource>,
    snapshot: Arc<VoxelSnapshot>,
    views: [ViewDesc; 1],
    frame: u64,
    /// Kept alive for the snapshot's world.
    _world: VoxelWorld,
}

impl Heimat {
    fn new(mode: StreamMode, jobs: &JobSystem) -> Self {
        let flags = flags();
        let source = Arc::new(
            CubeHillsSource::new(
                14159,
                HEIMAT,
                CubeHillsConfig {
                    landmarks: true,
                    ..CubeHillsConfig::default()
                },
                CubePalettes::uniform(palette()),
                &flags,
            )
            .expect("Heimat's cube hills are valid"),
        );
        let world = VoxelWorld::new(
            Arc::clone(&source) as Arc<dyn BaseSource>,
            tables(&flags),
            WorldConfig::for_root_level(10),
        );
        let snapshot = Arc::new(world.snapshot());
        let config = StreamConfig {
            mode,
            ..StreamConfig::default()
        };
        let mut streamer = Streamer::new(
            config,
            jobs.spawner(),
            Arc::new(RealBackend::new()),
            stream_tables(&flags),
        )
        .expect("a streamer");
        streamer
            .add_grid(
                GridDesc {
                    grid: GRID,
                    roots: RootSet::body(10),
                    cache_salt: Some(hash_str("cubeplanet:heimat")),
                    cube: Some(CubeFrame {
                        centre: DVec3::splat(O),
                        half_edge: R,
                    }),
                },
                &snapshot,
            )
            .expect("a new grid");
        Self {
            streamer,
            sink: MockSink::new(7, (0, 0)),
            source,
            snapshot,
            views: [primary_desc()],
            frame: 0,
            _world: world,
        }
    }

    /// One frame of `view`: update, validation, flush.
    fn step(&mut self, view: GridView) -> FrameReport {
        self.frame += 1;
        let clock = Harness::clock(self.frame);
        self.sink.clock_ms = clock;
        self.sink.strict = true;
        let grid_views = [view];
        let grids = [GridFrame {
            grid: GRID,
            snapshot: &self.snapshot,
            receipts: &[],
            views: &grid_views,
        }];
        let frame = StreamFrame {
            frame: self.frame,
            clock_ms: clock,
            taa_cut: false,
            views: &self.views,
            grids: &grids,
        };
        let report = self.streamer.update(&frame, &mut self.sink);
        if let Err(error) = self.streamer.validate() {
            panic!("frame {}: {error}", self.frame);
        }
        assert_eq!(self.sink.removed_while_drawn, 0, "frame {}", self.frame);
        self.sink.flush();
        report
    }

    /// The view of low-pass frame `i`.
    fn low_pass_view(&self, i: u32) -> GridView {
        let (face, sa, sb) = self.source.start_point();
        assert_eq!(face, Face::PosZ);
        let t = f64::from(i) / 60.0;
        let a = sa + 0.5 * LOW_PASS_ACCEL * t * t;
        // Above the highest ground within 48 m, so that the path follows the terrain without
        // touching it.
        let eye = (-3..=3)
            .map(|k| above_z(&self.source, a + 16.0 * f64::from(k), sb, LOW_PASS_HEIGHT))
            .fold(above_z(&self.source, a, sb, LOW_PASS_HEIGHT), |best, p| {
                DVec3::new(best.x, best.y, cp_core::det::max(best.z, p.z))
            });
        grid_view(
            ViewId(0),
            eye,
            DVec3::new(1.0, 0.0, LOW_PASS_PITCH),
            DVec3::new(LOW_PASS_ACCEL * t, 0.0, 0.0),
            DVec3::Z,
        )
    }
}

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

/// One Inline low pass from the roots: the sink's command log, the stripped reports and the
/// number of transitions.
fn inline_low_pass(name: &str) -> (Vec<Op>, Vec<FrameReport>, u64) {
    let jobs = JobSystem::with_policy(WorkerPolicy::new(2, 1), name);
    let mut heimat = Heimat::new(StreamMode::Inline, &jobs);
    let mut reports = Vec::with_capacity(LOW_PASS_FRAMES as usize);
    for i in 0..LOW_PASS_FRAMES {
        let view = heimat.low_pass_view(i);
        reports.push(strip(&heimat.step(view)));
    }
    let stats = *heimat.streamer.stats();
    assert_eq!(stats.failed, 0, "failed builds");
    let mut sink = heimat.sink;
    heimat.streamer.shutdown(&mut sink);
    (sink.log, reports, stats.transitions)
}

#[test]
fn inline_low_passes_over_heimat_give_identical_command_logs() {
    // Gate A16: the two runs share nothing but the code; each validates every frame.
    let second = std::thread::spawn(|| inline_low_pass("heimat-lowpass-b"));
    let (log_a, reports_a, transitions) = inline_low_pass("heimat-lowpass-a");
    let (log_b, reports_b, _) = second.join().expect("the second low pass");
    let inserts = log_a
        .iter()
        .filter(|op| matches!(op, Op::Insert(..)))
        .count();
    let resident_max = reports_a.iter().map(|r| r.resident).max().unwrap_or(0);
    println!(
        "Heimat lowpass, Inline, {LOW_PASS_FRAMES} frames with the real generator: {} sink \
         commands ({inserts} inserts), {transitions} transitions, at most {resident_max} \
         resident; both runs identical",
        log_a.len()
    );
    assert!(log_a.len() > 5000, "{} commands", log_a.len());
    assert!(transitions > 100, "{transitions} transitions");
    assert_eq!(log_a.len(), log_b.len());
    for (i, (x, y)) in log_a.iter().zip(&log_b).enumerate() {
        assert_eq!(x, y, "command {i} differs");
    }
    assert_eq!(reports_a, reports_b);
}

#[test]
fn the_deterministic_settle_at_the_start_of_the_flight_ends() {
    // Standing at S, eye height 1.7 m, looking along +u; fades run (no TAA cut), as in the
    // probes and `cpe bench --check`. A skyline pump kept one family fading up and down here
    // for all 3,600 updates of the settle (E3 acceptance).
    let jobs = JobSystem::with_policy(WorkerPolicy::new(4, 2), "heimat-settle");
    let mut heimat = Heimat::new(StreamMode::DETERMINISTIC, &jobs);
    let (_, sa, sb) = heimat.source.start_point();
    let eye = above_z(&heimat.source, sa, sb, 1.7);
    let view = || {
        grid_view(
            ViewId(0),
            eye,
            DVec3::new(1.0, 0.0, -0.05),
            DVec3::ZERO,
            DVec3::Z,
        )
    };
    let mut settled_at = None;
    for update in 1..=1200_u32 {
        let report = heimat.step(view());
        if report.settled && update > 3 {
            settled_at = Some((update, report.resident));
            break;
        }
    }
    let blockers = heimat.streamer.settle_blockers();
    let (updates, resident) =
        settled_at.unwrap_or_else(|| panic!("not settled within 1,200 updates: {blockers:?}"));
    // It stays settled: nothing starts again (two skyline periods and a fade).
    for _ in 0..48 {
        let report = heimat.step(view());
        assert!(
            report.settled,
            "unsettled again in frame {}: {:?}",
            report.frame,
            heimat.streamer.settle_blockers()
        );
    }
    let stats = *heimat.streamer.stats();
    println!(
        "Heimat, deterministic settle at S: {updates} updates, {resident} resident, {} \
         transitions, {} invariant failures, {} walk mismatches",
        stats.transitions, stats.invariant_failures, stats.walk_mismatches
    );
    assert_eq!(stats.invariant_failures, 0);
    assert_eq!(stats.walk_mismatches, 0);
    assert_eq!(stats.failed, 0);
    let mut sink = heimat.sink;
    heimat.streamer.shutdown(&mut sink);
}
